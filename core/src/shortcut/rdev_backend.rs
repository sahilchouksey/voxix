//! rdev-based shortcut backend for modifier-only hotkeys on Linux.
//!
//! The `global_hotkey` / `muda` crate can't handle modifier-only shortcuts
//! (e.g. just "Alt") because X11's `XGrabKey` requires a keycode. This module
//! uses `rdev::listen` to detect modifier key press/release events system-wide
//! and dispatches them through the same `handle_shortcut_event` path.

use log::{debug, error, info};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use tauri::AppHandle;

use crate::settings::ShortcutBinding;

use super::handler::handle_shortcut_event;

/// Modifier names that rdev reports (from Debug format of Key enum).
/// The rdev fork only defines `MetaLeft`/`MetaRight` variants — the older
/// `Meta`/`Super*` names were never reported, so Super events fell through
/// unhandled.
const MODIFIER_NAMES: &[(&str, &str)] = &[
    ("Alt", "alt"),
    ("AltGr", "alt"),
    ("ControlLeft", "ctrl"),
    ("ControlRight", "ctrl"),
    ("ShiftLeft", "shift"),
    ("ShiftRight", "shift"),
    ("MetaLeft", "super"),
    ("MetaRight", "super"),
];

/// Map an rdev key name to our modifier token
fn rdev_key_to_modifier(name: &str) -> Option<&'static str> {
    MODIFIER_NAMES
        .iter()
        .find(|(rdev_name, _)| *rdev_name == name)
        .map(|(_, mod_name)| *mod_name)
}

/// State for the rdev-based modifier listener
pub struct RdevBackend {
    running: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
    /// The modifier bindings registered: binding_id -> modifier_name
    bindings: Arc<Mutex<HashSet<(String, String)>>>,
}

impl RdevBackend {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
            bindings: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Start the rdev listener thread
    pub fn start(&self, app: AppHandle) -> Result<(), String> {
        if self.running.load(Ordering::Relaxed) {
            return Ok(()); // Already running
        }

        let running = self.running.clone();
        let bindings = self.bindings.clone();

        let handle = thread::spawn(move || {
            running.store(true, Ordering::Relaxed);

            info!("rdev modifier listener thread started");

            // Track which modifiers are currently held
            let mut held_modifiers: HashSet<String> = HashSet::new();
            // Track which bindings have already fired (to avoid re-firing on key repeat)
            let mut fired_bindings: HashSet<String> = HashSet::new();

            let callback = move |event: rdev::Event| {
                let modifier = match &event.event_type {
                    rdev::EventType::KeyPress(key) => {
                        let name = format!("{:?}", key);
                        debug!("rdev: KeyPress {:?}", name);
                        rdev_key_to_modifier(&name)
                    }
                    rdev::EventType::KeyRelease(key) => {
                        let name = format!("{:?}", key);
                        debug!("rdev: KeyRelease {:?}", name);
                        rdev_key_to_modifier(&name)
                    }
                    _ => None,
                };

                let modifier = match modifier {
                    Some(m) => m,
                    None => return,
                };

                let is_release = matches!(event.event_type, rdev::EventType::KeyRelease(_));

                if is_release {
                    held_modifiers.remove(modifier);

                    // Check each registered binding
                    let current_bindings = bindings.lock().unwrap().clone();
                    for (binding_id, mod_name) in &current_bindings {
                        if *mod_name == modifier && fired_bindings.contains(binding_id) {
                            debug!(
                                "rdev: modifier released, dispatching {} release",
                                binding_id
                            );
                            fired_bindings.remove(binding_id);
                            handle_shortcut_event(
                                &app,
                                binding_id,
                                mod_name,
                                false,
                                std::time::Instant::now(),
                            );
                        }
                    }
                } else {
                    held_modifiers.insert(modifier.to_string());

                    // Check each registered binding
                    let current_bindings = bindings.lock().unwrap().clone();
                    for (binding_id, mod_name) in &current_bindings {
                        if *mod_name == modifier && !fired_bindings.contains(binding_id) {
                            debug!("rdev: modifier pressed, dispatching {} press", binding_id);
                            fired_bindings.insert(binding_id.clone());
                            handle_shortcut_event(
                                &app,
                                binding_id,
                                mod_name,
                                true,
                                std::time::Instant::now(),
                            );
                        }
                    }
                }
            };

            if let Err(e) = rdev::listen(callback) {
                error!("rdev listen failed: {:?}", e);
            }

            running.store(false, Ordering::Relaxed);
            info!("rdev modifier listener thread stopped");
        });

        *self.handle.lock().unwrap() = Some(handle);
        Ok(())
    }

