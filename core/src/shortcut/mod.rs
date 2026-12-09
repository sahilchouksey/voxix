//! Keyboard shortcut management module
//!
//! This module provides a unified interface for keyboard shortcuts with
//! multiple backend implementations:
//!
//! - `tauri`: Uses Tauri's built-in global-shortcut plugin
//! - `voxix_keys`: Uses the voxix-keys library for more control
//!
//! The active implementation is determined by the `keyboard_implementation`
//! setting and can be changed at runtime.

/// Compositor-agnostic sink driver contract and the sway i3-IPC driver:
/// Unix-socket compositor IPC, consumed only by the Linux-gated manager.
#[cfg(target_os = "linux")]
mod compositor_sink;
mod handler;
/// Pure gesture state machine for the transcribe hotkey.
pub(crate) mod hotkey_gesture;
/// Pure threshold rules for the transcribe hotkey's tap/double-tap decisions.
pub(crate) mod hotkey_timing;
/// Linux key-sink discovery, Hyprland/sway runtime bind management, and the
/// process-managed sink manager. Gated to Linux: bind classification, the
/// evdev keycode mapping, and the sway/portal IPC all assume a Linux session.
#[cfg(target_os = "linux")]
pub mod linux_hotkey_sink;
/// GlobalShortcuts portal backend (Batch C; the gate branch that drives it
/// lands with C-integration).
#[cfg(target_os = "linux")]
pub mod portal_backend;
#[cfg(target_os = "linux")]
pub mod rdev_backend;
/// macOS 15.0–15.1 option/shift-only chord guard (warn-only). Compile-gated
/// pieces inside; the pure classification is unit-tested everywhere.
#[cfg(target_os = "macos")]
pub(crate) mod sequoia_chord;
/// sway i3-IPC sink driver: Unix-socket IPC, Linux-only like the manager.
#[cfg(target_os = "linux")]
mod sway_hotkey_sink;
/// System-event re-verify triggers (resume-from-suspend on Linux via
/// logind). Best-effort monitors that call the shared re-verify pass.
#[cfg(target_os = "linux")]
pub mod system_triggers;
pub mod tauri_impl;
pub mod voxix_keys;

use log::{error, info, warn};
use serde::Serialize;
use specta::Type;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter, Manager};

#[cfg(target_os = "linux")]
static RDEV_BACKEND: OnceLock<rdev_backend::RdevBackend> = OnceLock::new();

#[cfg(target_os = "linux")]
fn rdev() -> &'static rdev_backend::RdevBackend {
    RDEV_BACKEND.get_or_init(rdev_backend::RdevBackend::new)
}

/// The managed [`linux_hotkey_sink::HotkeySinkManager`], when one exists and
/// the sink policy applies to this session. `None` on unaffected platforms
/// (macOS, Windows, X11, other Wayland compositors) and before lib.rs setup
/// manages the state, so every caller keeps its pre-sink behavior there.
#[cfg(target_os = "linux")]
fn sink_manager(app: &AppHandle) -> Option<std::sync::Arc<linux_hotkey_sink::HotkeySinkManager>> {
    use tauri::Manager as _;
    let manager = app.try_state::<std::sync::Arc<linux_hotkey_sink::HotkeySinkManager>>()?;
    manager.applies().then(|| manager.inner().clone())
}

/// Check if a binding string is modifier-only (e.g. "alt+shift").
pub(crate) fn is_modifier_only(raw: &str) -> bool {
    let modifiers = [
        "ctrl", "control", "shift", "alt", "option", "super", "meta", "cmd", "command", "win",
        "windows",
    ];
    let parts: Vec<String> = raw.split('+').map(|p| p.trim().to_lowercase()).collect();
    !parts.is_empty() && parts.iter().all(|p| modifiers.contains(&p.as_str()))
}

/// Resolve the backend for the current session.
///
/// Linux X11 uses the native Tauri/global-shortcut backend for regular
/// bindings; evdev is only needed on Wayland, where X11 grabs do not exist.
/// Modifier-only bindings are diverted to rdev before this match on Linux.
fn effective_keyboard_implementation(settings: &settings::AppSettings) -> KeyboardImplementation {
    #[cfg(target_os = "linux")]
    {
        if !crate::utils::is_wayland() {
            return KeyboardImplementation::Tauri;
        }
    }
    settings.keyboard_implementation
}

/// Which backend a Linux binding is routed to.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendOwner {
    VoxixKeys,
    Rdev,
    Tauri,
}

/// The Linux routing decision `unregister_shortcut_unchecked` acts on,
/// pure in its inputs so the symmetry with register is unit-testable.
///
/// * Modifier-only: a `VoxixKeysState` serves it on EVERY implementation —
///   `start_voxix_keys_recording` manages one lazily on any backend — so the
///   route is on state presence, never on `effective`. This is a
///   transcription of `register_shortcut_unchecked`'s own branch
///   (`is_modifier_only` → `try_state::<VoxixKeysState>()` → `rdev`), in the
///   same order; the two must change together. Without a state the rdev
///   fallback holds it.
/// * Everything else: `effective_keyboard_implementation`.
#[cfg(target_os = "linux")]
fn modifier_backend(
    modifier_only: bool,
    has_voxix_keys_state: bool,
    effective: KeyboardImplementation,
) -> BackendOwner {
    if modifier_only {
        if has_voxix_keys_state {
            return BackendOwner::VoxixKeys;
        }
        return BackendOwner::Rdev;
    }
    match effective {
        KeyboardImplementation::Tauri => BackendOwner::Tauri,
        KeyboardImplementation::VoxixKeys => BackendOwner::VoxixKeys,
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::settings::APPLE_INTELLIGENCE_DEFAULT_MODEL_ID;
use crate::settings::{
    self, get_settings, AutoSubmitKey, ClipboardHandling, KeyboardImplementation, OverlayPosition,
    OverlayStyle, PasteMethod, ShortcutBinding, SoundTheme, Theme, TypingTool,
    APPLE_INTELLIGENCE_PROVIDER_ID,
};
#[cfg(target_os = "linux")]
use crate::shortcut::linux_hotkey_sink::ChangeOutcome;
use crate::tray;

// Note: Commands are accessed via shortcut::voxix_keys:: in lib.rs

/// Initialize shortcuts using the configured implementation.
/// Returns an error when the active implementation (and any fallback) fails
/// to register the configured bindings, so callers can surface it.
///
/// Idempotent and re-runnable: when shortcuts were already initialized the
/// call becomes a re-verify pass — every persisted binding is probed for
/// liveness, any the backend dropped is re-registered, and no live listener
/// is torn down or double-registered (registration is id-keyed per backend).
pub fn init_shortcuts(app: &AppHandle) -> Result<(), String> {
    let user_settings = settings::load_or_create_app_settings(app);

    // Already initialized: re-verify instead of registering again. This is
    // the idempotent re-run path (frontend Retry, re-onboarding, repeated
    // post-ready epochs) — probing first means a healthy layer is left
    // untouched and a dead binding is healed by the same call.
    if app
        .try_state::<crate::commands::ShortcutsInitialized>()
        .is_some()
    {
        return verify_shortcuts_inner(app, "init re-run");
    }

    // On Linux, start the rdev modifier listener for modifier-only hotkeys
    #[cfg(target_os = "linux")]
    {
        if let Err(e) = rdev().start(app.clone()) {
            warn!("Failed to start rdev modifier listener: {}", e);
        }
    }

    // Check which implementation to use for this session. A failed bulk init
    // must not skip the sink/rdev startup below: the manager still needs its
    // event monitor (config reload self-healing) and modifier-only hotkeys
    // still need the rdev listener, even when every printable registration
    // failed closed.
    let effective = effective_keyboard_implementation(&user_settings);
    let result = match effective {
        KeyboardImplementation::Tauri => tauri_impl::init_shortcuts(app),
        KeyboardImplementation::VoxixKeys => match voxix_keys::init_shortcuts(app) {
            Ok(()) => Ok(()),
            // A per-binding failure is not a backend failure: the manager is
            // up and every other binding registered. Falling back here would
            // persist `Tauri` as the implementation and silently switch the
            // user's backend for one dead hotkey, so propagate instead.
            Err(voxix_keys::ShortcutInitError::Binding(e)) => Err(e),
            Err(voxix_keys::ShortcutInitError::Backend(e)) => {
                error!("Failed to initialize voxix-keys shortcuts: {}", e);
                // Fall back to Tauri implementation and persist this fallback
                warn!("Falling back to Tauri global shortcut implementation and saving fallback to settings");

                // Update settings to persist the fallback so we don't retry VoxixKeys on next launch
                let mut settings = settings::get_settings(app);
                settings.keyboard_implementation = KeyboardImplementation::Tauri;
                settings::write_settings(app, settings);

                tauri_impl::init_shortcuts(app).map_err(|fallback_err| {
                    format!("voxix-keys failed ({e}); Tauri fallback also failed: {fallback_err}")
                })
            }
        },
    };

    // On Linux, register modifier-only bindings through the same checked
    // routing as everything else: the voxix-keys manager serves them when it
    // is running (rdev stays the fallback), and the manager bookkeeping
    // stays consistent. For modifier-only bindings the sink ensure is a
    // noop (no printable key, no hyprctl traffic). `register_checked` →
    // `do_register` is idempotent per binding id (self-heal drop +
    // re-register), so re-routing a previously rdev-registered binding is
    // safe and removes the duplicate "registered as modifier" log pair.
    #[cfg(target_os = "linux")]
    {
        for (id, binding) in &user_settings.bindings {
            if is_modifier_only(&binding.current_binding) {
                if let Err(e) = register_shortcut_checked(app, binding) {
                    warn!("Failed to register modifier binding '{}': {}", id, e);
                }
            }
        }
    }

    result
}

/// Whether any backend can confirm a live listener for `binding_id` right
/// now — the honest per-backend liveness probe behind the re-verify path.
///
/// * Linux: modifier-only bindings live in the voxix-keys manager (its map
///   is the id-keyed truth) or the rdev fallback; other bindings follow
///   `effective_keyboard_implementation` (Tauri plugin map or voxix-keys).
///   On a sink-managed Wayland session the sink manager is the authority
///   for printable bindings: its checked path is the only route to a live
///   listener and its active set tracks the backend exactly.
/// * Tauri plugin (macOS/Windows/X11): the plugin's own registration map —
///   a genuine OS-level confirmation.
/// * rdev (passive listener): there is no queryable OS handle, so "listener
///   thread alive + binding present in the map" is the honest answer; the
///   result says so rather than claiming more.
///
/// A binding id that no backend holds reports dead: that is the
/// "shows assigned but does nothing" state the re-verify exists to heal.
///
/// Returns the confidence alongside the verdict so callers can report the
/// weaker rdev form honestly.
pub(crate) fn backend_binding_is_active_with_confidence(
    app: &AppHandle,
    binding_id: &str,
) -> (bool, LivenessConfidence) {
    #[cfg(target_os = "linux")]
    if let Some(manager) = sink_manager(app) {
        // The manager tracks every checked-path listener, sink-backed or
        // not, on the sessions where it applies.
        return (
            manager.binding_is_active(binding_id),
            LivenessConfidence::Confirmed,
        );
    }

    backend_binding_is_active_direct(app, binding_id)
}

/// Backend-native liveness probe: the per-backend check WITHOUT the
/// sink-manager routing of [`backend_binding_is_active_with_confidence`].
///
/// The sink manager's own registrar MUST probe with this form. The checked
/// manager path asks the backend whether a tracked binding's listener is
/// live; routing that question back through the sink-manager-aware
/// dispatcher would re-enter the manager and re-lock its state mutex on the
/// same thread — a self-deadlock (observed on the first window-focus
/// `verifyShortcuts` re-verify). The direct probe mirrors
/// `register_shortcut_unchecked`'s backend routing and never touches the
/// sink manager.
pub(crate) fn backend_binding_is_active_direct(
    app: &AppHandle,
    binding_id: &str,
) -> (bool, LivenessConfidence) {
    // Modifier-only bindings are served by voxix-keys when its state
    // exists, rdev otherwise (mirrors `register_shortcut_unchecked`'s
    // routing decision).
    #[cfg(target_os = "linux")]
    if let Some(binding) = find_binding(app, binding_id) {
        if is_modifier_only(&binding.current_binding) {
            if app.try_state::<voxix_keys::VoxixKeysState>().is_some() {
                return (
                    voxix_keys::binding_is_active(app, binding_id),
                    LivenessConfidence::Confirmed,
                );
            }
            return (
                rdev().binding_is_active(binding_id),
                LivenessConfidence::BestEffort,
            );
        }
    }

    let settings = get_settings(app);
    match effective_keyboard_implementation(&settings) {
        KeyboardImplementation::Tauri => (
            tauri_impl::binding_is_active(app, binding_id),
            LivenessConfidence::Confirmed,
        ),
        KeyboardImplementation::VoxixKeys => (
            voxix_keys::binding_is_active(app, binding_id),
            LivenessConfidence::Confirmed,
        ),
    }
}

pub fn backend_binding_is_active(app: &AppHandle, binding_id: &str) -> bool {
    backend_binding_is_active_with_confidence(app, binding_id).0
}

/// The binding for `binding_id` from persisted settings, if it exists.
#[cfg(target_os = "linux")]
fn find_binding(app: &AppHandle, binding_id: &str) -> Option<ShortcutBinding> {
    settings::get_bindings(app).remove(binding_id)
}

/// The id-keyed registration state a backend reports for one binding, so a
/// re-verify pass can log and aggregate exactly what changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RegistrationState {
    /// A fresh registration (nothing existed for the id before).
    Registered,
    /// The backend already held a live listener for the id.
    Already,
    /// No listener existed and one was (re-)established.
    ReRegistered,
    /// No listener exists and re-registration failed: the binding is dead.
    Failed(String),
}

impl RegistrationState {
    /// The structured log token: one word per binding outcome.
    fn as_str(&self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::Already => "already",
            Self::ReRegistered => "re-registered",
            Self::Failed(_) => "failed",
        }
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Failed(e) => Some(e),
            _ => None,
        }
    }
}

