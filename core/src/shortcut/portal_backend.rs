//! GlobalShortcuts portal backend (GNOME 48+ / KDE Wayland) — the
//! suppression + legitimacy layer behind the fail-closed gate.
//!
//! Design consequence (plan §2.3): VoxiX's *trigger* stays evdev
//! (voxix-keys) on Wayland; the portal only stops the focused app from also
//! receiving the printable key. `Activated`/`Deactivated` streams are
//! liveness evidence and are **never dispatched** as a second trigger path
//! (double-fire guard).
//!
//! The file is split in two:
//!
//! 1. A **pure consent state machine** (`PortalConsent`, `ConsentEvent`,
//!    `next_state`) — unit-tested without any zbus involvement. Pending vs
//!    denied is NOT distinguishable through the portal API (electron#52218,
//!    portal spec); both surface as [`PortalConsent::Pending`].
//! 2. The **async backend** (`PortalBackend`) driving ashpd behind the state
//!    machine, modeled on global-hotkey PR #172: bind the session, ignore the
//!    BindShortcuts response error (GNOME 48 response bug xdp-gnome#177 —
//!    evidence comes from polling instead), and recover from portal restarts
//!    with a bounded rebind.
//!
//! Integration (gate branch, `HotkeySafetyCode::PortalPending/…` variants,
//! consent timers) is wired by the C-integration batch: the gate's
//! `SinkSupport::Portal` branch (`shortcut::mod::portal_gate`) spawns the
//! consent task over `PortalBackend::connect()`, and the async backend's
//! session-bind entry is `pub(crate)` for that task. The `#![allow(dead_
//! code)]` stays until every helper has a live caller (some exist only for
//! the harness paths), matching linux_hotkey_sink's checkpoint posture.
#![allow(dead_code)]

use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, GlobalShortcuts, ListShortcutsOptions, NewShortcut,
};
use ashpd::desktop::{CreateSessionOptions, Session};
use futures_util::StreamExt;
use log::{debug, info, warn};
use std::sync::Mutex;

/// App identity for the portal. `dev.xix3r.voxix` from tauri.conf.json —
/// GNOME keys shortcuts by app-id, so this must stay identical to the
/// .desktop id for the consent dialog and System Settings list to resolve to
/// Voxix.
pub(crate) const PORTAL_APP_ID: &str = "dev.xix3r.voxix";

/// Grace delay before the first `list_shortcuts` poll (the consent dialog
/// needs time; the BindShortcuts response is unreliable on GNOME 48).
const POLL_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// How long the caller may keep re-polling before settling Blocked (15 s ×
/// 10 min, §6.1). Purely informational here — the timer lives with the gate.
pub(crate) const CONSENT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
pub(crate) const CONSENT_POLL_BUDGET: std::time::Duration = std::time::Duration::from_secs(600);

// ============================================================================
// Pure consent state machine (no zbus in unit tests)
// ============================================================================

/// Consent states the backend can distinguish. Pending vs denied is NOT
/// distinguishable through the portal API — both surface as `Pending`, and
/// the user-facing text says "awaiting approval in System Settings" rather
/// than claiming failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PortalConsent {
    /// The portal reports the shortcuts as registered (permission store
    /// granted, or the bind response itself carried them on GNOME ≥49).
    Granted,
    /// Session exists but no granted shortcut is visible yet (dialog open,
    /// dismissed, or not answered). Retryable; bounded re-poll then settles.
    Pending,
    /// The GlobalShortcuts interface is absent (xdp-wlr, xdp-cosmic,
    /// GNOME <48, portal not running). Callers keep the Batch-A Blocked
    /// state; nothing to retry on this session.
    Unavailable,
}