    /// Register a modifier-only binding
    pub fn register(&self, binding: &ShortcutBinding) -> Result<(), String> {
        let modifier = binding_to_modifier(&binding.current_binding)?;
        self.bindings
            .lock()
            .unwrap()
            .insert((binding.id.clone(), modifier.to_string()));
        info!(
            "rdev: registered binding '{}' as modifier '{}'",
            binding.id, modifier
        );
        Ok(())
    }

    /// Unregister a binding
    pub fn unregister(&self, binding: &ShortcutBinding) -> Result<(), String> {
        // Remove by binding id: computing the modifier from the current string
        // would abort on a combo binding and leak a stale modifier entry.
        self.bindings
            .lock()
            .unwrap()
            .retain(|(id, _)| id != &binding.id);
        debug!("rdev: unregistered binding '{}'", binding.id);
        Ok(())
    }

    /// Whether the fallback currently holds `binding_id`, and thus whether
    /// modifier events for it are being dispatched.
    ///
    /// rdev's passive listener has no queryable OS handle to confirm, so
    /// the honest liveness answer here is "listener thread alive + binding
    /// present in the map" — the callers report it as exactly that, never
    /// as an OS-level confirmation.
    pub fn binding_is_active(&self, binding_id: &str) -> bool {
        let thread_alive = self.running.load(Ordering::Relaxed);
        let in_map = self
            .bindings
            .lock()
            .unwrap()
            .iter()
            .any(|(id, _)| id == binding_id);
        thread_alive && in_map
    }

    /// Stop the listener thread
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.handle.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

/// Extract the modifier name from a single-modifier binding.
///
/// Multi-modifier chords are NOT supported here: the rdev fallback only
/// tracks one modifier per binding. Chords are served by the voxix-keys
/// backend; reaching this function with a chord means voxix-keys was
/// unavailable, and the error must surface to the user (fail closed) —
/// never a silently dead binding.
pub(crate) fn binding_to_modifier(raw: &str) -> Result<String, String> {
    let part = raw.trim().to_lowercase();
    let tokens: Vec<&str> = part
        .split('+')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    match tokens.as_slice() {
        ["alt"] | ["option"] => Ok("alt".to_string()),
        ["ctrl"] | ["control"] => Ok("ctrl".to_string()),
        ["shift"] => Ok("shift".to_string()),
        ["super"] | ["meta"] | ["cmd"] | ["command"] | ["win"] | ["windows"] => {
            Ok("super".to_string())
        }
        [] => Err(format!("'{}' is not a recognized modifier", raw)),
        [_single] => Err(format!(
            "'{}' is not a recognized modifier (valid: alt, ctrl, shift, super)",
            raw
        )),
        _ => Err(format!(
            "'{}' needs the voxix-keys keyboard backend; the rdev fallback supports single modifiers only",
            raw
        )),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn single_alt() {
        assert_eq!(binding_to_modifier("alt"), Ok("alt".to_string()));
        assert_eq!(binding_to_modifier(" Alt "), Ok("alt".to_string()));
    }

    #[test]
    fn alias_option() {
        assert_eq!(binding_to_modifier("option"), Ok("alt".to_string()));
    }

    #[test]
    fn alias_super_family() {
        assert_eq!(binding_to_modifier("meta"), Ok("super".to_string()));
        assert_eq!(binding_to_modifier("cmd"), Ok("super".to_string()));
        assert_eq!(binding_to_modifier("win"), Ok("super".to_string()));
    }

    #[test]
    fn chord_ctrl_super_err() {
        let err = binding_to_modifier("ctrl+super").unwrap_err();
        assert!(
            err.contains("voxix-keys"),
            "chord error must name the voxix-keys backend, got: {err}"
        );
    }

    #[test]
    fn unknown_token_err() {
        let err = binding_to_modifier("foo").unwrap_err();
        assert!(
            err.contains("not a recognized modifier"),
            "unknown single-token error must keep the original shape, got: {err}"
        );
        // Two tokens where neither parses as a chord of known modifiers is
        // still routed to the voxix-keys message (defense in depth: this
        // string is normally rejected upstream by validate_shortcut).
        let err = binding_to_modifier("super+foo").unwrap_err();
        assert!(
            err.contains("voxix-keys"),
            "multi-token error must name the voxix-keys backend, got: {err}"
        );
    }
}
