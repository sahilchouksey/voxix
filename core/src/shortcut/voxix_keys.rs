//! voxix keyboard adapter keyboard shortcut implementation
//!
//! This module provides an alternative to Tauri's global-shortcut plugin
//! using the voxix-keys library for more control over keyboard events.
//!
//! ## Architecture
//!
//! The implementation uses a dedicated manager thread that owns the `HotkeyManager`:
//!
//! ```text
//! ┌─────────────────┐     commands      ┌──────────────────────┐
//! │   Main Thread   │ ───────────────▶ │   Manager Thread     │
//! │                 │   (via channel)   │                      │
//! │ - register()    │                   │ - owns HotkeyManager │
//! │ - unregister()  │                   │ - polls for events   │
//! └─────────────────┘                   │ - dispatches actions │
//!                                       └──────────────────────┘
//! ```
//!
//! This design ensures thread-safety since `HotkeyManager` is only accessed
//! from a single thread. Commands (register/unregister) are sent via an mpsc
//! channel and responses are synchronously awaited.
//!
//! ## Recording Mode
//!
//! For UI key capture, a separate `KeyboardListener` is created on-demand and
//! polled from a dedicated recording thread. Events are emitted to the frontend
//! via Tauri's event system.

use log::{debug, error, info, warn};
use serde::Serialize;
use specta::Type;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use tauri::{AppHandle, Emitter, Manager};
use voxix_keys::{Hotkey, HotkeyId, HotkeyManager, HotkeyState, KeyboardListener, ManagerEvent};

#[cfg(not(target_os = "linux"))]
use crate::settings::get_settings;
use crate::settings::{self, ShortcutBinding};

use super::handler::handle_shortcut_event;

/// Commands that can be sent to the hotkey manager thread
enum ManagerCommand {
    Register {
        binding_id: String,
        hotkey_string: String,
        response: Sender<Result<(), String>>,
    },
    Unregister {
        binding_id: String,
        response: Sender<Result<(), String>>,
    },
    /// Liveness probe: does the manager's map hold `binding_id`?
    Contains {
        binding_id: String,
        response: Sender<bool>,
    },
    Shutdown,
}

/// The manager thread's binding <-> hotkey bookkeeping.
///
/// Both maps are mutated only through this type so the contract they encode
/// is unit-testable without an evdev device:
///
/// * **Id-keyed.** `remove(id)` drops whatever `HotkeyId` the id maps to
///   *right now*. It never consults the accelerator string, because neither
///   does the backend: `HotkeyManager::unregister` takes a `HotkeyId`, and
///   the Linux rdev fallback removes by binding id. The Tauri
///   global-shortcut plugin is the only accelerator-keyed backend.
/// * **At most one hotkey per id.** `take_stale` hands back the id's current
///   entry (and forgets it) so the caller can unregister it before inserting
///   a replacement.
///
/// The documented invariant, stated so no caller repeats BUG1: for any id,
/// `register(id, new)` followed by `unregister(id)` removes `new`. Callers
/// that replace a binding must therefore **unregister the old listener
/// first**, then register the new one
/// (`linux_hotkey_sink::change_binding_transaction`, steps 3 and 4).
#[derive(Debug, Default)]
pub(super) struct HotkeyMaps {
    binding_to_hotkey: HashMap<String, HotkeyId>,
    /// (binding_id, hotkey_string)
    hotkey_to_binding: HashMap<HotkeyId, (String, String)>,
}

impl HotkeyMaps {
    /// Forget and return the hotkey currently registered under `binding_id`,
    /// if any, so the caller can unregister it from the backend.
    fn take_stale(&mut self, binding_id: &str) -> Option<HotkeyId> {
        let old = self.binding_to_hotkey.remove(binding_id)?;
        self.hotkey_to_binding.remove(&old);
        Some(old)
    }

    /// Record `hotkey_id` as the one listener registered for
    /// (`binding_id`, `hotkey_string`). Self-consistent: if the id already
    /// mapped to another hotkey, that entry is evicted so it can no longer
    /// dispatch (the caller is still expected to `take_stale` + unregister
    /// it on the backend first).
    fn insert(&mut self, binding_id: &str, hotkey_string: &str, hotkey_id: HotkeyId) {
        if let Some(previous) = self
            .binding_to_hotkey
            .insert(binding_id.to_string(), hotkey_id)
        {
            self.hotkey_to_binding.remove(&previous);
        }
        self.hotkey_to_binding.insert(
            hotkey_id,
            (binding_id.to_string(), hotkey_string.to_string()),
        );
    }

    /// Forget and return the listener registered under `binding_id` as
    /// `(hotkey_id, hotkey_string)`. Id-keyed: the accelerator string is
    /// whatever the id currently maps to. `pub(super)` so the A2 routing
    /// test in `super` can exercise the production unregister op.
    pub(super) fn remove(&mut self, binding_id: &str) -> Option<(HotkeyId, String)> {
        let id = self.binding_to_hotkey.remove(binding_id)?;
        let (_, hotkey_string) = self.hotkey_to_binding.remove(&id)?;
        Some((id, hotkey_string))
    }