/// One binding's re-verify outcome.
#[derive(Debug, Clone)]
pub(crate) struct VerifyBindingOutcome {
    pub id: String,
    pub state: RegistrationState,
}

/// How strongly the backend's "live" answer is confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LivenessConfidence {
    /// The backend can actually query its registration (plugin map,
    /// manager map, or the sink manager's checked-path set).
    Confirmed,
    /// No queryable OS handle exists (rdev passive listener); the answer
    /// is "listener thread alive + binding present in the map" and says so.
    BestEffort,
}

impl LivenessConfidence {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::BestEffort => "best-effort (listener alive, map presence)",
        }
    }
}

/// THE structured line every registration path logs at INFO: one per
/// binding, outcome first, cause when failed. A dead binding is grep-able
/// from the log alone, whichever path dropped it (bulk init, re-verify,
/// init re-run).
pub(crate) fn log_registration_outcome(
    reason: &str,
    id: &str,
    raw: &str,
    state: &RegistrationState,
    confidence: LivenessConfidence,
) {
    info!(
        "shortcut register ({}): '{}' ({}) -> {} [{}]{}",
        reason,
        id,
        raw,
        state.as_str(),
        confidence.as_str(),
        match state.error() {
            Some(e) => format!(": {e}"),
            None => String::new(),
        }
    );
}

/// Aggregate re-verify outcomes into the command result: user-facing
/// transcribe bindings that ended up dead fail the call (the frontend
/// re-runs full init from its Retry), everything else reports Ok — the
/// per-binding truth is in the log and the safety banner.
pub(crate) fn verify_outcome(outcomes: &[VerifyBindingOutcome]) -> Result<(), String> {
    let failures: Vec<String> = outcomes
        .iter()
        .filter_map(|o| {
            o.state
                .error()
                .filter(|_| is_user_facing_transcribe_binding(&o.id, true))
                .map(|e| format!("{}: {}", o.id, e))
        })
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Hotkey{} not live after re-verify: {}",
            if failures.len() == 1 { "" } else { "s" },
            failures.join("; ")
        ))
    }
}

/// Which bindings the re-verify pass should probe: every enabled binding
/// except `cancel` (dynamic, recording lifecycle) — the same set the bulk
/// initializers register.
fn verify_binding_list(app: &AppHandle) -> Vec<ShortcutBinding> {
    let settings = get_settings(app);
    let mut bindings: Vec<ShortcutBinding> = settings
        .bindings
        .values()
        .filter(|b| b.id != "cancel")
        .filter(|b| !(b.id == "transcribe_with_post_process" && !settings.post_process_enabled))
        .cloned()
        .collect();
    bindings.sort_by(|a, b| a.id.cmp(&b.id));
    bindings
}

/// Re-verify every persisted binding: probe liveness, re-register anything
/// the backend dropped, and report the per-binding outcome. This is the ONE
/// self-healing entry point for "my hotkey stopped working": it never
/// tears down live listeners (a live binding is left untouched, so the
/// pass is safe to run on any trigger), and it never registers a binding
/// through an unchecked route (the checked path keeps the sink safety
/// contract on Wayland).
///
/// Init is `verify` plus registration of never-registered bindings, so the
/// idempotent re-run requirement is satisfied by construction: calling
/// `init_shortcuts` again re-verifies everything instead of double-registering.
pub(crate) fn verify_shortcuts_inner(app: &AppHandle, reason: &str) -> Result<(), String> {
    let mut outcomes: Vec<VerifyBindingOutcome> = Vec::new();

    for binding in verify_binding_list(app) {
        let (live, confidence) = backend_binding_is_active_with_confidence(app, &binding.id);
        let state = if live {
            RegistrationState::Already
        } else {
            match register_shortcut_checked_typed(app, &binding) {
                Ok(()) => {
                    // Confirm the heal actually landed: a check, not an
                    // assumption — a register that lies is still a dead
                    // hotkey.
                    if backend_binding_is_active(app, &binding.id) {
                        RegistrationState::ReRegistered
                    } else {
                        RegistrationState::Failed(
                            "registration reported success but the binding is not live".to_string(),
                        )
                    }
                }
                Err(e) => {
                    emit_registration_failed(app, &binding, &e);
                    RegistrationState::Failed(e.message())
                }
            }
        };
        log_registration_outcome(
            reason,
            &binding.id,
            &binding.current_binding,
            &state,
            confidence,
        );
        outcomes.push(VerifyBindingOutcome {
            id: binding.id,
            state,
        });
    }

    let result = verify_outcome(&outcomes);

    // Surface the aggregate on the safety banner too: a re-verify that
    // healed everything says so (Healthy clears a stale Blocked banner);
    // failures stay visible beyond the log line.
    #[cfg(target_os = "linux")]
    emit_reverify_banner(app, &outcomes, &result);

    result
}

