pub mod audio;
pub mod history;
pub mod models;
pub mod service;

use crate::settings::{get_settings, write_settings_checked, AppSettings, LogLevel};
use crate::utils::cancel_current_operation;
use tauri::{AppHandle, Manager};

#[tauri::command]
#[specta::specta]
pub fn cancel_operation(app: AppHandle) {
    cancel_current_operation(&app);
}

#[tauri::command]
#[specta::specta]
pub fn get_app_settings(app: AppHandle) -> Result<AppSettings, String> {
    Ok(get_settings(&app))
}

#[tauri::command]
#[specta::specta]
pub fn get_default_settings() -> Result<AppSettings, String> {
    Ok(crate::settings::get_default_settings())
}

/// Generic patch for simple settings that need no side effects beyond
/// persistence. `key` must be a top-level AppSettings field name; `value` is a
/// JSON-encoded value applied by merging into the serialized settings struct.
#[tauri::command]
#[specta::specta]
pub fn set_setting_value(app: AppHandle, key: String, value: String) -> Result<(), String> {
    let value: serde_json::Value = serde_json::from_str(&value).map_err(|e| e.to_string())?;
    let settings = get_settings(&app);
    let mut map = serde_json::to_value(&settings)
        .map_err(|e| e.to_string())?
        .as_object()
        .cloned()
        .ok_or("settings not an object")?;
    if !map.contains_key(&key) {
        return Err(format!("unknown setting: {}", key));
    }
    map.insert(key.clone(), value);
    let updated: AppSettings =
        serde_json::from_value(serde_json::Value::Object(map)).map_err(|e| e.to_string())?;
    write_settings_checked(&app, updated)?;

    // The keyboard implementation (and a few other shortcut-affecting keys)
    // can be rewritten through this generic patch path; a settings change
    // is one of the re-verify triggers, so the persisted bindings are
    // re-checked against the backends right after the write.
    if key == "keyboard_implementation" || key == "post_process_enabled" {
        if let Err(e) = crate::shortcut::verify_shortcuts(&app, "settings-changed") {
            log::warn!("verify_shortcuts (settings-changed) reported failures: {e}");
        }
    }
    Ok(())
}

#[specta::specta]
#[tauri::command]
pub fn set_log_level(app: AppHandle, level: LogLevel) -> Result<(), String> {
    let tauri_log_level: tauri_plugin_log::LogLevel = level.into();
    let log_level: log::Level = tauri_log_level.into();
    // Update the file log level atomic so the filter picks up the new level
    crate::FILE_LOG_LEVEL.store(
        log_level.to_level_filter() as u8,
        std::sync::atomic::Ordering::Relaxed,
    );

    let mut settings = get_settings(&app);
    settings.log_level = level;
    write_settings_checked(&app, settings)
}

/// Try to initialize Enigo (keyboard/mouse simulation).
/// On macOS, this will return an error if accessibility permissions are not granted.
#[specta::specta]
#[tauri::command]
pub fn initialize_enigo(app: AppHandle) -> Result<(), String> {
    use crate::input::EnigoState;

    // Check if already initialized
    if app.try_state::<EnigoState>().is_some() {
        log::debug!("Enigo already initialized");
        return Ok(());
    }

    // Try to initialize
    match EnigoState::new() {
        Ok(enigo_state) => {
            app.manage(enigo_state);
            log::info!("Enigo initialized successfully after permission grant");
            Ok(())
        }
        Err(e) => {
            if cfg!(target_os = "macos") {
                log::warn!(
                    "Failed to initialize Enigo: {} (accessibility permissions may not be granted)",
                    e
                );
            } else {
                log::warn!("Failed to initialize Enigo: {}", e);
            }
            Err(format!("Failed to initialize input system: {}", e))
        }
    }
}

/// Marker state to track if shortcuts have been initialized.
pub struct ShortcutsInitialized;

/// Re-verify every persisted shortcut binding: probe liveness, re-register
/// anything the backend dropped, report the outcome. Idempotent and safe to
/// call on any trigger (window focus, timer, resume); it never tears down a
/// live listener, so a healthy layer is left untouched.
#[specta::specta]
#[tauri::command]
pub fn verify_shortcuts(app: AppHandle) -> Result<(), String> {
    crate::shortcut::verify_shortcuts(&app, "frontend verify")
}

/// Initialize keyboard shortcuts.
/// On macOS, this should be called after accessibility permissions are granted.
/// This is idempotent - calling it multiple times is safe.
#[specta::specta]
#[tauri::command]
pub fn initialize_shortcuts(app: AppHandle) -> Result<(), String> {
    // The frontend defers this command until model readiness, but keep the
    // backend check as the authoritative race-safe boundary.
    crate::model_readiness::validate_selected_model_ready(&app)?;

    // Check if already initialized
    if app.try_state::<ShortcutsInitialized>().is_some() {
        log::debug!("Shortcuts already initialized");
        return Ok(());
    }

    // Initialize shortcuts; on failure, do not mark as initialized so a
    // later call can retry instead of silently running with dead hotkeys.
    crate::shortcut::init_shortcuts(&app)?;

    // Mark as initialized before reconciling the macOS Secure Input fallback.
    app.manage(ShortcutsInitialized);
    crate::secure_input::reconcile_fallback(&app);

    log::info!("Shortcuts initialized successfully");
    Ok(())
}