    /// The `(binding_id, hotkey_string)` a fired `HotkeyId` belongs to.
    fn lookup(&self, hotkey_id: &HotkeyId) -> Option<(&str, &str)> {
        self.hotkey_to_binding
            .get(hotkey_id)
            .map(|(binding_id, hotkey_string)| (binding_id.as_str(), hotkey_string.as_str()))
    }

    /// Whether a listener is currently registered for `binding_id` — the
    /// id-keyed liveness answer behind the re-verify probe.
    fn contains(&self, binding_id: &str) -> bool {
        self.binding_to_hotkey.contains_key(binding_id)
    }

    /// Number of listeners tracked (one per binding id). Test accessor.
    /// `pub(super)` for the A2 routing test in `super`.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.binding_to_hotkey.len()
    }

    /// Test accessor. `pub(super)` for the A2 routing test in `super`.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.binding_to_hotkey.is_empty()
    }

    /// The accelerator string currently registered under `binding_id`.
    /// Test accessor.
    #[cfg(test)]
    fn raw_of(&self, binding_id: &str) -> Option<&str> {
        self.binding_to_hotkey
            .get(binding_id)
            .and_then(|id| self.hotkey_to_binding.get(id))
            .map(|(_, hotkey_string)| hotkey_string.as_str())
    }

    /// Test-only seam for the routing tests in `super` (A2): record a
    /// listener for `binding_id` under the next sequential `HotkeyId`, the
    /// same ids `HotkeyManager::register` hands out in registration order.
    /// Mints the id the way this module's own tests do (its `#[serde(transparent)]`
    /// `Deserialize`); the `u32` field is crate-private to `voxix-keys`.
    #[cfg(test)]
    pub(super) fn record_for_test(&mut self, binding_id: &str, hotkey_string: &str) -> HotkeyId {
        let next = self
            .hotkey_to_binding
            .keys()
            .map(|id| id.as_u32())
            .max()
            .map_or(0, |max| max + 1);
        let id =
            serde_json::from_str(&next.to_string()).expect("HotkeyId deserializes from its u32");
        self.insert(binding_id, hotkey_string, id);
        id
    }

    /// Test accessor for `super` (A2): does `hotkey_id` still dispatch?
    #[cfg(test)]
    pub(super) fn dispatches(&self, hotkey_id: &HotkeyId) -> bool {
        self.lookup(hotkey_id).is_some()
    }
}

/// State for the voxix-keys shortcut manager
pub struct VoxixKeysState {
    /// Channel to send commands to the manager thread (wrapped in Mutex for Sync)
    command_sender: Mutex<Sender<ManagerCommand>>,
    /// Handle to the manager thread (wrapped in Mutex for Sync, allows proper join on drop)
    thread_handle: Mutex<Option<JoinHandle<()>>>,
    /// Recording listener for UI key capture (only active during recording)
    recording_listener: Mutex<Option<KeyboardListener>>,
    /// Flag indicating if we're in recording mode
    is_recording: AtomicBool,
    /// The binding ID being recorded (if any)
    recording_binding_id: Mutex<Option<String>>,
    /// Flag to stop recording loop
    recording_running: Arc<AtomicBool>,
}

/// Key event sent to frontend during recording mode
#[derive(Debug, Clone, Serialize, Type)]
pub struct FrontendKeyEvent {
    /// Currently pressed modifier keys
    pub modifiers: Vec<String>,
    /// The key that was pressed (if any)
    pub key: Option<String>,
    /// Whether this is a key down event
    pub is_key_down: bool,
    /// The full hotkey string (e.g., "option+space")
    pub hotkey_string: String,
}

impl VoxixKeysState {
    /// Create a new VoxixKeysState
    pub fn new(app: AppHandle) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<ManagerCommand>();

        // Use a oneshot channel to detect if the manager thread fails to start
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        // Start the manager thread
        let app_clone = app.clone();
        let thread_handle = thread::spawn(move || {
            Self::manager_thread(cmd_rx, app_clone, ready_tx);
        });

        // Wait for the manager thread to signal readiness (or failure)
        match ready_rx.recv() {
            Ok(Ok(())) => { /* manager thread is running */ }
            Ok(Err(e)) => {
                // Manager thread failed to start; wait for it to exit
                let _ = thread_handle.join();
                return Err(e);
            }
            Err(_) => {
                // Channel closed without sending — thread panicked or exited early
                let _ = thread_handle.join();
                return Err("Manager thread failed to start".into());
            }
        }