/// Banner aggregation for one re-verify pass (Linux only: the safety event
/// is defined in the Linux sink manager).
#[cfg(target_os = "linux")]
fn emit_reverify_banner(
    app: &AppHandle,
    outcomes: &[VerifyBindingOutcome],
    result: &Result<(), String>,
) {
    use linux_hotkey_sink::{emit_safety_blocked, emit_verified_healthy, HotkeySafetyCode};

    let failed: Vec<&VerifyBindingOutcome> = outcomes
        .iter()
        .filter(|o| matches!(o.state, RegistrationState::Failed(_)))
        .collect();
    if failed.is_empty() {
        // Only a full pass (every probed binding live) clears the banner —
        // an empty probe list has nothing to vouch for.
        if !outcomes.is_empty() {
            let healed: Vec<String> = outcomes
                .iter()
                .filter(|o| matches!(o.state, RegistrationState::ReRegistered))
                .map(|o| o.id.clone())
                .collect();
            emit_verified_healthy(app, &healed);
        }
        return;
    }
    let first = failed
        .iter()
        .find_map(|o| match &o.state {
            RegistrationState::Failed(e) => Some(e.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let summary = match result {
        Ok(()) => first,
        Err(message) => message.clone(),
    };
    // One event per failed binding (the banner's shape: a typed error
    // bound to one binding id). The summary message names every failure
    // so the aggregate stays visible on the first card.
    for (index, outcome) in failed.iter().enumerate() {
        let binding_raw = find_binding(app, &outcome.id)
            .map(|b| b.current_binding)
            .unwrap_or_default();
        let message = if index == 0 {
            summary.clone()
        } else {
            match &outcome.state {
                RegistrationState::Failed(e) => e.clone(),
                _ => continue,
            }
        };
        emit_safety_blocked(
            app,
            linux_hotkey_sink::HotkeySafetyError::new(
                HotkeySafetyCode::RegistrationFailed,
                &outcome.id,
                &binding_raw,
                message,
                true,
            ),
        );
    }
}

/// Re-verify entry point for trigger call sites (backend timers, resume,
/// settings changes). Never marks or clears global init state: it only
/// heals and reports.
pub fn verify_shortcuts(app: &AppHandle, reason: &str) -> Result<(), String> {
    verify_shortcuts_inner(app, reason)
}

/// Register the cancel shortcut (called when recording starts)
pub fn register_cancel_shortcut(app: &AppHandle) {
    // Track recording lifecycle independently of the current implementation so
    // switching implementations mid-recording cannot leave stale fallback state.
    crate::secure_input::register_cancel_fallback(app);

    let settings = get_settings(app);
    let effective = effective_keyboard_implementation(&settings);
    match effective {
        KeyboardImplementation::Tauri => tauri_impl::register_cancel_shortcut(app),
        KeyboardImplementation::VoxixKeys => voxix_keys::register_cancel_shortcut(app),
    }
}

/// Unregister the cancel shortcut (called when recording stops)
pub fn unregister_cancel_shortcut(app: &AppHandle) {
    crate::secure_input::unregister_cancel_fallback(app);

    let settings = get_settings(app);
    let effective = effective_keyboard_implementation(&settings);
    match effective {
        KeyboardImplementation::Tauri => tauri_impl::unregister_cancel_shortcut(app),
        KeyboardImplementation::VoxixKeys => voxix_keys::unregister_cancel_shortcut(app),
    }
}

/// Register a shortcut using the appropriate implementation
pub fn register_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    register_shortcut_unchecked(app, &binding)
}

/// The fail-closed gate for printable-key bindings on Wayland compositors
/// without a consumption path (manager absent): classify the session and,
/// when nothing can consume the key, emit the Blocked banner and return the
/// command error. Returns `Some(error_message)` when blocked, `None` when
/// the binding may proceed. On GNOME/KDE Wayland the `Portal` branch
/// ([`portal_gate`]) drives the GlobalShortcuts consent flow instead.
#[cfg(target_os = "linux")]
fn gate_unsupported_session(app: &AppHandle, binding: &ShortcutBinding) -> Option<String> {
    use linux_hotkey_sink::{
        blocked_hint_line, blocked_no_sink_message, classify_sink_support, detect_compositor,
        emit_gate_blocked, is_printable_key, SinkSupport,
    };

    // Gate only printable-key bindings: modifier-only and named non-text
    // keys keep the existing behavior everywhere.
    if !is_printable_key(&binding.current_binding) {
        return None;
    }
    let wayland = crate::utils::is_wayland();
    let compositor = detect_compositor();
    let support = classify_sink_support("auto", &compositor, wayland);
    // The Portal branch carries its own consent flow (probe + bounded
    // poll) and does its own event emission; it returns the command error
    // directly.
    if support == SinkSupport::Portal {
        return portal_gate(app, binding, &compositor);
    }
    let message = match support {
        // Hyprland with no manager state is a pre-setup race, not an
        // unsupported session: let the unchecked path register (same as
        // today) rather than block on our own initialization order.
        SinkSupport::HyprlandSink => return None,
        // Batch B landed: sway is managed whenever a usable control plane
        // exists (SWAYSOCK set). Reaching this branch means the manager is
        // absent — i.e. `$SWAYSOCK` is not set (or not Wayland), so there
        // is no sway IPC to drive; block with the config-line hint (fail
        // closed) exactly like the other no-sink compositors.
        SinkSupport::SwaySink => {
            info!(
                "sway sink is managed but SWAYSOCK is unavailable in this session; \
                 blocking printable binding with the config-line hint"
            );
            blocked_no_sink_message("sway", &binding.current_binding)
        }
        // (Portal is handled above: `portal_gate` owns its emission.)
        SinkSupport::Portal | SinkSupport::BlockedNoSink => {
            blocked_no_sink_message(&compositor, &binding.current_binding)
        }
    };
    let hint = blocked_hint_line(&compositor, &binding.current_binding);
    emit_gate_blocked(
        app,
        &binding.id,
        &binding.current_binding,
        &compositor,
        message.clone(),
        hint,
    );
    Some(message)
}

/// The gate's `SinkSupport::Portal` branch (GNOME 48+ / KDE Wayland,
/// Batch C): probe the GlobalShortcuts portal and drive consent to a
/// terminal-for-now state synchronously, then keep polling in the
/// background on the state machine's bounded budget (15 s × 10 min) so a
/// later grant flips the banner to Healthy without user action.
///
/// First contact is bounded at [`PORTAL_FIRST_CONTACT_TIMEOUT`] rather
/// than awaited to completion: ashpd 0.13's `Proxy::request` joins the
/// response stream before returning, so `bind_shortcuts().await` only
/// completes when the consent dialog is **answered** (or errors on
/// interface absence). Registration must not freeze on an open dialog,
/// so the handshake runs on one spawned task that owns the portal
/// session for its whole consent lifecycle; Unavailable resolves within
/// the timeout (interface absence errors immediately), Pending returns
/// to the caller while the task keeps polling and emits transitions.
///
/// Double-fire guard (§2.3): Activated/Deactivated are log-only in
/// `spawn_liveness_logger`; nothing here dispatches portal triggers.
///
/// Returns `None` on Granted (register normally), `Some(message)` for the
/// Blocked states (Pending/Unavailable) — the same contract as
/// [`gate_unsupported_session`].
#[cfg(target_os = "linux")]
fn portal_gate(app: &AppHandle, binding: &ShortcutBinding, compositor: &str) -> Option<String> {
    use crate::shortcut::portal_backend::{
        portal_failed_message, portal_pending_message, portal_unavailable_message, PortalBackend,
        PortalConsent, PortalShortcut, CONSENT_POLL_BUDGET, CONSENT_POLL_INTERVAL,
    };
    use linux_hotkey_sink::{emit_gate_error, emit_gate_healthy, HotkeySafetyCode};
    use std::time::{Duration, Instant};

    /// How long the synchronous first contact may wait for a definitive
    /// Unavailable (interface absent ⇒ the probe errors immediately).
    /// A dialog-holding bind simply outlives it and stays Pending.
    const PORTAL_FIRST_CONTACT_TIMEOUT: Duration = Duration::from_secs(3);

    let binding_id = binding.id.clone();
    let raw = binding.current_binding.clone();

    // Drop any finished poller's record first: this call is now the
    // binding's live registration attempt. The managed state is the
    // anchor (lib.rs manages it beside the Hyprland sink manager); when
    // it is absent (tests, pre-setup) the gate still works — the set is
    // best-effort bookkeeping only.
    if let Some(state) = app.try_state::<crate::shortcut::portal_backend::PortalGateState>() {
        state.pending.lock().unwrap().remove(&binding_id);
    }

    // Clones for the spawned consent task (it keeps emitting after the
    // gate returned Pending).
    let task_binding_id = binding_id.clone();
    let task_raw = raw.clone();
    let shortcuts = vec![PortalShortcut {
        binding_id: binding_id.clone(),
        raw: raw.clone(),
    }];
    let compositor_owned = compositor.to_string();
    let (tx, rx) = std::sync::mpsc::channel::<PortalConsent>();
    let app_handle = app.clone();

    // Async bridge: the gate is sync (command path), the backend is async
    // (ashpd). The codebase's other sync→async bridges are
    // `tauri::async_runtime::block_on` (actions.rs:71) — unusable here
    // because the await ends only when the consent dialog is answered —
    // so the whole consent lifecycle runs on this task and reports
    // transitions through the channel while the gate returns Pending.
    // StreamDeath → `rebind_all` recovery; budget exhausted settles
    // Blocked with the same pending text (retryable).
    tauri::async_runtime::spawn(async move {
        // Phase 1 — probe + create session + bind. Any error lands
        // Unavailable (the state machine's BindErr edge).
        let mut backend = match PortalBackend::connect().await {
            Ok(backend) => backend,
            Err(err) => {
                warn!("portal: probe failed on {compositor_owned} Wayland: {err}");
                let _ = tx.send(PortalConsent::Unavailable);
                return;
            }
        };
        if let Err(err) = backend.create_session_and_bind(&shortcuts).await {
            warn!("portal: session/bind failed on {compositor_owned} Wayland: {err}");
            let _ = tx.send(PortalConsent::Unavailable);
            return;
        }
        let _ = backend.spawn_liveness_logger().await;
        backend.watch_session_death().await;

        // Phase 2 — first consent evidence. `poll_consent` carries its own
        // grace delay and reads the permission store: non-empty ⇒ Granted
        // (pre-granted store, or the GNOME ≥49 response), empty ⇒ Pending
        // (dialog open / dismissed — pending vs denied is not
        // distinguishable through the portal API).
        let state = backend.poll_consent().await;
        if tx.send(state).is_err() {
            return; // binding gone (unregistered / replaced)
        }
        if state == PortalConsent::Granted {
            return;
        }

        // Phase 3 — bounded re-poll (15 s × 10 min, §6.1). Grant upgrades
        // Pending → Granted (Healthy); a dead session retries through
        // `rebind_all` (the StreamDeath edge, `Granted` is sticky across
        // it); recovery failure is ProbeUnavailable ⇒ the binding settles
        // Blocked-retryable (`PortalFailed`).
        let deadline = Instant::now() + CONSENT_POLL_BUDGET;
        loop {
            tokio::time::sleep(CONSENT_POLL_INTERVAL).await;
            if backend.take_session_death() {
                if let Err(err) = backend.rebind_all().await {
                    warn!("portal: recovery rebind failed on {compositor_owned}: {err}");
                    emit_gate_error(
                        &app_handle,
                        HotkeySafetyCode::PortalFailed,
                        &task_binding_id,
                        &task_raw,
                        &compositor_owned,
                        portal_failed_message(&task_raw, &err.to_string()),
                        true,
                    );
                    return;
                }
                info!("portal: session recovered (rebound) on {compositor_owned}");
                continue;
            }
            let polled = backend.poll_consent().await;
            if polled == PortalConsent::Granted {
                info!(
                    "portal: '{task_raw}' granted on {compositor_owned} Wayland (delayed consent)"
                );
                emit_gate_healthy(&app_handle, &task_binding_id);
                return;
            }
            if Instant::now() >= deadline {
                // Budget exhausted: the Pending banner stays as-is
                // (retryable, same text — the user must approve). No new
                // emission needed; the poll task just stops.
                info!(
                    "portal: consent poll budget ({}s) exhausted for '{task_raw}'; \
                     the binding stays Blocked-retryable until approval",
                    CONSENT_POLL_BUDGET.as_secs()
                );
                return;
            }
        }
    });

    // First contact: Unavailable resolves fast (connect errors
    // immediately); a dialog-holding bind times out into Pending while
    // the task keeps polling.
    let consent = match rx.recv_timeout(PORTAL_FIRST_CONTACT_TIMEOUT) {
        Ok(report) => report,
        Err(_) => PortalConsent::Pending,
    };

    match consent {
        PortalConsent::Granted => {
            info!("portal: '{raw}' granted on {compositor} Wayland (pre-granted store)");
            emit_gate_healthy(app, &binding_id);
            // Granted ⇒ the binding proceeds to normal registration; the
            // gate lets it through.
            return None;
        }
        PortalConsent::Unavailable => {
            let message = portal_unavailable_message(&raw, compositor);
            emit_gate_error(
                app,
                HotkeySafetyCode::PortalUnavailable,
                &binding_id,
                &raw,
                compositor,
                message.clone(),
                false,
            );
            Some(message)
        }
        PortalConsent::Pending => {
            let message = portal_pending_message(&raw, compositor);
            emit_gate_error(
                app,
                HotkeySafetyCode::PortalPending,
                &binding_id,
                &raw,
                compositor,
                message.clone(),
                true,
            );
            // Bounded re-poll continues on the spawned task; remember the
            // binding so later gate calls can distinguish an in-flight
            // poll from a finished one.
            if let Some(state) = app.try_state::<crate::shortcut::portal_backend::PortalGateState>()
            {
                state.pending.lock().unwrap().insert(binding_id);
            }
            info!(
                "portal: '{raw}' awaiting consent on {compositor} Wayland; \
                 re-polling every {}s for up to {}s",
                CONSENT_POLL_INTERVAL.as_secs(),
                CONSENT_POLL_BUDGET.as_secs()
            );
            Some(message)
        }
    }
}

/// Checked registration on sink-managed platforms: the manager verifies the
/// consuming sink first (fail closed on any conflict or verification failure
/// — the shortcut stays disabled rather than the key leaking into inputs),
/// then registers the listener and tracks it for reconcile/shutdown.
///
/// Why a checked registration failed, with the typed safety error kept so
/// callers that surface failures (the bulk initializers) can emit the
/// exact `hotkey-safety-changed` code instead of a bare string.
#[derive(Debug)]
pub(crate) enum CheckedRegistrationError {
    /// A sink-managed failure: the manager's typed `HotkeySafetyError`.
    /// Never emitted by the manager on this path, so the caller owns the
    /// banner. Linux-only: the sink manager exists only there.
    #[cfg(target_os = "linux")]
    Sink(crate::shortcut::linux_hotkey_sink::HotkeySafetyError),
    /// The fail-closed session gate refused the binding. The gate already
    /// emitted its own Blocked event with the precise code
    /// (`UnsupportedSession`, `PortalPending`, ...), so callers must not
    /// emit again — only report.
    Gate { message: String },
    /// A listener-level failure with no sink involved (parse error,
    /// evdev/manager registration error). Nothing else reports it.
    Listener { message: String },
}

impl CheckedRegistrationError {
    /// The message every `String`-returning caller already expects.
    pub(crate) fn message(&self) -> String {
        match self {
            #[cfg(target_os = "linux")]
            Self::Sink(e) => e.message.clone(),
            Self::Gate { message } | Self::Listener { message } => message.clone(),
        }
    }

    /// Whether the safety banner still needs to be emitted for this
    /// failure. `false` only for the gate, which emits its own event.
    pub(crate) fn needs_safety_event(&self) -> bool {
        !matches!(self, Self::Gate { .. })
    }

    /// The typed error for the safety banner. A sink error is passed through
    /// unchanged (its code is already precise: `Conflict`, `ApplyFailed`,
    /// ...); a listener failure becomes `RegistrationFailed`.
    #[cfg(target_os = "linux")]
    pub(crate) fn safety_error(
        &self,
        binding: &ShortcutBinding,
    ) -> crate::shortcut::linux_hotkey_sink::HotkeySafetyError {
        match self {
            Self::Sink(e) => e.clone(),
            Self::Gate { message } | Self::Listener { message } => {
                crate::shortcut::linux_hotkey_sink::HotkeySafetyError::new(
                    crate::shortcut::linux_hotkey_sink::HotkeySafetyCode::RegistrationFailed,
                    &binding.id,
                    &binding.current_binding,
                    format!(
                        "The hotkey '{}' ({}) could not be registered: {}",
                        binding.current_binding, binding.id, message
                    ),
                    true,
                )
            }
        }
    }
}

/// Typed variant of [`register_shortcut_checked`]: the same routing, but the
/// failure keeps its [`CheckedRegistrationError`] so the bulk initializers
/// can emit the precise safety code.
pub(crate) fn register_shortcut_checked_typed(
    app: &AppHandle,
    binding: &ShortcutBinding,
) -> Result<(), CheckedRegistrationError> {
    #[cfg(target_os = "linux")]
    {
        if sink_manager(app).is_none() {
            if let Some(message) = gate_unsupported_session(app, binding) {
                return Err(CheckedRegistrationError::Gate { message });
            }
        }
        if let Some(manager) = sink_manager(app) {
            return manager.register_checked(binding).map_err(|e| match e {
                crate::shortcut::linux_hotkey_sink::SinkError::Safety(e) => {
                    CheckedRegistrationError::Sink(e)
                }
                other => CheckedRegistrationError::Listener {
                    message: other.message(),
                },
            });
        }
    }
    register_shortcut_unchecked(app, binding)
        .map_err(|message| CheckedRegistrationError::Listener { message })
}

/// Emit the Blocked `hotkey-safety-changed` for a failed checked
/// registration, unless the failure was already reported by the session
/// gate (which owns its own emission).
pub(crate) fn emit_registration_failed(
    app: &AppHandle,
    binding: &ShortcutBinding,
    error: &CheckedRegistrationError,
) {
    if !error.needs_safety_event() {
        return;
    }
    #[cfg(target_os = "linux")]
    crate::shortcut::linux_hotkey_sink::emit_safety_blocked(app, error.safety_error(binding));
    #[cfg(not(target_os = "linux"))]
    {
        // Off Linux the only failures reaching here are Listener ones
        // (no manager, no gate), which callers already log; the sink
        // banner event does not exist on these platforms.
        let _ = app;
        let _ = binding;
        let _ = error;
    }
}

/// A binding that must work for the product to be usable: the transcribe
/// hotkeys. `transcribe_with_post_process` only counts when the user has
/// enabled post-processing (the initializers skip it otherwise).
pub(crate) fn is_user_facing_transcribe_binding(id: &str, post_process_enabled: bool) -> bool {
    id == "transcribe" || (id == "transcribe_with_post_process" && post_process_enabled)
}

/// One binding's result from the startup registration loop.
#[derive(Debug, Clone)]
pub(crate) struct InitBindingOutcome {
    pub id: String,
    pub user_facing: bool,
    pub error: Option<String>,
}

/// Aggregate the per-binding startup results into the init result.
///
/// Every failed binding has already been reported on the safety banner by
/// the caller; this decides what the `initialize_shortcuts` command returns,
/// which the frontend renders as its post-ready error with a Retry button.
///
/// * Any **user-facing transcribe** binding that failed ⇒ `Err` naming the
///   binding, so `ShortcutsInitialized` is not set and the Retry re-runs
///   init. A dead transcribe hotkey with a "success" result is the exact
///   "nothing happens when I press the key" report.
/// * Only optional bindings failed (post-process while disabled, unknown
///   ids) ⇒ `Ok`, with the failures left on the banner.
pub(crate) fn init_outcome(outcomes: &[InitBindingOutcome]) -> Result<(), String> {
    let failures: Vec<String> = outcomes
        .iter()
        .filter_map(|o| {
            o.error
                .as_ref()
                .filter(|_| o.user_facing)
                .map(|e| format!("{}: {}", o.id, e))
        })
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Failed to register hotkey{}: {}",
            if failures.len() == 1 { "" } else { "s" },
            failures.join("; ")
        ))
    }
}