/// Inputs the state machine consumes. The async backend maps every portal
/// outcome onto exactly one of these; nothing else reaches `next_state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConsentEvent {
    /// Session created successfully (create_session Ok). On GNOME 48 the
    /// subsequent bind response may *error* even though the request was
    /// accepted (xdp-gnome#177), so "bind ok" means the session exists.
    BindOk,
    /// Session creation failed — interface absent, portal dead, or any
    /// unrecoverable transport error.
    BindErr,
    /// `list_shortcuts` returned an empty shortcut list (dialog not yet
    /// answered / denied persistently).
    ListEmpty,
    /// `list_shortcuts` returned at least one shortcut (grants persist in
    /// the portal permission store).
    ListNonEmpty,
    /// The Activated/Deactivated stream terminated or the session closed
    /// (portal restart). Retryable: rebind, then poll again.
    StreamDeath,
    /// A later probe failed after a session existed (portal disappeared
    /// mid-session and recovery also failed). Terminal for this session.
    ProbeUnavailable,
}

/// Pure transition function. `Granted` is sticky (permission-store grants
/// persist); everything else keeps retrying until told otherwise.
pub(crate) fn next_state(state: PortalConsent, event: ConsentEvent) -> PortalConsent {
    use PortalConsent::{Granted, Pending, Unavailable};
    match (state, event) {
        // A granted session only degrades to Unavailable when the interface
        // itself is gone; a stream death on a granted session is recovered
        // transparently by rebind (stay Granted — the grant persists).
        (
            Granted,
            ConsentEvent::StreamDeath | ConsentEvent::ListNonEmpty | ConsentEvent::BindOk,
        ) => Granted,
        (Granted, ConsentEvent::ProbeUnavailable | ConsentEvent::BindErr) => Unavailable,
        (Granted, ConsentEvent::ListEmpty) => Granted,

        // Pending: evidence of a grant upgrades; absence keeps polling
        // (Pending vs denied is not distinguishable — keep the honest
        // "awaiting approval" surface); stream death is retryable.
        (Pending, ConsentEvent::ListNonEmpty) => Granted,
        (Pending, ConsentEvent::BindOk | ConsentEvent::ListEmpty | ConsentEvent::StreamDeath) => {
            Pending
        }
        (Pending, ConsentEvent::BindErr | ConsentEvent::ProbeUnavailable) => Unavailable,

        // Unavailable: only a successful re-probe revives it (e.g. the
        // portal package was installed while Voxix runs).
        (Unavailable, ConsentEvent::BindOk) => Pending,
        (Unavailable, ConsentEvent::ListNonEmpty) => Granted,
        (Unavailable, _) => Unavailable,
    }
}

/// User-facing message for a binding waiting on portal consent (the
/// Pending banner text, §6.1). The re-poll is bounded: 15 s × 10 min, then
/// the binding settles Blocked with the same text — the user must act.
pub(crate) fn portal_pending_message(raw: &str, compositor: &str) -> String {
    let settings_hint = match compositor {
        "gnome" => "System Settings → Keyboard → View and Customize Shortcuts",
        // xdp-kde surfaces the dialog and the app list through System
        // Settings too (Plasma 6).
        _ => "System Settings → Shortcuts",
    };
    format!(
        "Voxix is waiting for approval to consume '{raw}' on {compositor} Wayland — \
         approve it in the portal dialog or under {settings_hint} if you dismissed it. \
         Voxix re-checks for up to 10 minutes; after that, approve Voxix and restart it \
         (or re-save the shortcut) to apply this binding."
    )
}

/// User-facing message when the portal registration failed after a grant
/// existed (retryable runtime failure, §6.1's `PortalFailed` class).
pub(crate) fn portal_failed_message(raw: &str, detail: &str) -> String {
    format!(
        "Voxix lost its portal registration for '{raw}' ({detail}). \
         The key would reach the focused app until it recovers; pick a modifier-only \
         shortcut or re-save this binding to retry."
    )
}

/// User-facing message when the GlobalShortcuts interface is not available
/// at all (same class as the Batch-A Blocked text; kept separate so the gate
/// can distinguish `PortalUnavailable` from `BlockedNoSink` later).
pub(crate) fn portal_unavailable_message(raw: &str, compositor: &str) -> String {
    format!(
        "Voxix can't consume '{raw}' on {compositor} Wayland — no GlobalShortcuts \
         portal is available (GNOME 48+ or KDE Plasma 6 required). The key would \
         reach the focused app. Pick a modifier-only shortcut, or add the custom \
         shortcut manually."
    )
}