        Ok(Self {
            command_sender: Mutex::new(cmd_tx),
            thread_handle: Mutex::new(Some(thread_handle)),
            recording_listener: Mutex::new(None),
            is_recording: AtomicBool::new(false),
            recording_binding_id: Mutex::new(None),
            recording_running: Arc::new(AtomicBool::new(false)),
        })
    }

    /// The main manager thread - owns the HotkeyManager and processes commands
    fn manager_thread(
        cmd_rx: Receiver<ManagerCommand>,
        app: AppHandle,
        ready_tx: mpsc::SyncSender<Result<(), String>>,
    ) {
        info!("voxix-keys manager thread started");
        #[cfg(target_os = "linux")]
        info!(
            "voxix-keys using passive observation on Linux (no EVIOCGRAB; compositor key sink handles suppression)"
        );

        // Create the HotkeyManager in this thread.
        //
        // Linux is passive-only. EVIOCGRAB on Linux can freeze the entire
        // keyboard (especially with keyd, where Voxix would become the sole
        // path for every keystroke). On Wayland the compositor/desktop key
        // sink (see linux_hotkey_sink) consumes the hotkey so it does not
        // leak into the focused app.
        //
        // macOS and Windows keep their native suppression: an event tap and a
        // low-level keyboard hook respectively. That is not EVIOCGRAB and must
        // not be confused with the removed Linux blocking mode.
        #[cfg(target_os = "linux")]
        let manager = match HotkeyManager::new() {
            Ok(m) => m,
            Err(e) => {
                error!("Failed to create HotkeyManager: {}", e);
                let _ = ready_tx.send(Err(format!("Failed to create HotkeyManager: {}", e)));
                return;
            }
        };
        #[cfg(not(target_os = "linux"))]
        let manager = match HotkeyManager::new_with_blocking() {
            Ok(m) => m,
            Err(e) => {
                error!("Failed to create HotkeyManager: {}", e);
                let _ = ready_tx.send(Err(format!("Failed to create HotkeyManager: {}", e)));
                return;
            }
        };

        // Signal that the manager is ready
        if ready_tx.send(Ok(())).is_err() {
            error!("Manager thread: ready receiver dropped before we could signal");
            return;
        }

        // Maps binding IDs to HotkeyIds and hotkey strings, owned by the
        // manager thread. Every mutation goes through `HotkeyMaps` so the
        // id-keyed contract is unit-testable without an evdev device.
        let mut maps = HotkeyMaps::default();

        loop {
            // Check for manager events (non-blocking)
            while let Some(event) = manager.try_recv() {
                match event {
                    ManagerEvent::Hotkey(event) => {
                        if let Some((binding_id, hotkey_string)) = maps.lookup(&event.id) {
                            debug!(
                                "voxix-keys event: binding={}, hotkey={}, state={:?}",
                                binding_id, hotkey_string, event.state
                            );
                            let at = std::time::Instant::now();
                            let is_pressed = event.state == HotkeyState::Pressed;
                            handle_shortcut_event(&app, binding_id, hotkey_string, is_pressed, at);
                        }
                    }
                    ManagerEvent::OtherKey { modifier } => {
                        // A key that matched no registered hotkey. It never
                        // touches the recording; it only blocks a double-tap
                        // from going hands-free by accident.
                        let at = std::time::Instant::now();
                        if let Some(coordinator) =
                            app.try_state::<crate::TranscriptionCoordinator>()
                        {
                            coordinator.notify_other_key(modifier, at);
                        }
                    }
                }
            }

            // Check for commands (non-blocking with timeout)
            match cmd_rx.recv_timeout(std::time::Duration::from_millis(10)) {
                Ok(cmd) => match cmd {
                    ManagerCommand::Register {
                        binding_id,
                        hotkey_string,
                        response,
                    } => {
                        let result =
                            Self::do_register(&manager, &mut maps, &binding_id, &hotkey_string);
                        let _ = response.send(result);
                    }
                    ManagerCommand::Unregister {
                        binding_id,
                        response,
                    } => {
                        let result = Self::do_unregister(&manager, &mut maps, &binding_id);
                        let _ = response.send(result);
                    }
                    ManagerCommand::Contains {
                        binding_id,
                        response,
                    } => {
                        // The map entry is the registration: present iff
                        // the backend holds a live listener for the id.
                        let _ = response.send(maps.contains(&binding_id));
                    }
                    ManagerCommand::Shutdown => {
                        info!("voxix-keys manager thread shutting down");
                        break;
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // No command, continue
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    info!("Command channel disconnected, shutting down");
                    break;
                }
            }
        }

        info!("voxix-keys manager thread stopped");
    }

    /// Register a hotkey
    fn do_register(
        manager: &HotkeyManager,
        maps: &mut HotkeyMaps,
        binding_id: &str,
        hotkey_string: &str,
    ) -> Result<(), String> {
        let hotkey: Hotkey = hotkey_string
            .parse()
            .map_err(|e| format!("Failed to parse hotkey '{}': {}", hotkey_string, e))?;

        // Modifier-only hotkeys are registered here on Linux: the manager matches
        // them exactly (fires when exactly those modifiers go held, releases when
        // the match breaks), and the evdev listener sees every real keyboard —
        // including keyd's virtual device — regardless of Wayland/X11 focus. A
        // key-less hotkey left behind by a binding change is removed by id in
        // `do_unregister`/`do_register`'s self-heal, so it cannot keep matching
        // every press of that modifier (the old stale-Super bug).
        #[cfg(target_os = "linux")]
        if hotkey.key.is_none() {
            info!(
                "Registered modifier-only hotkey '{}' for '{}' (no key: fires while exactly these modifiers are held)",
                hotkey_string, binding_id
            );
        }

        // Self-heal: if a previous registration still sits under this binding
        // id (an older stale value, or a routing slip), drop it first so at
        // most one hotkey can ever exist per binding id.
        if let Some(old) = maps.take_stale(binding_id) {
            if let Err(e) = manager.unregister(old) {
                warn!("Failed to drop stale hotkey for '{}': {}", binding_id, e);
            }
        }

        let id = manager
            .register(hotkey)
            .map_err(|e| format!("Failed to register hotkey: {}", e))?;

        maps.insert(binding_id, hotkey_string, id);

        info!("voxix-keys: registered '{hotkey_string}' for '{binding_id}'");
        Ok(())
    }

    /// Unregister a hotkey
    fn do_unregister(
        manager: &HotkeyManager,
        maps: &mut HotkeyMaps,
        binding_id: &str,
    ) -> Result<(), String> {
        // Id-keyed: removes whatever accelerator the id currently maps to.
        // A failed backend unregister must still leave the maps consistent
        // with the backend (the hotkey may be gone), so the bookkeeping is
        // done first and the error reported after.
        let Some((id, raw)) = maps.remove(binding_id) else {
            return Ok(());
        };
        let result = manager
            .unregister(id)
            .map_err(|e| format!("Failed to unregister hotkey: {}", e));
        info!("voxix-keys: unregistered '{raw}' for '{binding_id}'");
        result
    }

    /// Register a shortcut binding
    pub fn register(&self, binding: &ShortcutBinding) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.command_sender
            .lock()
            .map_err(|_| "Failed to lock command_sender")?
            .send(ManagerCommand::Register {
                binding_id: binding.id.clone(),
                hotkey_string: binding.current_binding.clone(),
                response: tx,
            })
            .map_err(|_| "Failed to send register command")?;

        rx.recv()
            .map_err(|_| "Failed to receive register response")?
    }

    /// Unregister a shortcut binding
    pub fn unregister(&self, binding: &ShortcutBinding) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.command_sender
            .lock()
            .map_err(|_| "Failed to lock command_sender")?
            .send(ManagerCommand::Unregister {
                binding_id: binding.id.clone(),
                response: tx,
            })
            .map_err(|_| "Failed to send unregister command")?;

        rx.recv()
            .map_err(|_| "Failed to receive unregister response")?
    }

    /// Whether the manager currently holds a listener for `binding_id`.
    ///
    /// This is the honest liveness answer for the evdev backend: the
    /// manager thread's `HotkeyMaps` entry IS the registration (the entry
    /// exists only while the `HotkeyManager` holds the matching listener,
    /// and the thread owning the maps is the thread dispatching events).
    /// A dropped backend registration would have removed the entry, and a
    /// dead manager thread cannot serve events at all.
    pub fn binding_is_active(&self, binding_id: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        if self
            .command_sender
            .lock()
            .map_err(|_| false)
            .ok()
            .and_then(|sender| {
                sender
                    .send(ManagerCommand::Contains {
                        binding_id: binding_id.to_string(),
                        response: tx,
                    })
                    .ok()
            })
            .is_none()
        {
            // A dead or locked manager thread cannot dispatch events: the
            // binding is not live, whatever the maps once said.
            return false;
        }
        rx.recv().unwrap_or(false)
    }

    /// Start recording mode for a specific binding
    pub fn start_recording(&self, app: &AppHandle, binding_id: String) -> Result<(), String> {
        if self.is_recording.load(Ordering::SeqCst) {
            return Err("Already recording".into());
        }

        // Create a new keyboard listener for recording
        let listener = match KeyboardListener::new() {
            Ok(listener) => {
                log::info!(
                    target: "voxix_app_lib::shortcut::voxix_keys",
                    "capture listener created for binding '{binding_id}'"
                );
                listener
            }
            Err(e) => {
                log::warn!(
                    target: "voxix_app_lib::shortcut::voxix_keys",
                    "capture listener failed for binding '{binding_id}': {e}"
                );
                return Err(format!("Failed to create keyboard listener: {e}"));
            }
        };

        {
            let mut recording = self
                .recording_listener
                .lock()
                .map_err(|_| "Failed to lock recording_listener")?;
            *recording = Some(listener);
        }
        {
            let mut binding = self
                .recording_binding_id
                .lock()
                .map_err(|_| "Failed to lock recording_binding_id")?;
            *binding = Some(binding_id);
        }

        self.is_recording.store(true, Ordering::SeqCst);
        self.recording_running.store(true, Ordering::SeqCst);

        // Start a thread to emit key events to the frontend
        let app_clone = app.clone();
        let recording_running = Arc::clone(&self.recording_running);
        thread::spawn(move || {
            Self::recording_loop(app_clone, recording_running);
        });

        debug!("Started voxix-keys recording mode");
        Ok(())
    }

    /// Recording loop - emits key events to frontend during recording
    fn recording_loop(app: AppHandle, running: Arc<AtomicBool>) {
        while running.load(Ordering::SeqCst) {
            let event = {
                let state = match app.try_state::<VoxixKeysState>() {
                    Some(s) => s,
                    None => break,
                };
                let listener = state.recording_listener.lock().ok();
                listener.as_ref().and_then(|l| l.as_ref()?.try_recv())
            };

            if let Some(key_event) = event {
                // Convert to frontend-friendly format
                let frontend_event = FrontendKeyEvent {
                    modifiers: modifiers_to_strings(key_event.modifiers),
                    key: key_event.key.map(|k| k.to_string().to_lowercase()),
                    is_key_down: key_event.is_key_down,
                    hotkey_string: key_event
                        .as_hotkey()
                        .map(|h| h.to_registered_string())
                        .unwrap_or_default(),
                };

                // Emit to frontend
                if let Err(e) = app.emit("voxix-keys-event", &frontend_event) {
                    error!("Failed to emit key event: {}", e);
                }
            } else {
                thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        debug!("Recording loop ended");
    }

    /// Stop recording mode
    pub fn stop_recording(&self) -> Result<(), String> {
        self.is_recording.store(false, Ordering::SeqCst);
        self.recording_running.store(false, Ordering::SeqCst);

        {
            let mut recording = self
                .recording_listener
                .lock()
                .map_err(|_| "Failed to lock recording_listener")?;
            *recording = None;
        }
        {
            let mut binding = self
                .recording_binding_id
                .lock()
                .map_err(|_| "Failed to lock recording_binding_id")?;
            *binding = None;
        }

        debug!("Stopped voxix-keys recording mode");
        Ok(())
    }
}

impl Drop for VoxixKeysState {
    fn drop(&mut self) {
        // Signal recording to stop
        self.recording_running.store(false, Ordering::SeqCst);
        self.is_recording.store(false, Ordering::SeqCst);

        // Send shutdown command
        if let Ok(sender) = self.command_sender.lock() {
            let _ = sender.send(ManagerCommand::Shutdown);
        }

        // Wait for the manager thread to finish
        if let Ok(mut handle) = self.thread_handle.lock() {
            if let Some(h) = handle.take() {
                let _ = h.join();
            }
        }
    }
}

/// Convert voxix-keys Modifiers to a list of strings
fn modifiers_to_strings(modifiers: voxix_keys::Modifiers) -> Vec<String> {
    let mut result = Vec::new();

    // Side-agnostic match: compounds like `OPT` are `OPT_LEFT | OPT_RIGHT`,
    // but a single modifier press only sets one side bit, so `contains`
    // would never fire for e.g. a lone left Option.
    if modifiers.intersects(voxix_keys::Modifiers::CTRL) {
        result.push("ctrl".to_string());
    }
    if modifiers.intersects(voxix_keys::Modifiers::OPT) {
        #[cfg(target_os = "macos")]
        result.push("option".to_string());
        #[cfg(not(target_os = "macos"))]
        result.push("alt".to_string());
    }
    if modifiers.intersects(voxix_keys::Modifiers::SHIFT) {
        result.push("shift".to_string());
    }
    if modifiers.intersects(voxix_keys::Modifiers::CMD) {
        #[cfg(target_os = "macos")]
        result.push("command".to_string());
        #[cfg(not(target_os = "macos"))]
        result.push("super".to_string());
    }
    if modifiers.intersects(voxix_keys::Modifiers::FN) {
        result.push("fn".to_string());
    }

    result
}

/// Validate a shortcut string for the VoxixKeys implementation.
/// VoxixKeys is more permissive: allows modifier-only combos and the fn key.
pub fn validate_shortcut(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("Shortcut cannot be empty".into());
    }
    // VoxixKeys accepts modifier-only, key-only, and modifier+key combos
    // Just verify the string is parseable
    let result = raw
        .parse::<Hotkey>()
        .map(|_| ())
        .map_err(|e| format!("Invalid shortcut for VoxixKeys: {}", e));

    // Sequoia 15.0–15.1 option/shift-only chord guard: warn-only (log),
    // registration proceeds — the ban was reverted in 15.2.
    #[cfg(target_os = "macos")]
    if result.is_ok() {
        if let Some(warning) = super::sequoia_chord::sequoia_chord_warning_if_needed(raw) {
            warn!("{}", warning);
        }
    }

    result
}