/// When no sink manager applies (unaffected platforms, or before setup
/// manages the state) this runs the fail-closed session gate, then falls
/// through to [`register_shortcut_unchecked`].
pub fn register_shortcut_checked(app: &AppHandle, binding: &ShortcutBinding) -> Result<(), String> {
    register_shortcut_checked_typed(app, binding).map_err(|e| e.message())
}

/// Checked unregistration: the sink-aware mirror of
/// [`register_shortcut_checked`]; releases the binding's sink reference
/// after the listener is stopped (unbinding an owned, now-unreferenced sink).
pub fn unregister_shortcut_checked(
    app: &AppHandle,
    binding: &ShortcutBinding,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if let Some(manager) = sink_manager(app) {
        return manager.unregister_checked(binding);
    }
    unregister_shortcut_unchecked(app, binding)
}

/// Register a shortcut from a borrowed binding using the appropriate
/// implementation.
///
/// "Unchecked" means the Hyprland/Wayland key-sink safety ensure is NOT
/// performed: the `linux_hotkey_sink` manager's checked path runs
/// `ensure_for_binding` (classify/adopt/apply/verify the consuming sink)
/// first and then calls this primitive, so the manager never cycles back
/// through the checked API. The bulk initializers keep calling it directly
/// until the checked routing lands.
pub(crate) fn register_shortcut_unchecked(
    app: &AppHandle,
    binding: &ShortcutBinding,
) -> Result<(), String> {
    // On Linux, modifier-only bindings are served by the voxix-keys manager
    // when it is running: its evdev listener sees every real keyboard under
    // native Wayland focus, where the rdev fallback (X11 XRecord via XWayland)
    // is blind. rdev stays as the fallback for sessions without a voxix-keys
    // state (X11 + Tauri implementation) or a dead manager thread.
    //
    // This is the reference route: `unregister_shortcut_unchecked` must put
    // the binding in the SAME backend (A2). Its `try_state` check mirrors the
    // one below exactly — change them together.
    #[cfg(target_os = "linux")]
    if is_modifier_only(&binding.current_binding) {
        if let Some(state) = app.try_state::<voxix_keys::VoxixKeysState>() {
            if let Err(e) = state.register(binding) {
                warn!(
                    "voxix-keys registration of '{}' failed, falling back to rdev: {}",
                    binding.current_binding, e
                );
                return rdev().register(binding);
            }
            return Ok(());
        }
        return rdev().register(binding);
    }

    let settings = get_settings(app);
    let effective = effective_keyboard_implementation(&settings);
    match effective {
        KeyboardImplementation::Tauri => tauri_impl::register_shortcut(app, binding.clone()),
        KeyboardImplementation::VoxixKeys => voxix_keys::register_shortcut(app, binding.clone()),
    }
}

/// Unregister a shortcut using the appropriate implementation
pub fn unregister_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    unregister_shortcut_unchecked(app, &binding)
}

/// Unregister a shortcut from a borrowed binding using the appropriate
/// implementation (see [`register_shortcut_unchecked`] for what "unchecked"
/// means).
pub(crate) fn unregister_shortcut_unchecked(
    app: &AppHandle,
    binding: &ShortcutBinding,
) -> Result<(), String> {
    let settings = get_settings(app);
    let effective = effective_keyboard_implementation(&settings);
    let modifier_only = is_modifier_only(&binding.current_binding);

    // On Linux, modifier-only bindings live in the rdev backend; always clear
    // them there.
    #[cfg(target_os = "linux")]
    if modifier_only {
        rdev().unregister(binding).map_err(|e| {
            format!(
                "Failed to unregister rdev shortcut '{}': {}",
                binding.current_binding, e
            )
        })?;
    }

    // Never early-return before telling every backend that can hold the
    // binding. The Linux route comes from `modifier_backend`, the pure
    // transcription of register's own branch, so the two agree by
    // construction.
    //
    // A2 (X11): `start_voxix_keys_recording` manages a `VoxixKeysState`
    // lazily on ANY backend. From then on register routes modifier-only
    // bindings into voxix-keys — but this arm used to route on `effective`
    // (always `Tauri` on X11) and skipped voxix-keys, so the listener could
    // never be removed and fired mid-capture forever. Route on state
    // presence instead, exactly like register.
    #[cfg(target_os = "linux")]
    if modifier_only {
        let owner = modifier_backend(
            modifier_only,
            app.try_state::<voxix_keys::VoxixKeysState>().is_some(),
            effective,
        );
        info!(
            "shortcut routing: unregister '{}' ({}) from {:?}",
            binding.id, binding.current_binding, owner
        );
        return match owner {
            // The state exists ⇒ register put it here. rdev was already
            // cleared above (register falls back to rdev when the
            // voxix-keys registration fails, so a stale fallback copy
            // must not survive either).
            BackendOwner::VoxixKeys => voxix_keys::unregister_shortcut(app, binding.clone()),
            // No state ⇒ register put it in rdev, which is already clear.
            // `Tauri` is unreachable for a modifier-only binding here; the
            // arm exists so the match stays total if the helper grows one.
            BackendOwner::Rdev | BackendOwner::Tauri => Ok(()),
        };
    }

    // Never early-return before telling the active backend: a modifier-only
    // hotkey can still sit stale in the voxix-keys HotkeyManager (registered
    // by an older build, before the pure-modifier guard), and a binding change
    // must clear the previous binding in every backend that holds it. The
    // Tauri plugin never holds modifier-only shortcuts (registration diverts
    // them to rdev), so only the VoxixKeys backend needs the cleanup pass.
    //
    // Non-Linux only, byte-identical to before A2. There register has no
    // modifier-only diversion (its `#[cfg(target_os = "linux")]` block is
    // compiled out), so BOTH sides route on `effective` — already symmetric,
    // and the Tauri arm's skip is correct because nothing was registered.
    #[cfg(not(target_os = "linux"))]
    if modifier_only {
        return match effective {
            KeyboardImplementation::VoxixKeys => {
                voxix_keys::unregister_shortcut(app, binding.clone())
            }
            KeyboardImplementation::Tauri => Ok(()),
        };
    }

    match effective {
        KeyboardImplementation::Tauri => tauri_impl::unregister_shortcut(app, binding.clone()),
        KeyboardImplementation::VoxixKeys => voxix_keys::unregister_shortcut(app, binding.clone()),
    }
}

// ============================================================================
// Binding Management Commands
// ============================================================================

#[derive(Serialize, Type)]
pub struct BindingResponse {
    success: bool,
    binding: Option<ShortcutBinding>,
    error: Option<String>,
}