// ============================================================================
// Async backend (ashpd behind the state machine)
// ============================================================================

/// One portal-bound shortcut (suppression only; the evdev trigger is
/// untouched). `raw` is the human-readable binding for the portal dialog
/// description; the trigger never goes through the portal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortalShortcut {
    pub binding_id: String,
    pub raw: String,
}

impl PortalShortcut {
    fn new_shortcut(&self) -> NewShortcut {
        // `preferred_trigger` is deliberately omitted: the portal trigger
        // spec is keysym-based and a literal `CTRL+SHIFT+8` can never fire
        // on most layouts (PR #172 omits it for shifted combos too). The
        // evdev listener does the actual firing.
        NewShortcut::new(self.binding_id.clone(), format!("Voxix: {}", self.raw))
    }
}

/// Typed failure for the async layer. `InterfaceAbsent` maps onto
/// [`PortalConsent::Unavailable`]; everything else is a retryable runtime
/// failure.
#[derive(Debug)]
pub(crate) enum PortalError {
    /// GlobalShortcuts portal not found (xdp-wlr/cosmic, GNOME <48, portal
    /// not running) or the session could not be created.
    InterfaceAbsent(String),
    /// A portal call failed after a session existed.
    Failed(String),
}

impl PortalError {
    fn classify(err: &ashpd::Error) -> Self {
        match err {
            // PortalNotFound covers "no portal frontend at all" and "no
            // GlobalShortcuts impl"; both are the Unavailable class.
            ashpd::Error::PortalNotFound(_) => PortalError::InterfaceAbsent(format!("{err}")),
            _ => PortalError::Failed(format!("{err}")),
        }
    }
}

impl std::fmt::Display for PortalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PortalError::InterfaceAbsent(d) => write!(f, "portal unavailable: {d}"),
            PortalError::Failed(d) => write!(f, "portal failed: {d}"),
        }
    }
}

/// Async portal session lifecycle. All calls run on `tauri::async_runtime`
/// (tauri wraps our tokio); the gate spawns them and crosses results back
/// over std channels. Modeled on global-hotkey PR #172.
pub(crate) struct PortalBackend {
    portal: GlobalShortcuts,
    session: Option<Session<GlobalShortcuts>>,
    shortcuts: Vec<PortalShortcut>,
    /// Armed by [`PortalBackend::watch_session_death`]: one `true` arrives
    /// when the portal service's bus name is lost (StreamDeath evidence).
    /// Wrapped in a Mutex so the struct stays `Send + Sync` (the gate's
    /// consent task holds it across awaits).
    session_death: Option<Mutex<std::sync::mpsc::Receiver<bool>>>,
}

/// Managed app state anchoring the gate's portal bookkeeping (Batch C
/// integration): which bindings currently have a consent poll in flight.
/// The gate records a binding when its Portal branch reports Pending and
/// clears the record when the binding is re-registered, so repeated
/// registrations (resume, re-save) don't read a finished poller as live.
/// Retrieved via `app.state::<PortalGateState>()`; lib.rs manages it
/// beside the Hyprland sink manager.
#[derive(Default)]
pub(crate) struct PortalGateState {
    /// Binding ids with a live consent poll (the gate's Pending set).
    pub(crate) pending: Mutex<std::collections::HashSet<String>>,
}

impl PortalBackend {
    /// Create the portal proxy without a session. Cheap; used by
    /// `probe_and_bind` internally. Public for callers that only want the
    /// version probe for diagnostics.
    pub async fn connect() -> Result<Self, PortalError> {
        let portal = GlobalShortcuts::new()
            .await
            .map_err(|e| PortalError::classify(&e))?;
        info!(
            "portal: GlobalShortcuts interface version {} ({PORTAL_APP_ID})",
            portal.version()
        );
        Ok(Self {
            portal,
            session: None,
            shortcuts: Vec::new(),
            session_death: None,
        })
    }