/// Why the voxix-keys bulk init failed. The dispatcher in `super` treats a
/// [`Self::Backend`] failure as "this backend is unusable, fall back to
/// Tauri", while a [`Self::Binding`] failure means the backend is fine and
/// one hotkey could not be registered — falling back would silently flip
/// the user's configured backend for a per-binding problem.
#[derive(Debug)]
pub(crate) enum ShortcutInitError {
    /// The hotkey manager itself could not be created.
    Backend(String),
    /// A user-facing binding failed to register. Each failure has already
    /// been reported on the safety banner.
    Binding(String),
}

impl std::fmt::Display for ShortcutInitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(m) | Self::Binding(m) => write!(f, "{m}"),
        }
    }
}

/// The state a bulk-init registration reports for one binding, logged with
/// the shared structured line (outcome first, cause when failed).
fn log_init_outcome(
    id: &str,
    binding: &ShortcutBinding,
    result: &Result<(), super::CheckedRegistrationError>,
) {
    let state = match result {
        Ok(()) => super::RegistrationState::Registered,
        Err(e) => super::RegistrationState::Failed(e.message()),
    };
    super::log_registration_outcome(
        "init",
        id,
        &binding.current_binding,
        &state,
        super::LivenessConfidence::Confirmed,
    );
}

/// Initialize voxix-keys shortcuts
pub fn init_shortcuts(app: &AppHandle) -> Result<(), ShortcutInitError> {
    let state = VoxixKeysState::new(app.clone()).map_err(ShortcutInitError::Backend)?;

    // Manage the state BEFORE the registration loop: the checked path routes
    // registrations through `app.try_state::<VoxixKeysState>()` (the sink
    // manager's registrar dispatches via the public unchecked primitives), so
    // the state must already be resolvable when the first binding registers.
    app.manage(state);
    info!("voxix-keys shortcuts initialized");

    let default_bindings = settings::get_default_settings().bindings;
    let user_settings = settings::load_or_create_app_settings(app);
    let post_process_enabled = user_settings.post_process_enabled;

    // Register all bindings except cancel (which is dynamic)
    let mut outcomes: Vec<super::InitBindingOutcome> = Vec::new();
    for (id, default_binding) in default_bindings {
        if id == "cancel" {
            continue;
        }
        // Skip post-processing shortcut when the feature is disabled
        if id == "transcribe_with_post_process" && !post_process_enabled {
            continue;
        }

        let binding = user_settings
            .bindings
            .get(&id)
            .cloned()
            .unwrap_or(default_binding);

        // Checked path: on sink-managed platforms the Hyprland sink is
        // verified per binding. A failure is reported on the safety banner
        // (so the existing banner shows the dead hotkey) and aggregated so
        // a failed transcribe binding fails init instead of leaving a
        // silent dead hotkey with a "success" result.
        let result = super::register_shortcut_checked_typed(app, &binding);
        log_init_outcome(&id, &binding, &result);
        if let Err(e) = &result {
            error!(
                "Failed to register voxix-keys shortcut {} during init: {}",
                id,
                e.message()
            );
            super::emit_registration_failed(app, &binding, e);
        }
        outcomes.push(super::InitBindingOutcome {
            id: id.clone(),
            user_facing: super::is_user_facing_transcribe_binding(&id, post_process_enabled),
            error: result.as_ref().err().map(|e| e.message()),
        });
    }

    super::init_outcome(&outcomes).map_err(ShortcutInitError::Binding)
}