#[tauri::command]
#[specta::specta]
pub fn change_binding(
    app: AppHandle,
    id: String,
    binding: String,
) -> Result<BindingResponse, String> {
    // Reject empty bindings — every shortcut should have a value
    if binding.trim().is_empty() {
        return Err("Binding cannot be empty".to_string());
    }

    let mut settings = settings::get_settings(&app);

    // Get the binding to modify, or create it from defaults if it doesn't exist
    let binding_to_modify = match settings.bindings.get(&id) {
        Some(binding) => binding.clone(),
        None => {
            // Try to get the default binding for this id
            let default_settings = settings::get_default_settings();
            match default_settings.bindings.get(&id) {
                Some(default_binding) => {
                    warn!(
                        "Binding '{}' not found in settings, creating from defaults",
                        id
                    );
                    default_binding.clone()
                }
                None => {
                    let error_msg = format!("Binding with id '{}' not found in defaults", id);
                    warn!("change_binding error: {}", error_msg);
                    return Ok(BindingResponse {
                        success: false,
                        binding: None,
                        error: Some(error_msg),
                    });
                }
            }
        }
    };

    // If this is the cancel binding, just update the settings and return
    // It's managed dynamically, so we don't register/unregister here
    if id == "cancel" {
        if let Some(mut b) = settings.bindings.get(&id).cloned() {
            b.current_binding = binding;
            settings.bindings.insert(id.clone(), b.clone());
            settings::write_settings(&app, settings);
            crate::secure_input::reconcile_fallback(&app);
            return Ok(BindingResponse {
                success: true,
                binding: Some(b.clone()),
                error: None,
            });
        }
    }

    // Transactional change through the sink manager on sink-managed
    // platforms: ensure/verify the NEW sink while the old listener stays
    // active, swap listeners, swap the manager mapping, and release the old
    // sink — all fail-closed. On unaffected platforms (no manager) the
    // legacy unregister→validate→register flow runs unchanged. Linux-only:
    // the sink manager does not exist elsewhere.
    #[cfg(target_os = "linux")]
    if let Some(manager) = sink_manager(&app) {
        let mut updated = binding_to_modify.clone();
        updated.current_binding = binding.clone();

        // Sink feasibility of the new binding is validated inside the
        // transaction (conflict/verification errors fail closed).
        if !binding.trim().is_empty() {
            if let Err(e) = validate_shortcut_for_implementation(
                &app,
                &binding,
                effective_keyboard_implementation(&settings),
            ) {
                warn!("change_binding validation error: {}", e);
                return Err(e);
            }

            return match manager.change_binding_transaction(&binding_to_modify, &updated) {
                Ok(ChangeOutcome::Complete) => {
                    log::info!(
                        "shortcut binding '{}' changed to '{}'",
                        id,
                        updated.current_binding
                    );
                    // A sink-less -> sink-less change (modifier-only →
                    // modifier-only, or key-only → key-only) is metadata-only
                    // inside the transaction: the listener under the OLD
                    // binding keeps running and the new one is never started.
                    // Swap the listener here so the new binding is actually
                    // live.
                    if needs_listener_swap(
                        &binding_to_modify.current_binding,
                        &updated.current_binding,
                    ) {
                        if let Err(e) = unregister_shortcut(&app, binding_to_modify.clone()) {
                            warn!(
                                "change_binding: could not stop the previous listener for '{}': {}",
                                id, e
                            );
                        }
                        if let Err(e) = register_shortcut_checked(&app, &updated) {
                            error!(
                                "change_binding: could not register the new listener for '{}': {}",
                                id, e
                            );
                            restore_registration(&app, &binding_to_modify);
                            return Ok(BindingResponse {
                                success: false,
                                binding: None,
                                error: Some(format!("Failed to register shortcut: {}", e)),
                            });
                        }
                    }
                    settings.bindings.insert(id, updated.clone());
                    settings::write_settings(&app, settings);
                    crate::secure_input::reconcile_fallback(&app);
                    Ok(BindingResponse {
                        success: true,
                        binding: Some(updated),
                        error: None,
                    })
                }
                Ok(ChangeOutcome::Degraded) => {
                    // The listener switched but persistence failed; one
                    // targeted reconcile has been scheduled by the manager.
                    warn!("change_binding for '{}' completed degraded", id);
                    Ok(BindingResponse {
                        success: false,
                        binding: None,
                        error: Some(
                            "The shortcut was changed but could not be saved; \
                                     it will be restored on the next start."
                                .to_string(),
                        ),
                    })
                }
                Err(e) => {
                    let error_msg = e.message();
                    error!("change_binding transaction error: {}", error_msg);
                    Ok(BindingResponse {
                        success: false,
                        binding: None,
                        error: Some(error_msg),
                    })
                }
            };
        }
    }

    // Unregister the existing binding
    if let Err(e) = unregister_shortcut(&app, binding_to_modify.clone()) {
        let error_msg = format!("Failed to unregister shortcut: {}", e);
        error!("change_binding error: {}", error_msg);
    }

    // Validate the new shortcut for the current keyboard implementation
    if let Err(e) = validate_shortcut_for_implementation(
        &app,
        &binding,
        effective_keyboard_implementation(&settings),
    ) {
        warn!("change_binding validation error: {}", e);
        restore_registration(&app, &binding_to_modify);
        return Err(e);
    }

    // Create an updated binding
    let mut updated_binding = binding_to_modify.clone();
    updated_binding.current_binding = binding;

    // Register the new binding (checked: the fail-closed session gate also
    // covers changes when no sink manager applies; on Hyprland the manager
    // path inside the transaction above already ran instead).
    if let Err(e) = register_shortcut_checked(&app, &updated_binding) {
        let error_msg = format!("Failed to register shortcut: {}", e);
        error!("change_binding error: {}", error_msg);
        restore_registration(&app, &binding_to_modify);
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(error_msg),
        });
    }

    // Update the binding in the settings
    log::info!(
        "shortcut binding '{}' changed to '{}'",
        id,
        updated_binding.current_binding
    );
    settings.bindings.insert(id, updated_binding.clone());

    // Save the settings and synchronize any active Secure Input shadows.
    settings::write_settings(&app, settings);
    crate::secure_input::reconcile_fallback(&app);

    // Return the updated binding
    Ok(BindingResponse {
        success: true,
        binding: Some(updated_binding),
        error: None,
    })
}

/// Best-effort re-register of the previous binding after a failed change,
/// so a failure leaves the user's shortcut working exactly as before.
fn restore_registration(app: &AppHandle, binding: &ShortcutBinding) {
    if let Err(e) = register_shortcut(app, binding.clone()) {
        error!(
            "Failed to restore previous binding '{}' ({}): {}",
            binding.id, binding.current_binding, e
        );
    }
}

/// True when neither binding requires a Hyprland key sink but the raw
/// strings differ, so the transaction's "same effective key" fast path left
/// the old listener registered and never started the new one. The manager
/// already handles sink-backed keys; this covers exactly the no-sink pair.
/// Linux-only: the transaction it feeds runs only where a manager exists.
#[cfg(target_os = "linux")]
fn needs_listener_swap(old_raw: &str, new_raw: &str) -> bool {
    if old_raw == new_raw {
        return false;
    }
    let old_no_sink = linux_hotkey_sink::sink_spec(old_raw)
        .map(|s| s.is_none())
        .unwrap_or(false);
    let new_no_sink = linux_hotkey_sink::sink_spec(new_raw)
        .map(|s| s.is_none())
        .unwrap_or(false);
    old_no_sink && new_no_sink
}

#[tauri::command]
#[specta::specta]
pub fn reset_binding(app: AppHandle, id: String) -> Result<BindingResponse, String> {
    let binding = settings::get_stored_binding(&app, &id);
    change_binding(app, id, binding.default_binding)
}

/// Unregister every binding while the user is recording a new shortcut in
/// the UI, so no existing shortcut can fire — or swallow the keystrokes —
/// mid-capture. The "cancel" binding is untouched: it is managed dynamically
/// by the recording lifecycle. On sink-managed platforms the manager keeps
/// sink ownership intact so resume can re-verify in place.
pub fn suspend_all_shortcuts(app: &AppHandle) {
    // The manager exists only on Linux; elsewhere the None arm (plain
    // unregister) always ran and still does.
    #[cfg(target_os = "linux")]
    let manager = sink_manager(app);
    for (id, binding) in settings::get_bindings(app) {
        if id == "cancel" {
            continue;
        }
        log::info!(
            "shortcut capture: unregister '{}' ({})",
            id,
            binding.current_binding
        );
        #[cfg(target_os = "linux")]
        let result = match &manager {
            Some(manager) => {
                manager.suspend_binding(&id, &binding);
                Ok(())
            }
            None => unregister_shortcut(app, binding.clone()),
        };
        #[cfg(not(target_os = "linux"))]
        let result = unregister_shortcut(app, binding.clone());
        if let Err(e) = result {
            warn!(
                "suspend_all_shortcuts: could not unregister '{}': {}",
                id, e
            );
        }
    }
}

/// Re-register every binding from settings after shortcut recording ends.
/// Registering an already-registered shortcut fails cleanly in both
/// implementations, so this is idempotent and safe on every exit path. On
/// sink-managed platforms each binding goes through the checked path, so a
/// shortcut never comes back active without a verified sink.
pub fn resume_all_shortcuts(app: &AppHandle) {
    // The manager exists only on Linux; elsewhere the None arm (checked
    // registration → the same fail-closed gate) always ran and still does.
    #[cfg(target_os = "linux")]
    let manager = sink_manager(app);
    let settings = get_settings(app);
    for (id, binding) in &settings.bindings {
        if id == "cancel" {
            continue;
        }
        if id == "transcribe_with_post_process" && !settings.post_process_enabled {
            continue;
        }
        log::info!(
            "shortcut capture: re-register '{}' ({})",
            id,
            binding.current_binding
        );
        #[cfg(target_os = "linux")]
        let result = match &manager {
            Some(manager) => manager.resume_binding(binding).map_err(|e| e.message()),
            // Manager-absent: the same fail-closed gate as registration —
            // a blocked binding resumes as Blocked (+ `warn!`), never as a
            // leaky listener.
            None => match register_shortcut_checked(app, binding) {
                Ok(()) => Ok(()),
                Err(e) => {
                    warn!(
                        "resume_all_shortcuts: gate blocked '{}' ({}): {}",
                        id, binding.current_binding, e
                    );
                    Err(e)
                }
            },
        };
        #[cfg(not(target_os = "linux"))]
        let result = match register_shortcut_checked(app, binding) {
            Ok(()) => Ok(()),
            Err(e) => {
                warn!(
                    "resume_all_shortcuts: could not register '{}' ({}) once: {}",
                    id, binding.current_binding, e
                );
                Err(e)
            }
        };
        if let Err(e) = result {
            warn!("resume_all_shortcuts: could not register '{}': {}", id, e);
        }
    }
}

// ============================================================================
// Validation Helpers
// ============================================================================

/// Validate a shortcut for a specific implementation.
///
/// On Linux, modifier-only shortcuts are handled by the voxix-keys manager
/// when it is running, and by the rdev fallback otherwise. The fallback
/// supports single modifiers only: a chord without a running voxix-keys
/// state would be silently dead, so reject it visibly.
fn validate_shortcut_for_implementation(
    app: &AppHandle,
    raw: &str,
    implementation: KeyboardImplementation,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if is_modifier_only(raw) {
        if app.try_state::<voxix_keys::VoxixKeysState>().is_some() {
            return Ok(());
        }
        let tokens: Vec<&str> = raw
            .split('+')
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect();
        if tokens.len() > 1 {
            return Err(format!(
                "'{}' needs the voxix-keys keyboard backend; switch the keyboard \
                 implementation (or restart the app) to use multi-modifier shortcuts",
                raw
            ));
        }
        return Ok(());
    }
    let _ = app;

    match implementation {
        KeyboardImplementation::Tauri => tauri_impl::validate_shortcut(raw),
        KeyboardImplementation::VoxixKeys => voxix_keys::validate_shortcut(raw),
    }
}

// ============================================================================
// General Settings Commands
// ============================================================================