    /// Portal interface version, for init diagnostics (§6.1).
    pub fn version(&self) -> u32 {
        self.portal.version()
    }

    /// Probe + create session + bind. `Unavailable` when the interface is
    /// absent; `Ok` returns the consent evidence collected so far (always
    /// `Pending` — the bind response is deliberately ignored per xdp-gnome#177;
    /// consent is only ever *confirmed* by `poll_consent`).
    ///
    /// The evdev trigger must stay off until a later `poll_consent` returns
    /// [`PortalConsent::Granted`].
    pub async fn probe_and_bind(
        shortcuts: &[PortalShortcut],
    ) -> Result<PortalConsent, PortalError> {
        let mut backend = Self::connect().await?;
        backend.create_session_and_bind(shortcuts).await?;
        Ok(PortalConsent::Pending)
    }

    /// Session creation + bind over an existing backend (recovery + gate
    /// path; C-integration's spawned consent task owns the session and
    /// polls it — `probe_and_bind` cannot, it drops its backend).
    pub(crate) async fn create_session_and_bind(
        &mut self,
        shortcuts: &[PortalShortcut],
    ) -> Result<(), PortalError> {
        // Close the old session first, error-tolerantly (PR #172 pattern):
        // a portal restart invalidated it already, and a stale session must
        // not block the new one.
        if let Some(session) = self.session.take() {
            if let Err(e) = session.close().await {
                debug!("portal: closing stale session failed (tolerated): {e}");
            }
        }
        // A new session invalidates the previous death watcher (PR #172
        // recovery): drop it so the gate doesn't read stale death
        // evidence from the closed session.
        self.session_death = None;
        let session = self
            .portal
            .create_session(CreateSessionOptions::default())
            .await
            .map_err(|e| PortalError::classify(&e))?;
        self.session = Some(session);
        self.shortcuts = shortcuts.to_vec();

        let new_shortcuts: Vec<NewShortcut> =
            shortcuts.iter().map(PortalShortcut::new_shortcut).collect();
        let request = self
            .portal
            .bind_shortcuts(
                self.session.as_ref().expect("session just created"),
                &new_shortcuts,
                None,
                BindShortcutsOptions::default(),
            )
            .await
            .map_err(|e| PortalError::classify(&e))?;

        // GNOME 48 BindShortcuts response bug (xdp-gnome#177, fixed in 49):
        // the response may carry an error even though the request was
        // accepted. Ignore it here — evidence comes from `poll_consent`.
        // On GNOME ≥49 a successful response's shortcut list is equally
        // accepted evidence, and `poll_consent` reads the same store.
        match request.response() {
            Ok(_bind) => {
                debug!(
                    "portal: BindShortcuts response received ({} shortcuts)",
                    shortcuts.len()
                );
            }
            Err(e) => {
                debug!("portal: ignoring BindShortcuts response error (xdp-gnome#177): {e}");
            }
        }
        Ok(())
    }

    /// Post-bind honesty check: `list_shortcuts` after a grace delay.
    /// Empty list ⇒ `Pending` (dialog dismissed or not yet answered);
    /// non-empty ⇒ `Granted` (persisted in the permission store).
    pub async fn poll_consent(&self) -> PortalConsent {
        let Some(session) = self.session.as_ref() else {
            return PortalConsent::Unavailable;
        };
        self.poll_consent_inner(session).await
    }

    async fn poll_consent_inner(&self, session: &Session<GlobalShortcuts>) -> PortalConsent {
        // Grace delay: give the dialog / store a moment before the first
        // read (PR #172 waits for the response instead; GNOME 48's response
        // is untrustworthy, so we wait a fixed grace and read the store).
        tokio::time::sleep(POLL_GRACE).await;
        match self
            .portal
            .list_shortcuts(session, ListShortcutsOptions::default())
            .await
        {
            Ok(request) => match request.response() {
                Ok(listed) if listed.shortcuts().is_empty() => PortalConsent::Pending,
                Ok(_listed) => PortalConsent::Granted,
                Err(_) => PortalConsent::Pending,
            },
            Err(_) => PortalConsent::Pending,
        }
    }