/// Register the cancel shortcut (called when recording starts)
///
/// No-op on Linux: dynamic cancel-shortcut registration is disabled there
/// due to instability, and the `cancel` binding is deliberately NOT shown
/// in the UI on any platform (Settings renders only the `transcribe`
/// recorder), so no user-facing control depends on it. Cancellation on
/// Linux goes through the tray "Cancel" action and
/// `utils::cancel_current_operation`.
pub fn register_cancel_shortcut(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        return;
    }

    #[cfg(not(target_os = "linux"))]
    {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(cancel_binding) = get_settings(&app_clone).bindings.get("cancel").cloned() {
                if let Some(state) = app_clone.try_state::<VoxixKeysState>() {
                    if let Err(e) = state.register(&cancel_binding) {
                        error!("Failed to register cancel shortcut: {}", e);
                    }
                }
            }
        });
    }
}

/// Unregister the cancel shortcut (called when recording stops)
pub fn unregister_cancel_shortcut(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        return;
    }

    #[cfg(not(target_os = "linux"))]
    {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(cancel_binding) = get_settings(&app_clone).bindings.get("cancel").cloned() {
                if let Some(state) = app_clone.try_state::<VoxixKeysState>() {
                    let _ = state.unregister(&cancel_binding);
                }
            }
        });
    }
}