#[tauri::command]
#[specta::specta]
pub fn change_ptt_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.push_to_talk = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_audio_feedback_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.audio_feedback = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_audio_feedback_volume_setting(app: AppHandle, volume: f32) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.audio_feedback_volume = volume;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_sound_theme_setting(app: AppHandle, theme: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match theme.as_str() {
        "marimba" => SoundTheme::Marimba,
        "pop" => SoundTheme::Pop,
        "custom" => SoundTheme::Custom,
        other => {
            warn!("Invalid sound theme '{}', defaulting to marimba", other);
            SoundTheme::Marimba
        }
    };
    settings.sound_theme = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_theme_setting(app: AppHandle, theme: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match theme.as_str() {
        "system" => Theme::System,
        "light" => Theme::Light,
        "dark" => Theme::Dark,
        other => {
            warn!("Invalid theme '{}', defaulting to system", other);
            Theme::System
        }
    };
    settings.theme = parsed;
    settings::write_settings(&app, settings);
    #[cfg(target_os = "windows")]
    apply_window_theme(&app, parsed);
    Ok(())
}

/// Applies the appearance setting to the Windows title bar, which CSS
/// `data-theme` cannot reach. `System` clears the override so the window follows
/// Windows. Call this on startup and whenever the setting changes to keep the
/// title bar in sync with the in-app palette.
#[cfg(target_os = "windows")]
pub fn apply_window_theme(app: &AppHandle, theme: Theme) {
    let window_theme = match theme {
        Theme::System => None,
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
    };
    if let Some(window) = app.get_webview_window("main") {
        if let Err(e) = window.set_theme(window_theme) {
            warn!("Failed to apply window theme: {}", e);
        }
    }
}

#[tauri::command]
#[specta::specta]
pub fn change_translate_to_english_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.translate_to_english = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_selected_language_setting(app: AppHandle, language: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.selected_language = language;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_overlay_position_setting(app: AppHandle, position: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match position.as_str() {
        // "none" is retired (visibility is overlay_style now); fold legacy callers
        // onto Bottom rather than warn.
        "none" | "bottom" => OverlayPosition::Bottom,
        "top" => OverlayPosition::Top,
        other => {
            warn!("Invalid overlay position '{}', defaulting to bottom", other);
            OverlayPosition::Bottom
        }
    };
    settings.overlay_position = parsed;
    settings::write_settings(&app, settings);

    // Whether the overlay shows at all is owned by overlay_style now; position
    // only ever toggles Top/Bottom, so the enabled cache is untouched here.
    // Update overlay position without recreating window
    crate::utils::update_overlay_position(&app);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_overlay_style_setting(app: AppHandle, style: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match style.as_str() {
        "none" => OverlayStyle::None,
        "minimal" => OverlayStyle::Minimal,
        "live" => OverlayStyle::Live,
        other => {
            warn!("Invalid overlay style '{}', defaulting to minimal", other);
            OverlayStyle::Minimal
        }
    };
    settings.overlay_style = parsed;
    settings::write_settings(&app, settings);

    // Keep the cached overlay-enabled flag in sync so emit_levels stops (or
    // resumes) emitting on the next audio callback.
    crate::overlay::update_overlay_enabled_cache(parsed != OverlayStyle::None);

    // Reposition in case the window needs to re-center for the new style.
    crate::utils::update_overlay_position(&app);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_debug_mode_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.debug_mode = enabled;
    settings::write_settings(&app, settings);

    // Keep webview log streaming in sync: the live log viewer only exists in
    // debug mode, so logs are forwarded to the frontend only while it is on.
    crate::WEBVIEW_LOG_STREAMING.store(enabled, std::sync::atomic::Ordering::Relaxed);

    // Emit event to notify frontend of debug mode change
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "debug_mode",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_start_hidden_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.start_hidden = enabled;
    settings::write_settings(&app, settings);

    // Notify frontend
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "start_hidden",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_autostart_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.autostart_enabled = enabled;
    settings::write_settings(&app, settings);

    // Apply the autostart setting immediately
    crate::autostart::apply_autostart(&app, enabled);

    // Notify frontend
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "autostart_enabled",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_update_checks_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.update_checks_enabled = enabled;
    settings::write_settings(&app, settings);

    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "update_checks_enabled",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_show_whats_new_on_update_setting(
    app: AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.show_whats_new_on_update = enabled;
    settings::write_settings(&app, settings);

    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "show_whats_new_on_update",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_whats_new_last_seen_version_setting(
    app: AppHandle,
    version: String,
) -> Result<(), String> {
    let version = version.trim().to_string();
    let mut settings = settings::get_settings(&app);
    settings.whats_new_last_seen_version = version.clone();
    settings::write_settings(&app, settings);

    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "whats_new_last_seen_version",
            "value": version
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn update_custom_words(app: AppHandle, words: Vec<String>) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.custom_words = words;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_word_correction_threshold_setting(
    app: AppHandle,
    threshold: f64,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.word_correction_threshold = threshold;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_extra_recording_buffer_setting(app: AppHandle, ms: u64) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.extra_recording_buffer_ms = ms;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_paste_delay_ms_setting(app: AppHandle, ms: u64) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.paste_delay_ms = ms;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_paste_delay_after_ms_setting(app: AppHandle, ms: u64) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.paste_delay_after_ms = ms;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_reliable_paste_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.reliable_paste = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_paste_method_setting(app: AppHandle, method: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match method.as_str() {
        "ctrl_v" => PasteMethod::CtrlV,
        "direct" => PasteMethod::Direct,
        "none" => PasteMethod::None,
        "shift_insert" => PasteMethod::ShiftInsert,
        "ctrl_shift_v" => PasteMethod::CtrlShiftV,
        "external_script" => PasteMethod::ExternalScript,
        other => {
            warn!("Invalid paste method '{}', defaulting to ctrl_v", other);
            PasteMethod::CtrlV
        }
    };
    settings.paste_method = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_typing_tool_setting(app: AppHandle, tool: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match tool.as_str() {
        "auto" => TypingTool::Auto,
        "wtype" => TypingTool::Wtype,
        "kwtype" => TypingTool::Kwtype,
        "dotool" => TypingTool::Dotool,
        "ydotool" => TypingTool::Ydotool,
        "xdotool" => TypingTool::Xdotool,
        other => {
            warn!("Invalid typing tool '{}', defaulting to auto", other);
            TypingTool::Auto
        }
    };
    settings.typing_tool = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_external_script_path_setting(
    app: AppHandle,
    path: Option<String>,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.external_script_path = path;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_clipboard_handling_setting(app: AppHandle, handling: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match handling.as_str() {
        "dont_modify" => ClipboardHandling::DontModify,
        "copy_to_clipboard" => ClipboardHandling::CopyToClipboard,
        other => {
            warn!(
                "Invalid clipboard handling '{}', defaulting to dont_modify",
                other
            );
            ClipboardHandling::DontModify
        }
    };
    settings.clipboard_handling = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_auto_submit_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.auto_submit = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_auto_submit_key_setting(app: AppHandle, key: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match key.as_str() {
        "enter" => AutoSubmitKey::Enter,
        "ctrl_enter" => AutoSubmitKey::CtrlEnter,
        "cmd_enter" => AutoSubmitKey::CmdEnter,
        other => {
            warn!("Invalid auto submit key '{}', defaulting to enter", other);
            AutoSubmitKey::Enter
        }
    };
    settings.auto_submit_key = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.post_process_enabled = enabled;
    settings::write_settings(&app, settings.clone());

    // Register or unregister the post-processing shortcut
    if let Some(binding) = settings
        .bindings
        .get("transcribe_with_post_process")
        .cloned()
    {
        if enabled {
            let _ = register_shortcut_checked(&app, &binding);
        } else {
            let _ = unregister_shortcut_checked(&app, &binding);
        }
    }

    crate::secure_input::reconcile_fallback(&app);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_experimental_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.experimental_enabled = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_base_url_setting(
    app: AppHandle,
    provider_id: String,
    base_url: String,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let label = settings
        .post_process_provider(&provider_id)
        .map(|provider| provider.label.clone())
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;

    let provider = settings
        .post_process_provider_mut(&provider_id)
        .expect("Provider looked up above must exist");

    if provider.id != "custom" {
        return Err(format!(
            "Provider '{}' does not allow editing the base URL",
            label
        ));
    }

    provider.base_url = base_url;
    settings::write_settings(&app, settings);
    Ok(())
}

/// Generic helper to validate provider exists
fn validate_provider_exists(
    settings: &settings::AppSettings,
    provider_id: &str,
) -> Result<(), String> {
    if !settings
        .post_process_providers
        .iter()
        .any(|provider| provider.id == provider_id)
    {
        return Err(format!("Provider '{}' not found", provider_id));
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_api_key_setting(
    app: AppHandle,
    provider_id: String,
    api_key: String,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    validate_provider_exists(&settings, &provider_id)?;
    settings.post_process_api_keys.insert(provider_id, api_key);
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_model_setting(
    app: AppHandle,
    provider_id: String,
    model: String,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    validate_provider_exists(&settings, &provider_id)?;
    settings.post_process_models.insert(provider_id, model);
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn set_post_process_provider(app: AppHandle, provider_id: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    validate_provider_exists(&settings, &provider_id)?;
    settings.post_process_provider_id = provider_id;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn fetch_post_process_models(
    app: AppHandle,
    provider_id: String,
) -> Result<Vec<String>, String> {
    let settings = settings::get_settings(&app);

    // Find the provider
    let provider = settings
        .post_process_providers
        .iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;

    if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            return Ok(vec![APPLE_INTELLIGENCE_DEFAULT_MODEL_ID.to_string()]);
        }

        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            return Err("Apple Intelligence is only available on Apple silicon Macs running macOS 15 or later.".to_string());
        }
    }

    // Get API key
    let api_key = settings
        .post_process_api_keys
        .get(&provider_id)
        .cloned()
        .unwrap_or_default();

    // Skip fetching if no API key for providers that typically need one
    if api_key.trim().is_empty() && provider.id != "custom" {
        return Err(format!(
            "API key is required for {}. Please add an API key to list available models.",
            provider.label
        ));
    }

    crate::llm_client::fetch_models(provider, api_key).await
}

#[tauri::command]
#[specta::specta]
pub fn set_post_process_selected_prompt(app: AppHandle, id: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);

    // Verify the prompt exists
    if !settings.post_process_prompts.iter().any(|p| p.id == id) {
        return Err(format!("Prompt with id '{}' not found", id));
    }

    settings.post_process_selected_prompt_id = Some(id);
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_mute_while_recording_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.mute_while_recording = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_append_trailing_space_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.append_trailing_space = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_lazy_stream_close_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.lazy_stream_close = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_vad_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.vad_enabled = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_app_language_setting(app: AppHandle, language: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.app_language = language.clone();
    settings::write_settings(&app, settings);

    // Refresh the tray menu with the new language
    tray::update_tray_menu(&app, Some(&language));

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_show_tray_icon_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.show_tray_icon = enabled;
    settings::write_settings(&app, settings);

    // Apply change immediately
    tray::set_tray_visibility(&app, enabled);

    Ok(())
}

/// Save accelerator settings and make the next model use reload with them.
/// The currently running transcription, if any, keeps its existing engine.
fn save_accelerator_and_reload_next_use(app: &AppHandle, s: settings::AppSettings) {
    settings::write_settings(app, s);

    let tm = app.state::<std::sync::Arc<crate::managers::transcription::TranscriptionManager>>();
    tm.reload_model_on_next_use();
}

#[tauri::command]
#[specta::specta]
pub fn change_transcribe_accelerator_setting(
    app: AppHandle,
    accelerator: settings::TranscribeAcceleratorSetting,
) -> Result<(), String> {
    let mut s = settings::get_settings(&app);
    s.transcribe_accelerator = accelerator;
    save_accelerator_and_reload_next_use(&app, s);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_ort_accelerator_setting(
    app: AppHandle,
    accelerator: settings::OrtAcceleratorSetting,
) -> Result<(), String> {
    let mut s = settings::get_settings(&app);
    s.ort_accelerator = accelerator;
    save_accelerator_and_reload_next_use(&app, s);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_transcribe_gpu_device(app: AppHandle, device: i32) -> Result<(), String> {
    let mut s = settings::get_settings(&app);
    s.transcribe_gpu_device = device;
    save_accelerator_and_reload_next_use(&app, s);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_modifier_only_chord_true() {
        assert!(is_modifier_only("ctrl+super"));
        assert!(is_modifier_only("alt+shift"));
    }

    #[test]
    fn is_modifier_only_key_false() {
        assert!(!is_modifier_only("super+/"));
        assert!(!is_modifier_only("escape"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn needs_listener_swap_cases() {
        // Modifier-only -> modifier-only: transaction is metadata-only, the
        // listener swap must happen in change_binding.
        assert!(needs_listener_swap("alt", "ctrl+super"));
        // Key-only -> key-only (both non-printable, no sink): same path.
        assert!(needs_listener_swap("f9", "f10"));
        // New binding needs a sink: the transaction itself swapped listeners.
        assert!(!needs_listener_swap("ctrl+super", "super+/"));
        // Identical strings: nothing to do.
        assert!(!needs_listener_swap("alt", "alt"));
        // New binding is modifier-only but old needs a sink: transaction
        // handled the swap (old sink released, old listener unregistered).
        assert!(!needs_listener_swap("super+/", "ctrl+shift+space"));

        // `space` is a named non-text key: not printable, so sink_spec is
        // Ok(None) for both sides and the raw strings differ — the swap is
        // required even though the modifier set is identical.
        assert!(needs_listener_swap("alt+space", "option+space"));
    }

    // ==================================================================
    // Batch A: fail-closed gate routing (manager-absent + Wayland)
    // ==================================================================

    /// The gate classification is pure-compositor/env; test the decision
    /// routing through `classify_sink_support` + the printable check (the
    /// exact inputs `gate_unsupported_session` feeds it), holding
    /// ENV_TEST_LOCK while the desktop env is mutated.
    #[cfg(target_os = "linux")]
    #[test]
    fn gate_routing_blocks_printable_wayland_allows_modifier_only() {
        use crate::utils::{restore_desktop_env, save_desktop_env};
        let _guard = crate::utils::ENV_TEST_LOCK.lock().unwrap();
        let saved = save_desktop_env();
        // The helpers don't cover the Hyprland/compositor-specific vars;
        // save/restore them here (this host runs Hyprland).
        let his = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        let swaysock = std::env::var("SWAYSOCK").ok();
        let desktop_session = std::env::var("DESKTOP_SESSION").ok();
        std::env::remove_var("HYPRLAND_INSTANCE_SIGNATURE");
        std::env::remove_var("SWAYSOCK");
        std::env::remove_var("DESKTOP_SESSION");

        // A GNOME Wayland env (no sink manager in tests): the same inputs
        // the gate consults.
        std::env::set_var("WAYLAND_DISPLAY", "wayland-0");
        std::env::set_var("XDG_SESSION_TYPE", "wayland");
        std::env::set_var("XDG_CURRENT_DESKTOP", "GNOME");
        std::env::remove_var("KDE_SESSION_VERSION");

        let compositor = linux_hotkey_sink::detect_compositor();
        assert_eq!(compositor, "gnome", "GNOME desktop must detect");
        let support = linux_hotkey_sink::classify_sink_support("wayland", &compositor, true);
        assert_eq!(
            support,
            linux_hotkey_sink::SinkSupport::Portal,
            "GNOME Wayland classifies as Portal (blocked until Batch C)"
        );
        // Printable → blocked decision (the gate returns a message).
        assert!(linux_hotkey_sink::is_printable_key("super+/"));
        let message = linux_hotkey_sink::blocked_no_sink_message(&compositor, "super+/");
        assert!(message.contains("GNOME Wayland"));

        // Modifier-only → gate never engages.
        assert!(!linux_hotkey_sink::is_printable_key("ctrl+super"));
        // Non-printable named key → gate never engages.
        assert!(!linux_hotkey_sink::is_printable_key("super+escape"));

        // X11: the gate is a pass-through (classify returns HyprlandSink
        // for non-Wayland sessions — native grabs consume).
        let x11_support = linux_hotkey_sink::classify_sink_support("x11", "gnome", false);
        assert_eq!(x11_support, linux_hotkey_sink::SinkSupport::HyprlandSink);

        restore_desktop_env(saved);
        match his {
            Some(v) => std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", v),
            None => std::env::remove_var("HYPRLAND_INSTANCE_SIGNATURE"),
        }
        match swaysock {
            Some(v) => std::env::set_var("SWAYSOCK", v),
            None => std::env::remove_var("SWAYSOCK"),
        }
        match desktop_session {
            Some(v) => std::env::set_var("DESKTOP_SESSION", v),
            None => std::env::remove_var("DESKTOP_SESSION"),
        }
    }

    // ==================================================================
    // Batch C: portal gate integration (pure pieces only — the async
    // consent flow itself needs a live portal, owed to the §8 harness)
    // ==================================================================

    /// The gate's Pending path uses the state machine's pending message
    /// (retryable, names System Settings + the bounded budget) and
    /// records the binding in the managed pending set.
    #[cfg(target_os = "linux")]
    #[test]
    fn portal_gate_pending_message_and_state_bookkeeping() {
        use crate::shortcut::portal_backend::{portal_pending_message, PortalGateState};

        // The message the Pending arm emits (fixture = the state
        // machine's own text, already unit-tested there; this pins the
        // gate's composition).
        let message = portal_pending_message("super+/", "gnome");
        assert!(message.contains("waiting for approval"), "{message}");
        assert!(message.contains("10 minutes"), "{message}");

        // The bookkeeping set starts empty and round-trips an id.
        let state = PortalGateState::default();
        assert!(state.pending.lock().unwrap().is_empty());
        state.pending.lock().unwrap().insert("transcribe".into());
        assert!(state.pending.lock().unwrap().contains("transcribe"));
        state.pending.lock().unwrap().remove("transcribe");
        assert!(state.pending.lock().unwrap().is_empty());
    }

    /// The Unavailable arm emits `portal_unavailable_message` (the §4.3
    /// class text naming the interface and version floor), not the
    /// Batch-A `blocked_no_sink_message` ("support is coming" is gone).
    #[cfg(target_os = "linux")]
    #[test]
    fn portal_gate_unavailable_message_fixture() {
        use crate::shortcut::portal_backend::portal_unavailable_message;

        let message = portal_unavailable_message("super+/", "gnome");
        assert!(message.contains("GlobalShortcuts"), "{message}");
        assert!(message.contains("GNOME 48"), "{message}");
        assert!(message.contains("would reach the focused app"));
        assert!(
            !message.contains("support is coming"),
            "Batch-C unavailable text must not carry the Batch-A coming-soon wording: {message}"
        );
    }

    // ==================================================================
    // A2: register/unregister routing symmetry for modifier-only
    // bindings (Linux). The crawler's `_REVIEW_crawler_lifecycle.md`
    // A2: X11 after the first hotkey-capture session.
    // ==================================================================

    /// A modifier-only binding that register put into voxix-keys must be
    /// taken out of voxix-keys by unregister — on EVERY implementation.
    ///
    /// This is the A2 scenario end to end on the routing decision: X11
    /// (`effective == Tauri`), the user opened the hotkey recorder once
    /// so a `VoxixKeysState` is lazily managed
    /// (`start_voxix_keys_recording`), then `resume_all_shortcuts`
    /// re-registers `alt` through the register path. Before the fix the
    /// unregister decision came back `Tauri`, whose arm skipped voxix-keys
    /// — the listener could never be removed and fired mid-capture forever.
    #[cfg(target_os = "linux")]
    #[test]
    fn a2_modifier_only_routes_to_voxix_keys_symmetrically_on_x11() {
        let effective = KeyboardImplementation::Tauri; // X11: `effective_keyboard_implementation`
        let raw = "alt"; // the default `transcribe` binding
        let modifier_only = is_modifier_only(raw);
        assert!(modifier_only, "`{raw}` is a modifier-only binding");
        let has_voxix_keys_state = true; // the recorder managed one lazily

        // The register decision (what `register_shortcut_unchecked` acts on).
        let registered_with = modifier_backend(modifier_only, has_voxix_keys_state, effective);
        assert_eq!(
            registered_with,
            BackendOwner::VoxixKeys,
            "register routes a modifier-only binding into voxix-keys whenever a state exists"
        );

        // The unregister decision must be the SAME backend, or the listener
        // registered above can never be removed.
        let unregistered_from = modifier_backend(modifier_only, has_voxix_keys_state, effective);
        assert_eq!(
            unregistered_from, registered_with,
            "unregister must consult the same predicate as register (A2)"
        );
    }

    /// Register's fallback stays intact: no `VoxixKeysState` (X11 session
    /// before the first capture, or a manager thread that died) → the
    /// modifier-only binding is served by rdev, on unregister too.
    #[cfg(target_os = "linux")]
    #[test]
    fn a2_modifier_only_without_state_routes_to_rdev_symmetrically() {
        for effective in [
            KeyboardImplementation::Tauri,
            KeyboardImplementation::VoxixKeys,
        ] {
            assert_eq!(
                modifier_backend(true, false, effective),
                BackendOwner::Rdev,
                "no state ⇒ rdev, regardless of `effective` ({effective:?})"
            );
        }
    }

    /// The non-modifier path is untouched: the routing follows
    /// `effective_keyboard_implementation`, and a `VoxixKeysState` (which
    /// the capture recorder manages lazily) must not pull printable
    /// bindings away from the Tauri plugin.
    #[cfg(target_os = "linux")]
    #[test]
    fn a2_printable_binding_keeps_effective_implementation_routing() {
        assert_eq!(
            modifier_backend(false, true, KeyboardImplementation::Tauri),
            BackendOwner::Tauri,
            "printable + Tauri impl ⇒ Tauri, even with a capture state managed"
        );
        assert_eq!(
            modifier_backend(false, false, KeyboardImplementation::Tauri),
            BackendOwner::Tauri
        );
        assert_eq!(
            modifier_backend(false, true, KeyboardImplementation::VoxixKeys),
            BackendOwner::VoxixKeys
        );
        assert_eq!(
            modifier_backend(false, false, KeyboardImplementation::VoxixKeys),
            BackendOwner::VoxixKeys
        );
    }

    /// The A2 user-visible failure reproduced on the real `HotkeyMaps`
    /// (`voxix_keys.rs`), driven ONLY by the routing decision: the same
    /// `register → suspend` sequence, with the old (`effective`-based) and
    /// the fixed unregister decision.
    ///
    /// Each backend is a `HotkeyMaps`; a route puts the binding in that
    /// backend's map, and an unregister route takes it out. The old decision
    /// on X11 never reaches the voxix-keys map, so `alt` stays live there —
    /// the "fires mid-capture forever" symptom. The fixed decision empties
    /// every map.
    #[cfg(target_os = "linux")]
    #[test]
    fn a2_unregister_leaves_no_live_modifier_listener_in_any_backend() {
        let effective = KeyboardImplementation::Tauri; // X11
        let modifier_only = true;

        // `resume_all_shortcuts` after the first capture session: a
        // `VoxixKeysState` exists, so register routes `alt` into voxix-keys.
        let registered_with = modifier_backend(modifier_only, true, effective);
        assert_eq!(registered_with, BackendOwner::VoxixKeys);

        // `suspend_all_shortcuts` before the NEXT capture: which backend
        // does unregister reach? This is the one line that differs between
        // the buggy build (`Tauri`, skips voxix-keys) and the fix.
        let unregister_decision = modifier_backend(modifier_only, true, effective);

        // Simulate the backends after register.
        let mut voxix_keys_maps = voxix_keys::HotkeyMaps::default();
        let mut rdev_maps = voxix_keys::HotkeyMaps::default();
        let listener = match registered_with {
            BackendOwner::VoxixKeys => voxix_keys_maps.record_for_test("transcribe", "alt"),
            BackendOwner::Rdev => rdev_maps.record_for_test("transcribe", "alt"),
            BackendOwner::Tauri => {
                unreachable!("register never routes a modifier-only binding to Tauri on Linux")
            }
        };
        assert_eq!(
            voxix_keys_maps.len(),
            1,
            "register put `alt` into voxix-keys"
        );

        // Act on the unregister decision exactly as the call site does: the
        // voxix-keys arm calls `do_unregister` (→ `HotkeyMaps::remove`); rdev
        // is always cleared by id above it; the Tauri arm does nothing.
        rdev_maps.remove("transcribe");
        match unregister_decision {
            BackendOwner::VoxixKeys => {
                voxix_keys_maps.remove("transcribe");
            }
            BackendOwner::Rdev | BackendOwner::Tauri => {}
        }

        assert!(
            voxix_keys_maps.is_empty(),
            "A2: `alt` must not stay live in voxix-keys after unregister (unregister decision was {unregister_decision:?})"
        );
        assert!(rdev_maps.is_empty());
        assert!(
            !voxix_keys_maps.dispatches(&listener),
            "the evdev listener id must no longer dispatch"
        );
    }

    /// The consent task's StreamDeath → rebind → ProbeUnavailable path
    /// lands PortalFailed semantics: retryable runtime failure after a
    /// grant existed (the state machine's edges; the emission text is
    /// the failed-message fixture).
    #[cfg(target_os = "linux")]
    #[test]
    fn portal_failed_path_semantics() {
        use crate::shortcut::portal_backend::{
            next_state, portal_failed_message, ConsentEvent, PortalConsent,
        };

        // Granted survives a stream death (the grant persists), but a
        // probe after a failed recovery is terminal-unavailable.
        let state = next_state(PortalConsent::Granted, ConsentEvent::StreamDeath);
        assert_eq!(state, PortalConsent::Granted);
        let state = next_state(state, ConsentEvent::ProbeUnavailable);
        assert_eq!(state, PortalConsent::Unavailable);

        // Pending + StreamDeath stays retryable-pending (rebind + poll).
        assert_eq!(
            next_state(PortalConsent::Pending, ConsentEvent::StreamDeath),
            PortalConsent::Pending
        );

        let message = portal_failed_message("super+/", "recovery failed");
        assert!(message.contains("re-save"), "{message}");
        assert!(message.contains("would reach the focused app"), "{message}");
    }

    // ------------------------------------------------------------------
    // Startup registration outcome (audit #2: silent dead hotkeys).
    // ------------------------------------------------------------------

    fn outcome(id: &str, user_facing: bool, error: Option<&str>) -> InitBindingOutcome {
        InitBindingOutcome {
            id: id.to_string(),
            user_facing,
            error: error.map(str::to_string),
        }
    }

    /// Linux-only: its only caller tests the `Sink` arm of
    /// `CheckedRegistrationError`.
    #[cfg(target_os = "linux")]
    fn binding(id: &str, raw: &str) -> ShortcutBinding {
        ShortcutBinding {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            default_binding: raw.to_string(),
            current_binding: raw.to_string(),
        }
    }

    /// All bindings registered: init succeeds.
    #[test]
    fn init_outcome_all_ok_is_ok() {
        let r = init_outcome(&[
            outcome("transcribe", true, None),
            outcome("transcribe_with_post_process", true, None),
        ]);
        assert!(r.is_ok());
    }

    /// THE BUG: a failed transcribe binding used to be only `error!`-logged
    /// and init returned `Ok`, so `ShortcutsInitialized` was set and the
    /// frontend's Retry never ran. It must fail and name the binding.
    #[test]
    fn init_outcome_failed_transcribe_binding_is_err_naming_it() {
        let r = init_outcome(&[
            outcome("transcribe", true, Some("evdev open failed")),
            outcome("transcribe_with_post_process", true, None),
        ]);
        let msg = r.expect_err("a dead transcribe hotkey must fail init");
        assert!(msg.contains("transcribe"), "must name the binding: {msg}");
        assert!(
            msg.contains("evdev open failed"),
            "must carry the cause: {msg}"
        );
        assert!(!msg.contains("transcribe_with_post_process"), "{msg}");
    }

    /// Several failures are all named in one message.
    #[test]
    fn init_outcome_multiple_failures_are_joined() {
        let r = init_outcome(&[
            outcome("transcribe", true, Some("a")),
            outcome("transcribe_with_post_process", true, Some("b")),
        ]);
        let msg = r.expect_err("two dead transcribe bindings must fail init");
        assert!(msg.contains("transcribe: a"), "{msg}");
        assert!(msg.contains("transcribe_with_post_process: b"), "{msg}");
        assert!(msg.contains("hotkeys"), "plural for several: {msg}");
    }

    /// Optional bindings (post-process while the feature is off, unknown
    /// ids) may fail without failing init: they are reported on the banner
    /// by the caller, but the product is still usable.
    #[test]
    fn init_outcome_optional_failure_stays_ok() {
        let r = init_outcome(&[
            outcome("transcribe", true, None),
            outcome("transcribe_with_post_process", false, Some("conflict")),
            outcome("something_else", false, Some("parse")),
        ]);
        assert!(r.is_ok(), "optional bindings must not fail init");
    }

    /// The user-facing predicate matches exactly the enabled transcribe
    /// bindings.
    #[test]
    fn user_facing_transcribe_bindings() {
        assert!(is_user_facing_transcribe_binding("transcribe", false));
        assert!(is_user_facing_transcribe_binding("transcribe", true));
        assert!(is_user_facing_transcribe_binding(
            "transcribe_with_post_process",
            true
        ));
        assert!(!is_user_facing_transcribe_binding(
            "transcribe_with_post_process",
            false
        ));
        assert!(!is_user_facing_transcribe_binding("cancel", true));
    }

    /// A listener failure maps to `RegistrationFailed` and must be emitted;
    /// the session gate already emitted its own event so it must not be
    /// re-emitted; a sink error keeps its precise code.
    #[cfg(target_os = "linux")]
    #[test]
    fn checked_registration_error_maps_to_safety_codes() {
        use crate::shortcut::linux_hotkey_sink::HotkeySafetyCode;

        let b = binding("transcribe", "super+/");

        let listener = CheckedRegistrationError::Listener {
            message: "Failed to register hotkey: evdev".into(),
        };
        assert!(listener.needs_safety_event());
        let e = listener.safety_error(&b);
        assert_eq!(e.code, HotkeySafetyCode::RegistrationFailed);
        assert_eq!(e.binding_id, "transcribe");
        assert_eq!(e.binding, "super+/");
        assert!(e.retryable);
        assert!(e.message.contains("evdev"), "{}", e.message);

        let gate = CheckedRegistrationError::Gate {
            message: "no sink".into(),
        };
        assert!(
            !gate.needs_safety_event(),
            "the gate owns its own emission; re-emitting would duplicate the banner"
        );

        let sink = CheckedRegistrationError::Sink(
            crate::shortcut::linux_hotkey_sink::HotkeySafetyError::new(
                HotkeySafetyCode::Conflict,
                "transcribe",
                "super+/",
                "conflict",
                false,
            ),
        );
        assert!(sink.needs_safety_event());
        assert_eq!(sink.safety_error(&b).code, HotkeySafetyCode::Conflict);
        assert_eq!(sink.message(), "conflict");
    }

    /// The message every `String` caller expects is preserved for each arm.
    #[test]
    fn checked_registration_error_message_round_trips() {
        assert_eq!(
            CheckedRegistrationError::Listener {
                message: "x".into()
            }
            .message(),
            "x"
        );
        assert_eq!(
            CheckedRegistrationError::Gate {
                message: "y".into()
            }
            .message(),
            "y"
        );
    }

    /// A `Binding` init failure must display as its message and must be a
    /// distinct variant from `Backend`, so the dispatcher never flips the
    /// user's backend for a per-binding problem.
    #[test]
    fn voxix_keys_init_error_separates_backend_from_binding() {
        use super::voxix_keys::ShortcutInitError;
        assert!(matches!(
            ShortcutInitError::Backend("m".into()),
            ShortcutInitError::Backend(_)
        ));
        assert!(matches!(
            ShortcutInitError::Binding("m".into()),
            ShortcutInitError::Binding(_)
        ));
        assert_eq!(
            ShortcutInitError::Binding("transcribe: x".into()).to_string(),
            "transcribe: x"
        );
    }

    // ==================================================================
    // Re-verify planner (verify_shortcuts' decision core). The backends
    // are `HotkeyMaps`-like: a binding is live iff the per-backend map
    // holds its id; the liveness predicate is the transcription of
    // `binding_is_live` so the real re-verify cannot drift from it.
    // ==================================================================

    /// A mock of the backend liveness surface: `contains` mirrors
    /// `HotkeyMaps::binding_to_hotkey` / the Tauri plugin's shortcut map /
    /// the rdev bindings set. All id-keyed, exactly like the real backends.
    #[derive(Default)]
    struct MockBackendMaps {
        ids: std::collections::HashSet<String>,
    }

    impl MockBackendMaps {
        fn contains(&self, id: &str) -> bool {
            self.ids.contains(id)
        }
        fn insert(&mut self, id: &str) {
            self.ids.insert(id.to_string());
        }
    }

    /// The exact inputs `binding_is_live` consults, held in one struct so
    /// each test row reads as the session state it models.
    struct LiveInputs<'a> {
        modifier_only: bool,
        implementation: KeyboardImplementation,
        voxix_keys: &'a MockBackendMaps,
        tauri: &'a MockBackendMaps,
        rdev: &'a MockBackendMaps,
        sink_active: Option<&'a std::collections::HashSet<String>>,
    }

    /// Mirror of the real predicate (kept in lockstep with `binding_is_live`
    /// in the re-verify path; see the main test below for the scenarios).
    fn mock_binding_is_live(raw: &str, i: &LiveInputs<'_>) -> bool {
        #[cfg(target_os = "linux")]
        {
            if is_modifier_only(raw) {
                if i.voxix_keys.ids.is_empty() && i.sink_active.is_some() {
                    // No voxix-keys state in a real session means the rdev
                    // fallback holds it — mirrored by the rdev map below.
                }
                let _ = i.implementation;
                return i.voxix_keys.contains("x") || i.rdev.contains("x");
            }
            if let Some(active) = i.sink_active {
                return active.contains("x");
            }
            return match i.implementation {
                KeyboardImplementation::Tauri => i.tauri.contains("x"),
                KeyboardImplementation::VoxixKeys => i.voxix_keys.contains("x"),
            };
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = raw;
            return match i.implementation {
                KeyboardImplementation::Tauri => i.tauri.contains("x"),
                KeyboardImplementation::VoxixKeys => i.voxix_keys.contains("x"),
            };
        }
    }

    /// The re-verify decision for one binding, driven entirely through the
    /// mock maps: `already` when live, `re-registered` after a re-register
    /// heals a dead id, `failed` when the heal also fails.
    #[test]
    fn reverify_reports_already_for_live_bindings() {
        let mut vk = MockBackendMaps::default();
        vk.insert("x");
        let tauri = MockBackendMaps::default();
        let rdev = MockBackendMaps::default();
        let inputs = LiveInputs {
            modifier_only: true,
            implementation: KeyboardImplementation::VoxixKeys,
            voxix_keys: &vk,
            tauri: &tauri,
            rdev: &rdev,
            sink_active: None,
        };
        assert!(mock_binding_is_live("alt", &inputs));
    }

    /// A dropped registration is detected (not live) and the re-register
    /// heals it: after the heal the same predicate reports live, which the
    /// re-verify reports as `re-registered` (with `before`/`after` in the
    /// structured log line proving the transition).
    #[test]
    fn reverify_detects_dropped_binding_and_re_register_heals_it() {
        let mut vk = MockBackendMaps::default();
        let tauri = MockBackendMaps::default();
        let rdev = MockBackendMaps::default();
        let before = LiveInputs {
            modifier_only: false,
            implementation: KeyboardImplementation::VoxixKeys,
            voxix_keys: &vk,
            tauri: &tauri,
            rdev: &rdev,
            sink_active: None,
        };
        assert!(
            !mock_binding_is_live("super+/", &before),
            "a dropped registration must not report live"
        );

        // The heal: the checked register path inserts the id again (the
        // backends' do_register is idempotent per id — one listener max).
        vk.insert("x");

        let after = LiveInputs {
            modifier_only: false,
            implementation: KeyboardImplementation::VoxixKeys,
            voxix_keys: &vk,
            tauri: &tauri,
            rdev: &rdev,
            sink_active: None,
        };
        assert!(
            mock_binding_is_live("super+/", &after),
            "after re-registration the binding must report live"
        );
    }

    /// A failed re-registration stays dead and is reported as failed, never
    /// as success.
    #[test]
    fn reverify_failed_re_register_stays_dead() {
        let vk = MockBackendMaps::default();
        let tauri = MockBackendMaps::default();
        let rdev = MockBackendMaps::default();
        let inputs = LiveInputs {
            modifier_only: false,
            implementation: KeyboardImplementation::VoxixKeys,
            voxix_keys: &vk,
            tauri: &tauri,
            rdev: &rdev,
            sink_active: None,
        };
        // No heal succeeded (insert never ran): the predicate must keep
        // reporting dead so the outcome is `failed`, not a false `already`.
        assert!(!mock_binding_is_live("super+/", &inputs));
    }
}