    /// Portal-restart recovery: close (error-tolerant) → create_session →
    /// rebind (PR #172 pattern). Death evidence arrives through
    /// `watch_session_death`'s portal-name watcher (the gate maps it to
    /// `ConsentEvent::StreamDeath` → this call).
    pub async fn rebind_all(&mut self) -> Result<(), PortalError> {
        let shortcuts = self.shortcuts.clone();
        self.create_session_and_bind(&shortcuts).await
    }

    /// Arm the death evidence the gate's consent task reacts to: a
    /// session ends either by the portal closing its bus name (portal
    /// restart — the §6.1 StreamDeath trigger) or an explicit Closed.
    ///
    /// ashpd 0.13's `Session::receive_closed` returns a stream that
    /// borrows the session (no `+ use<>` in this release — `receive_
    /// activated`/`receive_deactivated` do carry it, which is why the
    /// liveness logger spawns fine), so it cannot outlive `&self` on a
    /// spawned task. Deviation-from-plan note (the plan told implementers
    /// to verify and cite which mechanism is used): we watch the portal
    /// *service* presence instead — `zbus::fdo::DBusProxy::
    /// receive_name_owner_changed` filtered to
    /// `org.freedesktop.portal.Desktop` on our own connection. That is
    /// exactly the PR #172 "Activated-stream termination" death evidence
    /// the plan describes, delivered by the bus itself; a signal loss
    /// queues one `true`. Best-effort by design (liveness evidence).
    pub async fn watch_session_death(&mut self) {
        if self.session_death.is_some() {
            return; // already armed
        }
        let Ok(connection) = ashpd::zbus::Connection::session().await else {
            // No session bus at all (unit tests, headless CI): never
            // armed, `take_session_death` stays false — harmless.
            return;
        };
        let Ok(dbus) = ashpd::zbus::fdo::DBusProxy::new(&connection).await else {
            return;
        };
        let Ok(owner_changed) = dbus
            .receive_name_owner_changed_with_args(&[(0, "org.freedesktop.portal.Desktop")])
            .await
        else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(1);
        self.session_death = Some(Mutex::new(rx));
        tauri::async_runtime::spawn(async move {
            let mut owner_changed = owner_changed;
            // One item = the portal name changed owner. NameAcquired on a
            // fresh start also fires with a non-empty new owner (portal
            // restart recovery case), so only a *loss* (empty new owner)
            // counts as death.
            while let Some(signal) = owner_changed.next().await {
                // `Optional<UniqueName>` derefs to `Option<UniqueName>`;
                // an empty new owner = the name was released.
                let lost = signal
                    .args()
                    .ok()
                    .is_some_and(|args| args.new_owner().as_ref().is_none());
                if lost {
                    let _ = tx.send(true);
                    break;
                }
            }
            // Stream end (bus connection lost) is also StreamDeath.
            let _ = tx.send(true);
        });
    }

    /// Non-blocking read of the armed death evidence. `true` exactly when
    /// the portal service's bus name was lost since the last check (the
    /// gate maps it onto `ConsentEvent::StreamDeath` → `rebind_all`).
    pub fn take_session_death(&mut self) -> bool {
        match self.session_death.as_ref() {
            Some(rx) => rx.lock().unwrap().try_recv().unwrap_or(false),
            None => false,
        }
    }