/// Register a shortcut
pub fn register_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let state = app
        .try_state::<VoxixKeysState>()
        .ok_or("VoxixKeysState not initialized")?;
    state.register(&binding)
}

/// Unregister a shortcut
pub fn unregister_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let state = app
        .try_state::<VoxixKeysState>()
        .ok_or("VoxixKeysState not initialized")?;
    state.unregister(&binding)
}

/// Whether the voxix-keys manager currently holds a live listener for
/// `binding_id`. No state (backend never started, or the thread died) is
/// by definition not live.
pub fn binding_is_active(app: &AppHandle, binding_id: &str) -> bool {
    match app.try_state::<VoxixKeysState>() {
        Some(state) => state.binding_is_active(binding_id),
        None => false,
    }
}

/// Start key recording mode
#[tauri::command]
#[specta::specta]
pub fn start_voxix_keys_recording(app: AppHandle, binding_id: String) -> Result<(), String> {
    log::info!(
        target: "voxix_app_lib::shortcut::voxix_keys",
        "start_voxix_keys_recording requested for binding '{binding_id}'"
    );
    // While Secure Input is active the tap receives no KeyDown/KeyUp, so the
    // recorder would silently capture just the modifier and overwrite the
    // binding with it (issue #1578). Refuse instead; the frontend maps this
    // marker to a localized explanation, and the noted impact makes the
    // warning banner appear with the full story.
    if crate::secure_input::is_enabled_now() {
        crate::secure_input::note_recorder_blocked(&app);
        return Err("secure-input-active".into());
    }

    // Key *capture* is independent of which backend fires registered shortcuts
    // (tauri vs voxix_keys), so lazily ensure the capture state exists for
    // either implementation.
    let state = match app.try_state::<VoxixKeysState>() {
        Some(s) => s,
        None => {
            let s = VoxixKeysState::new(app.clone())?;
            app.manage(s);
            app.try_state::<VoxixKeysState>()
                .ok_or("failed to manage voxix-keys capture state")?
        }
    };

    // Suspend every registered shortcut so a combo that overlaps an existing
    // binding can't fire it (or have its keys swallowed) mid-capture.
    super::suspend_all_shortcuts(&app);

    let result = state.start_recording(&app, binding_id);
    if result.is_err() {
        super::resume_all_shortcuts(&app);
    }
    match &result {
        Ok(()) => log::info!(
            target: "voxix_app_lib::shortcut::voxix_keys",
            "voxix-keys recording active"
        ),
        Err(e) => log::warn!(
            target: "voxix_app_lib::shortcut::voxix_keys",
            "voxix-keys recording refused: {e}"
        ),
    }
    result
}

