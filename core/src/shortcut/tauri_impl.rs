//! Tauri global-shortcut implementation
//!
//! This module provides shortcut functionality using Tauri's built-in
//! global-shortcut plugin.

use log::{debug, error, warn};
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

#[cfg(not(target_os = "linux"))]
use crate::settings::get_settings;
use crate::settings::{self, ShortcutBinding};

use super::handler::handle_shortcut_event;

/// Whether the Tauri global-shortcut plugin currently holds a live
/// registration for any shortcut mapped to `binding_id`. The plugin's
/// shortcut map is the OS-level truth: a missing entry means the hotkey
/// cannot fire, whatever the bookkeeping claims.
///
/// Ids are not tracked per registered shortcut by the plugin, so this
/// walks the plugin's registered set and matches against the persisted
/// binding's raw string (what `register_shortcut` registered for the id).
pub fn binding_is_active(app: &AppHandle, binding_id: &str) -> bool {
    let Some(binding) = settings::get_bindings(app).remove(binding_id) else {
        return false;
    };
    let Ok(shortcut) = binding.current_binding.parse::<Shortcut>() else {
        return false;
    };
    app.global_shortcut().is_registered(shortcut)
}

/// Initialize shortcuts using Tauri's global-shortcut plugin.
/// Registers every binding, reports each failure on the safety banner, and
/// fails when a user-facing transcribe binding could not be registered so
/// the caller can surface it instead of silently ending up with dead
/// hotkeys.
pub fn init_shortcuts(app: &AppHandle) -> Result<(), String> {
    let default_bindings = settings::get_default_settings().bindings;
    let user_settings = settings::load_or_create_app_settings(app);
    let post_process_enabled = user_settings.post_process_enabled;

    // Register all default shortcuts, applying user customizations
    let mut outcomes: Vec<super::InitBindingOutcome> = Vec::new();
    for (id, default_binding) in default_bindings {
        if id == "cancel" {
            continue; // Skip cancel shortcut, it will be registered dynamically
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

        // On Linux, modifier-only bindings are owned by the rdev backend.
        // Tauri's global-shortcut plugin rejects them, so don't fail init.
        #[cfg(target_os = "linux")]
        if super::is_modifier_only(&binding.current_binding) {
            continue;
        }

        // Checked path: on sink-managed platforms the Hyprland sink is
        // verified per binding and a failure fails init closed (the caller
        // keeps the hotkey disabled instead of leaking the key). Each
        // failure is also reported on the safety banner.
        let result = super::register_shortcut_checked_typed(app, &binding);
        super::log_registration_outcome(
            "init",
            &id,
            &binding.current_binding,
            &match &result {
                Ok(()) => super::RegistrationState::Registered,
                Err(e) => super::RegistrationState::Failed(e.message()),
            },
            super::LivenessConfidence::Confirmed,
        );
        if let Err(e) = &result {
            error!(
                "Failed to register shortcut {} during init: {}",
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

    super::init_outcome(&outcomes)
}

/// Validate a shortcut string for the Tauri global-shortcut implementation.
/// Tauri requires at least one non-modifier key and doesn't support the fn key.
pub fn validate_shortcut(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("Shortcut cannot be empty".into());
    }

    let modifiers = [
        "ctrl", "control", "shift", "alt", "option", "meta", "command", "cmd", "super", "win",
        "windows",
    ];

    // Check for fn key which Tauri doesn't support
    let parts: Vec<String> = raw.split('+').map(|p| p.trim().to_lowercase()).collect();
    for part in &parts {
        if part == "fn" || part == "function" {
            return Err("The 'fn' key is not supported by Tauri global shortcuts".into());
        }
    }

    // Check for at least one non-modifier key
    let has_non_modifier = parts.iter().any(|part| !modifiers.contains(&part.as_str()));

    if has_non_modifier {
        Ok(())
    } else {
        Err("Tauri shortcuts must include a main key (letter, number, F-key, etc.) in addition to modifiers".into())
    }
}

/// Register a shortcut using Tauri's global-shortcut plugin
pub fn register_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    // Validate for Tauri requirements
    if let Err(e) = validate_shortcut(&binding.current_binding) {
        warn!(
            "register_tauri_shortcut validation error for binding '{}': {}",
            binding.current_binding, e
        );
        return Err(e);
    }

    // Parse shortcut and return error if it fails
    let shortcut = match binding.current_binding.parse::<Shortcut>() {
        Ok(s) => s,
        Err(e) => {
            let error_msg = format!(
                "Failed to parse shortcut '{}': {}",
                binding.current_binding, e
            );
            error!("register_tauri_shortcut parse error: {}", error_msg);
            return Err(error_msg);
        }
    };

    // Prevent duplicate registrations that would silently shadow one another
    if app.global_shortcut().is_registered(shortcut) {
        let error_msg = format!("Shortcut '{}' is already in use", binding.current_binding);
        warn!("register_tauri_shortcut duplicate error: {}", error_msg);
        return Err(error_msg);
    }

    // Clone binding.id for use in the closure
    let binding_id_for_closure = binding.id.clone();

    app.global_shortcut()
        .on_shortcut(shortcut, move |app_handle, scut, event| {
            if scut == &shortcut {
                let shortcut_string = scut.into_string();
                let is_pressed = event.state == ShortcutState::Pressed;
                // Mirrors the voxix-keys event log line; the distinct prefix
                // makes it possible to tell which backend fired a shortcut
                // (e.g. when diagnosing the Secure Input fallback)
                debug!(
                    "tauri global-shortcut event: binding={}, shortcut={}, state={:?}",
                    binding_id_for_closure, shortcut_string, event.state
                );
                handle_shortcut_event(
                    app_handle,
                    &binding_id_for_closure,
                    &shortcut_string,
                    is_pressed,
                    std::time::Instant::now(),
                );
            }
        })
        .map_err(|e| {
            let error_msg = format!(
                "Couldn't register shortcut '{}': {}",
                binding.current_binding, e
            );
            error!("register_tauri_shortcut registration error: {}", error_msg);
            error_msg
        })?;

    Ok(())
}

/// Unregister a shortcut from Tauri's global-shortcut plugin
pub fn unregister_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let shortcut = match binding.current_binding.parse::<Shortcut>() {
        Ok(s) => s,
        Err(e) => {
            let error_msg = format!(
                "Failed to parse shortcut '{}' for unregistration: {}",
                binding.current_binding, e
            );
            error!("unregister_tauri_shortcut parse error: {}", error_msg);
            return Err(error_msg);
        }
    };

    app.global_shortcut().unregister(shortcut).map_err(|e| {
        let error_msg = format!(
            "Failed to unregister shortcut '{}': {}",
            binding.current_binding, e
        );
        error!("unregister_tauri_shortcut error: {}", error_msg);
        error_msg
    })?;

    Ok(())
}

/// Register the cancel shortcut (called when recording starts)
pub fn register_cancel_shortcut(app: &AppHandle) {
    // Cancel shortcut is disabled on Linux due to instability with dynamic shortcut registration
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
                // Idempotent registration: back-to-back recordings can call this
                // while a previous registration is still live (the stop-time
                // unregister may not have run yet). Treat "already registered"
                // as success instead of logging a duplicate-shortcut error.
                if cancel_binding
                    .current_binding
                    .parse::<Shortcut>()
                    .map(|shortcut| app_clone.global_shortcut().is_registered(shortcut))
                    .unwrap_or(false)
                {
                    debug!(
                        "Cancel shortcut '{}' is already registered; skipping",
                        cancel_binding.current_binding
                    );
                    return;
                }
                if let Err(e) = register_shortcut(&app_clone, cancel_binding) {
                    error!("Failed to register cancel shortcut: {}", e);
                }
            }
        });
    }
}

/// Unregister the cancel shortcut (called when recording stops)
pub fn unregister_cancel_shortcut(app: &AppHandle) {
    // Cancel shortcut is disabled on Linux due to instability with dynamic shortcut registration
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
                // We ignore errors here as it might already be unregistered
                let _ = unregister_shortcut(&app_clone, cancel_binding);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frontend recorder writes lowercase tokens; they must parse with the
    /// same parser used at registration time.
    #[test]
    fn frontend_binding_strings_parse() {
        for raw in [
            "alt+space",
            "alt+Space",
            "ctrl+shift+a",
            "super+space",
            "alt+f1",
            "escape",
        ] {
            assert!(raw.parse::<Shortcut>().is_ok(), "failed to parse '{raw}'");
        }
    }

    #[test]
    fn modifier_only_bindings_are_rejected() {
        assert!(validate_shortcut("alt+shift").is_err());
        assert!(validate_shortcut("alt+space").is_ok());
    }
}