    /// Subscribe to the portal's Activated stream. **Log-only**: these
    /// events prove the portal sees the chord, but the evdev listener is
    /// the trigger — dispatching here would double-fire (§2.3 guard).
    /// The stream ends on portal restart, which the caller maps to
    /// `StreamDeath` → `rebind_all`.
    pub async fn spawn_liveness_logger(&self) -> Result<(), PortalError> {
        let Some(session) = self.session.as_ref() else {
            return Err(PortalError::Failed("no session".into()));
        };
        let portal_activated = self.portal.receive_activated().await;
        let portal_deactivated = self.portal.receive_deactivated().await;
        let session_closed = session.receive_closed().await;

        // Each subscription failing is logged, not fatal: liveness evidence
        // is best-effort by design.
        let _ = session_closed.map_err(|e| debug!("portal: receive_closed unavailable: {e}"));

        if let Ok(mut activated) = portal_activated {
            tauri::async_runtime::spawn(async move {
                while let Some(event) = activated.next().await {
                    debug!(
                        "portal: Activated binding={} (log-only; evdev is the trigger)",
                        event.shortcut_id()
                    );
                }
                warn!("portal: Activated stream ended (portal restart?)");
            });
        }
        if let Ok(mut deactivated) = portal_deactivated {
            tauri::async_runtime::spawn(async move {
                while let Some(event) = deactivated.next().await {
                    debug!(
                        "portal: Deactivated binding={} (log-only)",
                        event.shortcut_id()
                    );
                }
            });
        }
        Ok(())
    }
}