/// Stop key recording mode
#[tauri::command]
#[specta::specta]
pub fn stop_voxix_keys_recording(app: AppHandle) -> Result<(), String> {
    // Nothing to stop if the capture state was never created.
    let Some(state) = app.try_state::<VoxixKeysState>() else {
        return Ok(());
    };

    // Restore shortcuts from settings regardless of how recording ended.
    // The frontend stops recording BEFORE it commits the change
    // (`HotKeyView::commit` awaits `stopCapture`, then `updateBinding`), so
    // settings still hold the OLD raw here: this re-registers the old
    // listener, and `change_binding` -> `change_binding_transaction` then
    // replaces it (unregister old by id, register new) in one step. That
    // old-listener re-register is one wasted register/unregister pair per
    // change; skipping it is not required for correctness.
    let result = state.stop_recording();
    super::resume_all_shortcuts(&app);
    result
}

#[cfg(test)]
mod tests {
    use super::HotkeyMaps;
    use voxix_keys::HotkeyId;

    /// Mint a `HotkeyId` without opening an evdev device: the type is
    /// `#[serde(transparent)]` over its `u32`, and the real manager hands
    /// out `HotkeyId(next_id++)`, so `id(0)`, `id(1)`, ... are exactly the
    /// ids `HotkeyManager::register` would return in registration order.
    fn id(n: u32) -> HotkeyId {
        serde_json::from_str(&n.to_string()).expect("HotkeyId deserializes from its u32")
    }

    /// The exact sequence `do_register` performs against the backend for a
    /// binding change on one id, with the two orders under test.
    ///
    /// Returns the accelerator the backend would hold a listener for at the
    /// end (`None` = nothing registered, i.e. the hotkey is dead).
    fn end_state_after_change(
        unregister_old_first: bool,
        old_raw: &str,
        new_raw: &str,
    ) -> Option<String> {
        let mut maps = HotkeyMaps::default();
        let mut backend: Vec<HotkeyId> = Vec::new();
        let mut next = 0u32;

        // do_register(id, old_raw): startup registration.
        let register =
            |maps: &mut HotkeyMaps, backend: &mut Vec<HotkeyId>, next: &mut u32, raw: &str| {
                if let Some(stale) = maps.take_stale("transcribe") {
                    backend.retain(|h| *h != stale);
                }
                let hotkey_id = id(*next);
                *next += 1;
                backend.push(hotkey_id);
                maps.insert("transcribe", raw, hotkey_id);
            };
        register(&mut maps, &mut backend, &mut next, old_raw);

        // do_unregister(id): id-keyed — removes whatever the id maps to now.
        let unregister = |maps: &mut HotkeyMaps, backend: &mut Vec<HotkeyId>| {
            if let Some((hotkey_id, _)) = maps.remove("transcribe") {
                backend.retain(|h| *h != hotkey_id);
            }
        };

        if unregister_old_first {
            // The fixed transaction order (steps 3, 4).
            unregister(&mut maps, &mut backend);
            register(&mut maps, &mut backend, &mut next, new_raw);
        } else {
            // The BUG1 order: register new, THEN unregister "old" by id.
            register(&mut maps, &mut backend, &mut next, new_raw);
            unregister(&mut maps, &mut backend);
        }

        if backend.is_empty() {
            None
        } else {
            Some(
                maps.raw_of("transcribe")
                    .unwrap_or("<unmapped>")
                    .to_string(),
            )
        }
    }