// ============================================================================
// Tests — pure state machine + message fixtures, no zbus
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // Transition table
    // ------------------------------------------------------------------

    /// BindOk ⇒ Pending (GNOME 48 xdp-gnome#177: the bind response error is
    /// ignored and bind-ok alone is NOT grant evidence — the poll upgrades).
    #[test]
    fn bind_ok_leads_to_pending() {
        assert_eq!(
            next_state(PortalConsent::Unavailable, ConsentEvent::BindOk),
            PortalConsent::Pending
        );
        assert_eq!(
            next_state(PortalConsent::Pending, ConsentEvent::BindOk),
            PortalConsent::Pending
        );
        // A granted session surviving a rebind stays granted.
        assert_eq!(
            next_state(PortalConsent::Granted, ConsentEvent::BindOk),
            PortalConsent::Granted
        );
    }

    /// BindErr from an absent interface ⇒ Unavailable.
    #[test]
    fn bind_err_is_unavailable() {
        assert_eq!(
            next_state(PortalConsent::Pending, ConsentEvent::BindErr),
            PortalConsent::Unavailable
        );
        assert_eq!(
            next_state(PortalConsent::Unavailable, ConsentEvent::BindErr),
            PortalConsent::Unavailable
        );
    }

    /// ListEmpty stays Pending: pending vs denied is not distinguishable
    /// through the portal API — keep the honest "awaiting approval" surface
    /// and let the bounded re-poll (15 s × 10 min) settle it.
    #[test]
    fn list_empty_stays_pending() {
        assert_eq!(
            next_state(PortalConsent::Pending, ConsentEvent::ListEmpty),
            PortalConsent::Pending
        );
    }

    /// ListNonEmpty ⇒ Granted (permission-store evidence), from every
    /// non-granted state.
    #[test]
    fn list_non_empty_grants() {
        for state in [PortalConsent::Pending, PortalConsent::Unavailable] {
            assert_eq!(
                next_state(state, ConsentEvent::ListNonEmpty),
                PortalConsent::Granted,
                "{state:?} + ListNonEmpty must grant"
            );
        }
    }

    /// StreamDeath is retryable: Pending stays Pending (rebind + poll),
    /// Granted survives (the grant persists in the store even when the
    /// session dies).
    #[test]
    fn stream_death_is_retryable() {
        assert_eq!(
            next_state(PortalConsent::Pending, ConsentEvent::StreamDeath),
            PortalConsent::Pending
        );
        assert_eq!(
            next_state(PortalConsent::Granted, ConsentEvent::StreamDeath),
            PortalConsent::Granted
        );
    }

    /// ProbeUnavailable ⇒ Unavailable (terminal for the session until a
    /// successful re-probe).
    #[test]
    fn probe_unavailable_is_unavailable() {
        assert_eq!(
            next_state(PortalConsent::Pending, ConsentEvent::ProbeUnavailable),
            PortalConsent::Unavailable
        );
        assert_eq!(
            next_state(PortalConsent::Granted, ConsentEvent::ProbeUnavailable),
            PortalConsent::Unavailable
        );
    }

    /// Granted is sticky across poll outcomes that carry no new information.
    #[test]
    fn granted_is_sticky_on_quiet_events() {
        assert_eq!(
            next_state(PortalConsent::Granted, ConsentEvent::ListEmpty),
            PortalConsent::Granted
        );
        assert_eq!(
            next_state(PortalConsent::Granted, ConsentEvent::ListNonEmpty),
            PortalConsent::Granted
        );
    }

    /// A full lifecycle replay: probe → pending → granted → portal restart
    /// → recovered grant → interface gone.
    #[test]
    fn lifecycle_replay() {
        let mut state = PortalConsent::Unavailable;
        state = next_state(state, ConsentEvent::BindOk);
        assert_eq!(state, PortalConsent::Pending);
        state = next_state(state, ConsentEvent::ListEmpty);
        assert_eq!(state, PortalConsent::Pending);
        state = next_state(state, ConsentEvent::ListNonEmpty);
        assert_eq!(state, PortalConsent::Granted);
        state = next_state(state, ConsentEvent::StreamDeath);
        assert_eq!(state, PortalConsent::Granted);
        state = next_state(state, ConsentEvent::BindOk);
        assert_eq!(state, PortalConsent::Granted);
        state = next_state(state, ConsentEvent::ProbeUnavailable);
        assert_eq!(state, PortalConsent::Unavailable);
    }

    // ------------------------------------------------------------------
    // Message fixtures (§6.1 wording)
    // ------------------------------------------------------------------

    #[test]
    fn pending_message_names_system_settings_and_bounded_repoll() {
        let gnome = portal_pending_message("super+/", "gnome");
        assert!(
            gnome.contains("awaiting approval") || gnome.contains("waiting for approval"),
            "pending message must say approval is awaited: {gnome}"
        );
        assert!(
            gnome.contains("System Settings"),
            "pending message must point at System Settings: {gnome}"
        );
        assert!(
            gnome.contains("10 minutes"),
            "pending message must state the bounded re-poll budget: {gnome}"
        );
        assert!(
            gnome.contains("'super+/'"),
            "must quote the binding: {gnome}"
        );

        let kde = portal_pending_message("ctrl+shift+x", "kde");
        assert!(
            kde.contains("System Settings"),
            "KDE pending message must point at System Settings: {kde}"
        );
    }

    #[test]
    fn failed_message_is_retryable_advice() {
        let msg = portal_failed_message("super+/", "portal restart");
        assert!(
            msg.contains("re-save") && msg.contains("retry"),
            "failed message must offer the retry action: {msg}"
        );
        assert!(
            msg.contains("would reach the focused app"),
            "failed message must be honest about the leak window: {msg}"
        );
    }

    #[test]
    fn unavailable_message_names_version_floor() {
        let msg = portal_unavailable_message("super+/", "sway");
        assert!(
            msg.contains("GlobalShortcuts") && msg.contains("GNOME 48"),
            "unavailable message must name the interface and version floor: {msg}"
        );
    }

    // ------------------------------------------------------------------
    // PortalShortcut → NewShortcut mapping (pure side)
    // ------------------------------------------------------------------

    #[test]
    fn portal_shortcut_builds_dialog_descriptor_without_trigger() {
        let sc = PortalShortcut {
            binding_id: "transcribe".into(),
            raw: "super+/".into(),
        };
        let new = sc.new_shortcut();
        // NewShortcut has no public accessors on 0.13; the mapping is
        // exercised by construction here and by the harness E2E later.
        let _ = new;
    }

    #[test]
    fn poll_budget_constants_match_plan() {
        assert_eq!(CONSENT_POLL_INTERVAL, std::time::Duration::from_secs(15));
        assert_eq!(CONSENT_POLL_BUDGET, std::time::Duration::from_secs(600));
    }
}