    #[test]
    fn hotkey_maps_register_then_unregister_id_removes_new() {
        // THE documented invariant (BUG1): unregister(id) after
        // register(id, new) removes NEW — the backend is id-keyed, so the
        // string the unregister was "for" is never consulted.
        let mut maps = HotkeyMaps::default();
        maps.insert("transcribe", "alt", id(0));
        maps.insert("transcribe", "super+/", id(1));
        let removed = maps.remove("transcribe").expect("an entry exists");
        assert_eq!(
            removed,
            (id(1), "super+/".to_string()),
            "unregister(id) removes the NEW listener"
        );
        assert!(maps.is_empty(), "nothing is left registered for the id");
        assert!(
            maps.remove("transcribe").is_none(),
            "a second unregister is a no-op"
        );
    }

    #[test]
    fn hotkey_maps_register_same_id_twice_keeps_only_the_latest() {
        let mut maps = HotkeyMaps::default();
        maps.insert("transcribe", "super+/", id(0));
        maps.insert("transcribe", "super+.", id(1));
        assert_eq!(maps.len(), 1, "at most one hotkey per binding id");
        assert_eq!(maps.raw_of("transcribe"), Some("super+."));
        assert_eq!(
            maps.lookup(&id(0)),
            None,
            "the superseded id no longer dispatches"
        );
        assert_eq!(maps.lookup(&id(1)), Some(("transcribe", "super+.")));
    }

    #[test]
    fn hotkey_maps_unregister_after_single_register_empties() {
        let mut maps = HotkeyMaps::default();
        maps.insert("transcribe", "super+/", id(0));
        assert_eq!(
            maps.remove("transcribe"),
            Some((id(0), "super+/".to_string()))
        );
        assert!(maps.is_empty());
        assert!(maps.lookup(&id(0)).is_none());
    }

    #[test]
    fn hotkey_maps_take_stale_hands_back_the_current_entry_and_forgets_it() {
        let mut maps = HotkeyMaps::default();
        assert!(
            maps.take_stale("transcribe").is_none(),
            "nothing registered yet"
        );
        maps.insert("transcribe", "alt", id(0));
        assert_eq!(maps.take_stale("transcribe"), Some(id(0)));
        assert!(
            maps.is_empty(),
            "the stale entry is forgotten so the caller can unregister it"
        );
        assert!(
            maps.lookup(&id(0)).is_none(),
            "a taken id must not dispatch"
        );
    }

    #[test]
    fn hotkey_maps_lookup_is_per_hotkey_id_across_bindings() {
        let mut maps = HotkeyMaps::default();
        maps.insert("transcribe", "super+/", id(0));
        maps.insert("transcribe_with_post_process", "ctrl+shift+space", id(1));
        assert_eq!(maps.len(), 2);
        assert_eq!(
            maps.lookup(&id(1)),
            Some(("transcribe_with_post_process", "ctrl+shift+space"))
        );
        // Removing one binding leaves the other's dispatch intact.
        assert!(maps.remove("transcribe").is_some());
        assert_eq!(
            maps.lookup(&id(1)),
            Some(("transcribe_with_post_process", "ctrl+shift+space"))
        );
        assert_eq!(maps.len(), 1);
    }

    #[test]
    fn hotkey_maps_unregister_is_id_keyed_never_accelerator_keyed() {
        // An unregister "for" a binding object still carrying the OLD raw
        // string (exactly what the transaction hands the backend in step 3)
        // removes the id's CURRENT accelerator, whatever it is.
        let mut maps = HotkeyMaps::default();
        maps.insert("transcribe", "super+/", id(0));
        let removed = maps.remove("transcribe").expect("entry");
        assert_eq!(
            removed.1, "super+/",
            "the accelerator reported is the one the backend held"
        );
    }

    #[test]
    fn bug1_old_first_order_leaves_exactly_the_new_listener() {
        for (old_raw, new_raw) in [
            ("alt", "super+/"),
            ("super+/", "alt"),
            ("super+/", "super+."),
            ("ctrl+shift+space", "super+,"),
        ] {
            assert_eq!(
                end_state_after_change(true, old_raw, new_raw),
                Some(new_raw.to_string()),
                "unregister-old-first must leave exactly the NEW listener for {old_raw} -> {new_raw}"
            );
        }
    }

    #[test]
    fn bug1_register_new_then_unregister_old_by_id_kills_the_new_listener() {
        // The order the transaction had before the fix. Every same-id
        // change ends with NOTHING registered: the user's "first set does
        // nothing" report, reproduced on the pure maps.
        for (old_raw, new_raw) in [
            ("alt", "super+/"),
            ("super+/", "alt"),
            ("super+/", "super+."),
            ("ctrl+shift+space", "super+,"),
        ] {
            assert_eq!(
                end_state_after_change(false, old_raw, new_raw),
                None,
                "register-new-then-unregister-old must leave no listener for {old_raw} -> {new_raw}"
            );
        }
    }
}
