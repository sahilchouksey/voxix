mod actions;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod apple_intelligence;
mod audio_feedback;
pub mod audio_toolkit;
mod autostart;
mod catalog;
pub mod cli;
mod clipboard;
mod commands;
mod helpers;
mod input;
mod llm_client;
/// macOS permission-surface detection (Accessibility vs Input Monitoring vs
/// event posting). The module compiles on every platform (FFI bodies are
/// `#[cfg(target_os = "macos")]`-gated inside; other platforms get the
/// honest not-applicable command twin), so the `macos_permission_status_
/// command` ident can be registered in `collect_commands!` unconditionally
/// — that macro takes bare idents and `Builder::commands` overwrites, so a
/// cfg-gated registration line is impossible.
pub mod macos_permissions;
mod managers;
mod model_readiness;
mod overlay;
mod paste_tx;
pub mod portable;
pub mod runtime_context;
mod secure_input;
pub mod service;
mod settings;
mod shortcut;
mod signal_handle;
mod transcription_coordinator;
mod tray;
mod tray_i18n;
mod utils;

pub use cli::{CliArgs, Command};
#[cfg(debug_assertions)]
use specta_typescript::{BigIntExportBehavior, Typescript};
use std::path::PathBuf;
use tauri_specta::{collect_commands, collect_events, Builder};

/// The app's command set, with the Linux-only sink diagnostics appended.
/// `collect_commands!` takes bare paths (no per-entry `#[cfg]`), so the
/// Linux gate lives on this wrapper pair — same reason
/// `macos_permissions` compiles everywhere (see its module doc).
/// Forwarded as token trees: a `path` metavariable cannot be re-matched
/// by the nested macro's `ident` rule.
#[cfg(target_os = "linux")]
macro_rules! app_commands {
    ($($tt:tt)*) => {
        collect_commands![
            $($tt)*
            shortcut::linux_hotkey_sink::get_hotkey_sink_info,
            shortcut::linux_hotkey_sink::apply_hotkey_sink,
            shortcut::linux_hotkey_sink::remove_hotkey_sink,
        ]
    };
}
#[cfg(not(target_os = "linux"))]
macro_rules! app_commands {
    ($($tt:tt)*) => {
        collect_commands![$($tt)*]
    };
}

/// The app's event set with the Linux-only safety banner appended (see
/// [`app_commands`] for why the gate lives here).
#[cfg(target_os = "linux")]
macro_rules! app_events {
    ($($tt:tt)*) => {
        collect_events![
            $($tt)*
            shortcut::linux_hotkey_sink::HotkeySafetyChanged,
        ]
    };
}
#[cfg(not(target_os = "linux"))]
macro_rules! app_events {
    ($($tt:tt)*) => {
        collect_events![$($tt)*]
    };
}

use env_filter::Builder as EnvFilterBuilder;
use managers::audio::AudioRecordingManager;
use managers::history::HistoryManager;
use managers::model::ModelManager;
use managers::transcription::TranscriptionManager;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use tauri::image::Image;
pub use transcription_coordinator::TranscriptionCoordinator;

use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Listener, Manager};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_log::{Builder as LogBuilder, RotationStrategy, Target, TargetKind};

use crate::settings::get_settings;

// Global atomic to store the file log level filter
// We use u8 to store the log::LevelFilter as a number
pub static FILE_LOG_LEVEL: AtomicU8 = AtomicU8::new(log::LevelFilter::Debug as u8);

/// When `true`, log records are also forwarded to the webview via the
/// `log://log` event for the debug panel's live log viewer. Gated on debug
/// mode — the live log viewer is its only consumer and only exists in debug
/// mode — so normal runs never broadcast log records (which can include file
/// paths or transcribed text) onto the frontend event bus. Synced at startup
/// and whenever debug mode is toggled (see `shortcut::change_debug_mode_setting`).
pub static WEBVIEW_LOG_STREAMING: AtomicBool = AtomicBool::new(false);

fn level_filter_from_u8(value: u8) -> log::LevelFilter {
    match value {
        0 => log::LevelFilter::Off,
        1 => log::LevelFilter::Error,
        2 => log::LevelFilter::Warn,
        3 => log::LevelFilter::Info,
        4 => log::LevelFilter::Debug,
        5 => log::LevelFilter::Trace,
        _ => log::LevelFilter::Trace,
    }
}

/// Default per-target silencing for log targets that are pure noise at the
/// level the rest of the app runs at. `ort::lifetime` emits a TRACE line
/// for every ONNX Value created or dropped (1567 lines in 2s during a model
/// load), which rotates the ~1200-line file ring in about two minutes and
/// hides real diagnostics.
///
/// These are DEFAULTS: a directive is added to the builder BEFORE the
/// user's `RUST_LOG` is parsed, and `env_filter` lets the later directive
/// win for the same target, so `RUST_LOG=ort::lifetime=trace` still
/// overrides this.
pub(crate) const QUIET_LOG_TARGETS: &[(&str, log::LevelFilter)] =
    &[("ort::lifetime", log::LevelFilter::Off)];

/// Whether a log record's target is silenced by default at `level`. Used by
/// the file and webview targets, which filter on a plain level and have no
/// per-target directives, so the same noise list applies to every sink.
/// Mirrors `env_filter`'s own semantics: a record passes a directive when
/// its level is at or below the directive's level, so with `Off` nothing at
/// that target passes — which is exactly "silenced at every level".
pub(crate) fn is_quiet_log_target(target: &str, level: log::Level) -> bool {
    QUIET_LOG_TARGETS
        .iter()
        .any(|(t, max)| target == *t && (*max == log::LevelFilter::Off || level > *max))
}

/// Apply the default noise directives to a builder. Must run before the
/// user's `RUST_LOG` spec is parsed so the user can still override.
pub(crate) fn apply_quiet_log_targets(builder: &mut EnvFilterBuilder) -> &mut EnvFilterBuilder {
    for (target, level) in QUIET_LOG_TARGETS {
        builder.filter_module(target, *level);
    }
    builder
}

/// Build the console/daemon filter from an explicit `RUST_LOG` spec (or
/// `None` when unset). Pure in its inputs so the directive ordering is
/// unit-testable without racing the process environment.
pub(crate) fn build_filter_for(
    rust_log: Option<&str>,
    default_level: log::LevelFilter,
) -> env_filter::Filter {
    let mut builder = EnvFilterBuilder::new();
    apply_quiet_log_targets(&mut builder);

    match rust_log.map(str::trim).filter(|s| !s.is_empty()) {
        Some(spec) => {
            if builder.try_parse(spec).is_err() {
                log::warn!(
                    "Ignoring invalid RUST_LOG value '{spec}'. Falling back to {default_level:?} logging"
                );
                builder.filter_level(default_level);
            }
        }
        None => {
            builder.filter_level(default_level);
        }
    }

    builder.build()
}

fn build_console_filter() -> env_filter::Filter {
    build_filter_for(
        std::env::var("RUST_LOG").ok().as_deref(),
        log::LevelFilter::Info,
    )
}

pub(crate) fn show_main_window(app: &AppHandle) {
    if let Some(main_window) = app.get_webview_window("main") {
        if let Err(e) = main_window.unminimize() {
            log::error!("Failed to unminimize webview window: {}", e);
        }
        if let Err(e) = main_window.show() {
            log::error!("Failed to show webview window: {}", e);
        }
        if let Err(e) = main_window.set_focus() {
            log::error!("Failed to focus webview window: {}", e);
        }
        #[cfg(target_os = "macos")]
        {
            if let Err(e) = app.set_activation_policy(tauri::ActivationPolicy::Regular) {
                log::error!("Failed to set activation policy to Regular: {}", e);
            }
        }
        return;
    }

    let webview_labels = app.webview_windows().keys().cloned().collect::<Vec<_>>();
    log::error!(
        "Main window not found. Webview labels: {:?}",
        webview_labels
    );
}

#[allow(unused_variables)]
fn should_force_show_permissions_window(app: &AppHandle) -> bool {
    #[cfg(target_os = "windows")]
    {
        let model_manager = app.state::<Arc<ModelManager>>();
        let has_downloaded_models = model_manager
            .get_available_models()
            .iter()
            .any(|model| model.is_downloaded);

        if !has_downloaded_models {
            return false;
        }

        let status = commands::audio::get_windows_microphone_permission_status();
        if status.supported && status.overall_access == commands::audio::PermissionAccess::Denied {
            log::info!(
                "Windows microphone permissions are denied; forcing main window visible for onboarding"
            );
            return true;
        }
    }

    false
}

fn should_force_show_model_onboarding(app: &AppHandle) -> bool {
    match model_readiness::validate_selected_model_ready(app) {
        Ok(_) => false,
        Err(reason) => {
            log::info!("Model onboarding is required; forcing main window visible: {reason}");
            true
        }
    }
}

/// Initialize the history manager, recovering from a *corrupt* history.db.
///
/// `HistoryManager::new` opens (and migrates) the database; corruption makes
/// it fail, and the previous behaviour was to `.expect(...)` inside setup,
/// aborting the app on every launch. Instead: quarantine the corrupt files
/// aside, retry once with a fresh database, and only if that also fails show
/// a blocking dialog and exit cleanly — never unwind past setup.
///
/// Quarantine is reserved for genuine corruption (`SQLITE_CORRUPT` /
/// `SQLITE_NOTADB`, see [`is_history_corruption`]). Any other failure — a
/// migration error, a locked file, an I/O error — leaves the user's database
/// exactly where it is and surfaces as a visible startup error. Treating a
/// migration error as corruption silently renamed away the user's entire
/// history: the daemon could hand the GUI a full-schema table at
/// `user_version=0`, the GUI's `ALTER TABLE … ADD COLUMN` failed with
/// "duplicate column name", and the "recovery" destroyed the data it was
/// meant to save.
fn initialize_history_manager(app_handle: &AppHandle) -> Arc<HistoryManager> {
    match HistoryManager::new(app_handle) {
        Ok(manager) => Arc::new(manager),
        Err(first_err) => {
            if !is_history_corruption(&first_err) {
                fatal_history_error(
                    app_handle,
                    &format!(
                        "voxix could not open or migrate its history database.\n\n\
                         {}\n\n\
                         The database was left untouched (it is not corrupt, so it \
                         was not quarantined). Another voxix process may hold a \
                         newer schema, or the file may be locked. See the log for \
                         details.\n\n\
                         The application will now exit.",
                        first_err
                    ),
                );
            }
            log::error!(
                "History database is corrupt: {first_err}. \
                 Quarantining it and retrying with a fresh database."
            );
            quarantine_history_db(app_handle);
            match HistoryManager::new(app_handle) {
                Ok(manager) => Arc::new(manager),
                Err(retry_err) => {
                    let message = format!(
                        "voxix could not open or create its history database.\n\n\
                         First error: {first_err}\n\
                         After quarantining the corrupt database: {retry_err}\n\n\
                         The application will now exit."
                    );
                    fatal_history_error(app_handle, &message);
                }
            }
        }
    }
}

/// Show a blocking error dialog with `message`, log it, and exit. Shared by
/// both non-recoverable history-database paths so neither unwinds past setup.
fn fatal_history_error(app_handle: &AppHandle, message: &str) -> ! {
    log::error!("fatal history database error: {message}");
    eprintln!("fatal: {message}");
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    let _ = app_handle
        .dialog()
        .message(message)
        .title("voxix — History database error")
        .kind(MessageDialogKind::Error)
        .blocking_show();
    std::process::exit(1)
}

/// Whether a history-database open/migrate failure means the *file itself* is
/// corrupt — `SQLITE_CORRUPT` (11) or `SQLITE_NOTADB` (26) — as opposed to a
/// healthy file the schema of which this build cannot migrate.
///
/// Walks the whole error chain: `HistoryManager::new` wraps
/// `rusqlite_migration::Error`, whose `source()` is the underlying
/// `rusqlite::Error`, and either layer may carry the SQLite failure code. Only
/// these two codes justify renaming away the user's data; everything in the
/// `SQLITE_ERROR` family ("duplicate column name", "no such table"), busy,
/// read-only, and I/O errors must propagate as a visible error instead.
pub(crate) fn is_history_corruption(err: &anyhow::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err.as_ref());
    while let Some(current) = source {
        if let Some(rusqlite::Error::SqliteFailure(ffi, _)) =
            current.downcast_ref::<rusqlite::Error>()
        {
            if matches!(
                ffi.code,
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
            ) {
                return true;
            }
        }
        if let Some(rusqlite_migration::Error::RusqliteError { err, .. }) =
            current.downcast_ref::<rusqlite_migration::Error>()
        {
            if let rusqlite::Error::SqliteFailure(ffi, _) = err {
                if matches!(
                    ffi.code,
                    rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
                ) {
                    return true;
                }
            }
        }
        source = current.source();
    }
    false
}

#[cfg(test)]
mod history_init_tests {
    use super::is_history_corruption;
    use rusqlite_migration::Migrations;

    /// Reproduce the GUI's own migration (`HistoryManager::init_database`) on
    /// an existing file and return the error, if it fails.
    fn run_gui_migrations(db: &std::path::Path) -> Result<(), anyhow::Error> {
        let mut conn = rusqlite::Connection::open(db)?;
        Migrations::new(crate::managers::history::MIGRATIONS.to_vec()).to_latest(&mut conn)?;
        Ok(())
    }

    /// The documented daemon-first install (systemd unit up before the GUI
    /// ever ran): the daemon creates the full 11-column table. Invariant:
    /// the GUI must then migrate that DB to latest — NOT fail on
    /// "duplicate column" and exit. The daemon stamps the table it creates
    /// with the `user_version` whose schema that DDL is, so migration 1 is a
    /// no-op (`IF NOT EXISTS`), migrations 2–5 are already satisfied, and
    /// 8/9 run. Before the fix the table was left at `user_version=0`,
    /// migration 2's `ALTER TABLE … ADD COLUMN` hit "duplicate column name",
    /// and since `f5f60d4` that is a fatal dialog on EVERY launch with the
    /// SDK rows unreachable.
    #[test]
    fn daemon_first_schema_migrates_to_latest_and_keeps_rows() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("history.db");
        let conn = rusqlite::Connection::open(&db).expect("open");
        // Exactly what `service::audio_record::save_gui_history_entry`
        // creates on a fresh install, twice (two SDK requests).
        for (name, text) in [("voxix-1.wav", "first"), ("voxix-2.wav", "second")] {
            crate::service::audio_record::save_gui_history_entry(
                dir.path(),
                name,
                text,
                None,
                None,
            )
            .expect("daemon writes into a fresh db");
        }
        // The daemon must have stamped the version its DDL corresponds to
        // (the pre-index version: the daemon's DDL has no unique index).
        let stamped: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(
            stamped,
            crate::managers::history::UNIQUE_FILE_NAME_VERSION - 1,
            "the daemon must stamp user_version on the table it creates"
        );
        drop(conn);

        // THE DEFECT: the GUI's chain failed here on "duplicate column name".
        run_gui_migrations(&db).expect("a daemon-created DB must migrate to latest");

        let conn = rusqlite::Connection::open(&db).expect("reopen");
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, crate::managers::history::UNIQUE_FILE_NAME_VERSION);
        // The user's SDK rows are intact and reachable.
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT file_name, transcription_text FROM transcription_history ORDER BY id")
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("rows")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect");
        assert_eq!(
            rows,
            vec![
                ("voxix-1.wav".to_string(), "first".to_string()),
                ("voxix-2.wav".to_string(), "second".to_string())
            ]
        );
        // And the index landed on the daemon-written table.
        let indexed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index'
                 AND name='transcription_history_file_name_uq'",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(indexed, 1);
    }

    /// The stale-read half still holds: a daemon-created table that is NOT
    /// stampable — modelled here as the raw DDL at `user_version=0` — is a
    /// schema conflict, never corruption. This pins the classifier so the
    /// fatal-dialog path cannot regress into quarantine.
    #[test]
    fn daemon_first_schema_at_version_zero_is_not_treated_as_corruption() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("history.db");
        let conn = rusqlite::Connection::open(&db).expect("open");
        conn.execute_batch(
            "CREATE TABLE transcription_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_name TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                saved BOOLEAN NOT NULL DEFAULT 0,
                title TEXT NOT NULL,
                transcription_text TEXT NOT NULL,
                post_processed_text TEXT,
                post_process_prompt TEXT,
                post_process_requested BOOLEAN NOT NULL DEFAULT 0,
                client_label TEXT,
                client_icon TEXT
            );",
        )
        .expect("unstamped daemon-shaped table");
        drop(conn);

        let err = run_gui_migrations(&db).expect_err("unstamped schema conflicts with migration 2");

        assert!(
            !is_history_corruption(&err),
            "a migration error must never be classified as corruption: {err:#}"
        );
        // The message names the schema conflict so the user can act on it.
        let text = format!("{err:#}");
        assert!(text.contains("duplicate column name"), "{text}");
        assert!(text.contains("ALTER TABLE transcription_history"), "{text}");
    }

    /// A genuinely corrupt file is still corruption: `SQLITE_NOTADB` for
    /// garbage bytes (the exact bytes a truncated/interrupted write leaves).
    #[test]
    fn garbage_file_is_corruption() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("history.db");
        std::fs::write(&db, b"this is not a database at all, just garbage bytes")
            .expect("write garbage");

        let err = run_gui_migrations(&db).expect_err("garbage is not a database");
        assert!(
            is_history_corruption(&err),
            "SQLITE_NOTADB must still be classified as corruption: {err:#}"
        );
    }

    /// An empty (zero-byte) file is what a fresh `Connection::open` leaves
    /// before any DDL; SQLite treats it as a brand-new database. The GUI must
    /// migrate it normally, so this is neither an error nor corruption.
    #[test]
    fn empty_file_migrates_cleanly() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = dir.path().join("history.db");
        std::fs::write(&db, b"").expect("write empty");
        run_gui_migrations(&db).expect("an empty file is a valid new database");
    }

    /// Other SQLite failure codes must not be mistaken for corruption. Built
    /// directly so the test pins the code→verdict mapping, independent of
    /// whether a given failure can be reproduced on this host.
    #[test]
    fn only_corrupt_and_notadb_are_corruption() {
        use rusqlite::{ffi::Error as FfiError, Error as SqliteError};
        let corruption = |code| {
            let e: anyhow::Error = SqliteError::SqliteFailure(FfiError::new(code), None).into();
            is_history_corruption(&e)
        };
        assert!(corruption(rusqlite::ffi::SQLITE_CORRUPT));
        assert!(corruption(rusqlite::ffi::SQLITE_NOTADB));
        // SQLITE_ERROR (1): the "duplicate column name" family — the schema-conflict case.
        assert!(!corruption(rusqlite::ffi::SQLITE_ERROR));
        assert!(!corruption(rusqlite::ffi::SQLITE_BUSY));
        assert!(!corruption(rusqlite::ffi::SQLITE_READONLY));
        assert!(!corruption(rusqlite::ffi::SQLITE_CANTOPEN));
        assert!(!corruption(rusqlite::ffi::SQLITE_IOERR));
    }

    /// Non-SQLite errors (e.g. a plain I/O error wrapped by anyhow) are never
    /// corruption.
    #[test]
    fn io_error_is_not_corruption() {
        let e: anyhow::Error =
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "x").into();
        assert!(!is_history_corruption(&e));
    }
}

/// Rename `history.db`, `history.db-wal` and `history.db-shm` to
/// `<name>.corrupt-<UTC-ts-YYYYMMDD-HHMMSS>` next to the original. Missing
/// files are skipped; rename failures are logged and non-fatal.
fn quarantine_history_db(app_handle: &AppHandle) {
    let dir = match crate::portable::app_data_dir(app_handle) {
        Ok(dir) => dir,
        Err(e) => {
            log::error!("Failed to resolve app data dir for history.db quarantine: {e}");
            return;
        }
    };
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    for name in ["history.db", "history.db-wal", "history.db-shm"] {
        let src = dir.join(name);
        if !src.exists() {
            continue;
        }
        let dst = dir.join(format!("{name}.corrupt-{stamp}"));
        match std::fs::rename(&src, &dst) {
            Ok(()) => log::warn!(
                "Quarantined corrupt history database file {} -> {}",
                src.display(),
                dst.display()
            ),
            Err(e) => log::error!(
                "Failed to quarantine {} -> {}: {}",
                src.display(),
                dst.display(),
                e
            ),
        }
    }
}

/// Best-effort auto-start of the voxix service daemon at GUI launch.
///
/// If the daemon is already running (discovery.json present and /alive
/// returns 200), this is a no-op. If not, it spawns `<this-binary> serve
/// --token-stdout always` and waits briefly for the discovery document to
/// appear. Failure is non-fatal — the user can still start it manually.
///
/// On Unix, the child's nice level is reset to 0 via `pre_exec` before exec
/// so the daemon is never penalized for the GUI's scheduling class.
fn auto_start_service_daemon(app_handle: &AppHandle) {
    use std::io::{BufRead, BufReader};

    let state_dir = match crate::portable::app_data_dir(app_handle)
        .map(|d| d.join("state"))
        .map_err(|e| format!("cannot resolve state dir: {e}"))
    {
        Ok(d) => d,
        Err(e) => {
            log::warn!("auto-start: {e}");
            return;
        }
    };

    // Check if the daemon is already running.
    if let Some(doc) = service::discovery::read_document(&state_dir) {
        if service::discovery::alive_probe(doc.port) {
            log::info!("auto-start: daemon already running on port {}", doc.port);
            return;
        }
    }

    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            log::warn!("auto-start: cannot resolve current executable: {e}");
            return;
        }
    };

    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("serve")
        .arg("--token-stdout")
        .arg("always")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // The daemon is a background child; never give it a console window (a
    // debug build is console-subsystem and would otherwise create or inherit one).
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    // Reset the child's nice level to 0 so the daemon is not penalized for
    // the GUI's scheduling class (SSH sessions may inherit nice 1–9).
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, 0);
            Ok(())
        });
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("auto-start: failed to spawn daemon: {e}");
            return;
        }
    };

    // Drain stdout: capture first-run token and seed the holder if needed.
    if let Some(stdout) = child.stdout.take() {
        if let Some(holder) = app_handle.try_state::<commands::service::ServiceTokenHolder>() {
            let token_slot = std::sync::Arc::clone(&holder.0);
            std::thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    let trimmed = line.trim();
                    if trimmed.starts_with("vx_") {
                        let mut guard = token_slot.lock().unwrap_or_else(|e| e.into_inner());
                        // Only update if the holder is still empty (the
                        // gui-client token from ensure_client_for_gui() is
                        // preferred and was already seeded above).
                        if guard.is_none() {
                            *guard = Some(trimmed.to_string());
                            log::info!("auto-start: captured first-run daemon token");
                        }
                        break;
                    }
                }
            });
        }
    }

    // Drain stderr so the child never blocks on a full pipe. Each line is
    // re-logged at the level the daemon gave it (ERROR stays ERROR), so a
    // daemon error is visible in voxix.log at any Log Level >= it.
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                match line {
                    Ok(line) => service::log_forwarded_daemon_line("auto-start serve", &line),
                    Err(_) => break,
                }
            }
        });
    }

    // Keep the child handle so the GUI can stop a daemon it auto-started
    // (the same stop path service_start uses). The handle is otherwise
    // dropped here, leaving the stop command with nothing to signal.
    if let Some(slot) = app_handle.try_state::<commands::service::ServiceDaemonChild>() {
        if let Ok(mut guard) = slot.0.lock() {
            *guard = Some(child);
        }
    }

    // Wait (bounded) for the daemon to publish its discovery document.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(doc) = service::discovery::read_document(&state_dir) {
            if service::discovery::alive_probe(doc.port) {
                log::info!("auto-start: daemon ready on port {}", doc.port);
                return;
            }
        }
        if std::time::Instant::now() >= deadline {
            log::warn!("auto-start: daemon did not become ready within 10 s");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn initialize_core_logic(app_handle: &AppHandle) {
    // Note: Enigo (keyboard/mouse simulation) is NOT initialized here.
    // The frontend is responsible for calling the `initialize_enigo` command
    // after onboarding completes. This avoids triggering permission dialogs
    // on macOS before the user is ready.

    // Initialize the managers. The audio recorder receives the streaming router
    // explicitly, so always-on microphone startup can wire live-preview frames
    // even before Tauri state is populated.
    let model_manager =
        Arc::new(ModelManager::new(app_handle).expect("Failed to initialize model manager"));
    let transcription_manager = Arc::new(
        TranscriptionManager::new(app_handle, model_manager.clone())
            .expect("Failed to initialize transcription manager"),
    );
    let recording_manager = Arc::new(
        AudioRecordingManager::new(app_handle, transcription_manager.stream_router())
            .expect("Failed to initialize recording manager"),
    );
    let history_manager = initialize_history_manager(app_handle);

    // Initialize the transcribe-cpp native backend (logging + backend module
    // registration) once, before any whisper model is loaded.
    managers::transcription::init_transcribe_backend();

    // Apply accelerator preferences before any model loads
    managers::transcription::apply_accelerator_settings(&settings::get_settings(app_handle));

    // Add managers to Tauri's managed state
    app_handle.manage(recording_manager.clone());
    app_handle.manage(model_manager.clone());
    app_handle.manage(transcription_manager.clone());
    app_handle.manage(history_manager.clone());
    app_handle.manage(tray::CurrentTrayIconState::new());

    // Register the GUI as a client of the always-on voxix service (launchd
    // agent on 0.0.0.0:47832). The GUI goes through the same bearer-verifier
    // path as the phone and any SDK client; no in-process service anymore.
    match service::inproc::ensure_client_for_gui() {
        Ok((base, token)) => {
            // Push the gui-client token into ServiceTokenHolder so the GUI
            // can probe /v1/health and /v1/status immediately without the
            // user ever pasting a token.
            if let Some(holder) = app_handle.try_state::<commands::service::ServiceTokenHolder>() {
                if let Ok(mut guard) = holder.0.lock() {
                    *guard = Some(token.clone());
                    log::info!("gui-client token seeded into ServiceTokenHolder");
                }
            }
            app_handle.manage(service::inproc::GuiClientState(std::sync::Mutex::new(
                Some((base, token)),
            )));
            log::info!("voxix service client registered (url recorded; bearer in state dir)");

            // Auto-start the daemon if it is not already running. This is a
            // best-effort background attempt; failure is non-fatal.
            let auto_start_handle = app_handle.clone();
            std::thread::spawn(move || {
                auto_start_service_daemon(&auto_start_handle);
            });
        }
        Err(e) => {
            log::warn!("voxix service client registration failed: {e}")
        }
    }

    // Note: Shortcuts are NOT initialized here.
    // The frontend is responsible for calling the `initialize_shortcuts` command
    // after permissions are confirmed (on macOS) or after onboarding completes.
    // This matches the pattern used for Enigo initialization.

    // Own the Hyprland key-sink lifecycle: the manager must exist before
    // `initialize_shortcuts` runs so the checked registration paths can route
    // through it. It self-gates to Hyprland + Wayland sessions (inert
    // elsewhere) and starts its event monitor only where the policy applies.
    #[cfg(target_os = "linux")]
    app_handle.manage(
        shortcut::linux_hotkey_sink::HotkeySinkManager::<tauri::Wry>::new(app_handle.clone()),
    );

    // GlobalShortcuts portal consent state (GNOME 48+ / KDE Wayland, Batch
    // C): one managed cell the gate's Portal branch uses as bookkeeping for
    // in-flight consent polls (which bindings are Pending). Each printable
    // registration spawns its own consent task owning its `PortalBackend`;
    // this is the shared anchor beside the Hyprland sink manager so the
    // bookkeeping survives across registration calls and is inspectable
    // from any `AppHandle`.
    #[cfg(target_os = "linux")]
    app_handle.manage(shortcut::portal_backend::PortalGateState::default());

    // Backend-side re-verify triggers (Linux: logind resume-from-suspend).
    // Best-effort monitors that heal silently-dropped listeners through the
    // shared re-verify pass; the frontend focus/visibility triggers cover
    // the rest.
    #[cfg(target_os = "linux")]
    shortcut::system_triggers::start_reverify_monitors(app_handle);

    // Set up signal handlers for toggling transcription. On Linux, SIGUSR1 is
    // deliberately not handled — it belongs to WebKitGTK's garbage collector
    // (#1660) — see signal_handle.rs.
    #[cfg(unix)]
    signal_handle::setup_signal_handler(app_handle.clone());

    // Apply macOS Accessory policy if starting hidden and tray is available.
    // If the tray icon is disabled, keep the dock icon so the user can reopen.
    #[cfg(target_os = "macos")]
    {
        let settings = settings::get_settings(app_handle);
        if settings.start_hidden && settings.show_tray_icon {
            let _ = app_handle.set_activation_policy(tauri::ActivationPolicy::Accessory);
        }
    }
    // Get the current theme to set the appropriate initial icon
    let initial_theme = tray::get_current_theme(app_handle);

    // Choose the appropriate initial icon based on theme
    let initial_icon_path = tray::get_icon_path(initial_theme, tray::TrayIconState::Idle, false);

    let mut tray_builder = TrayIconBuilder::new();
    // Try loading via BaseDirectory::Resource first, then fall back to CARGO_MANIFEST_DIR
    let mut icon_loaded = false;
    if let Ok(icon_path) = app_handle
        .path()
        .resolve(initial_icon_path, tauri::path::BaseDirectory::Resource)
    {
        if icon_path.exists() {
            if let Ok(icon) = Image::from_path(icon_path) {
                tray_builder = tray_builder.icon(icon);
                icon_loaded = true;
            }
        }
    }
    if !icon_loaded {
        if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
            let stem = std::path::Path::new(initial_icon_path)
                .file_name()
                .unwrap_or_default();
            let fallback = std::path::PathBuf::from(manifest)
                .join("resources")
                .join(stem);
            if let Ok(icon) = Image::from_path(fallback) {
                tray_builder = tray_builder.icon(icon);
            }
        }
    }
    tray_builder = tray_builder
        .tooltip(tray::tray_tooltip())
        .icon_as_template(true);

    // Windows notification-area convention: left click opens the app, right click
    // shows the menu. Elsewhere (macOS menu bar, Linux) the menu stays on left click.
    #[cfg(target_os = "windows")]
    {
        tray_builder = tray_builder
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|tray, event| {
                use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
                let opens_window = matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                );
                if opens_window {
                    show_main_window(tray.app_handle());
                }
            });
    }
    #[cfg(not(target_os = "windows"))]
    {
        tray_builder = tray_builder.show_menu_on_left_click(true);
    }

    let settings = settings::get_settings(app_handle);
    match tray_builder
        .on_menu_event(|app, event| match event.id.as_ref() {
            "settings" => {
                show_main_window(app);
            }
            "secure_input_warning" => {
                // Full explanation lives in the settings-window banner
                show_main_window(app);
            }
            "check_updates" => {
                let settings = settings::get_settings(app);
                if settings.update_checks_enabled {
                    show_main_window(app);
                    let _ = app.emit("check-for-updates", ());
                }
            }
            "copy_last_transcript" => {
                tray::copy_last_transcript(app);
            }
            "unload_model" => {
                let transcription_manager = app.state::<Arc<TranscriptionManager>>();
                if !transcription_manager.is_model_loaded() {
                    log::warn!("No model is currently loaded.");
                    return;
                }
                match transcription_manager.unload_model() {
                    Ok(()) => log::info!("Model unloaded via tray."),
                    Err(e) => log::error!("Failed to unload model via tray: {}", e),
                }
            }
            "cancel" => {
                use crate::utils::cancel_current_operation;

                // Use centralized cancellation that handles all operations
                cancel_current_operation(app);
            }
            "quit" => {
                app.exit(0);
            }
            id if id.starts_with("model_select:") => {
                let model_id = id.strip_prefix("model_select:").unwrap().to_string();
                let current_model = settings::get_settings(app).selected_model;
                if model_id == current_model {
                    return;
                }
                let app_clone = app.clone();
                std::thread::spawn(move || {
                    match commands::models::switch_active_model(&app_clone, &model_id) {
                        Ok(()) => {
                            log::info!("Model switched to {} via tray.", model_id);
                        }
                        Err(e) => {
                            log::error!("Failed to switch model via tray: {}", e);
                        }
                    }
                    tray::update_tray_menu(&app_clone, None);
                });
            }
            _ => {}
        })
        .build(app_handle)
    {
        Ok(tray) => {
            app_handle.manage(tray);

            // Initialize tray menu with idle state
            utils::update_tray_menu(app_handle, None);

            // Apply show_tray_icon setting
            if !settings.show_tray_icon {
                tray::set_tray_visibility(app_handle, false);
            }

            // Refresh tray menu when model state changes
            let app_handle_for_listener = app_handle.clone();
            app_handle.listen("model-state-changed", move |_| {
                tray::update_tray_menu(&app_handle_for_listener, None);
            });
        }
        Err(e) => {
            log::error!("Failed to build system tray: {e}. Continuing without one.");
        }
    }

    // Apply the autostart preference (SMAppService login item on macOS 13+,
    // tauri-plugin-autostart elsewhere)
    autostart::apply_autostart(app_handle, settings.autostart_enabled);

    // Create the recording overlay window (hidden by default)
    utils::create_recording_overlay(app_handle);
}

/// Convert an unexpected panic on the headless worker into a normal CLI
/// failure. Without this guard the Tauri event loop remains alive after the
/// worker exits, leaving `--transcribe-file` hung indefinitely.
fn run_headless_guarded<F>(operation: F) -> i32
where
    F: FnOnce() -> i32,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)) {
        Ok(code) => code,
        Err(payload) => {
            let message = if let Some(message) = payload.downcast_ref::<&str>() {
                (*message).to_string()
            } else if let Some(message) = payload.downcast_ref::<String>() {
                message.clone()
            } else {
                "unknown panic".to_string()
            };
            eprintln!("error: headless transcription panicked: {message}");
            1
        }
    }
}

#[cfg(test)]
mod headless_guard_tests {
    use super::run_headless_guarded;

    #[test]
    fn preserves_normal_exit_codes() {
        assert_eq!(run_headless_guarded(|| 2), 2);
    }

    #[test]
    fn converts_worker_panics_to_runtime_failures() {
        assert_eq!(run_headless_guarded(|| panic!("simulated failure")), 1);
    }
}

#[cfg(test)]
mod log_filter_tests {
    use super::*;
    use log::Log as _;

    fn record(target: &'static str, level: log::Level) -> log::Record<'static> {
        log::Record::builder()
            .level(level)
            .target(target)
            .args(format_args!("x"))
            .build()
    }

    /// The `ort::lifetime` TRACE firehose (one line per ONNX Value) rotated
    /// the file log ring in ~2 minutes and hid real diagnostics. The default
    /// directive list must silence it.
    #[test]
    fn default_directives_silence_ort_lifetime() {
        let f = build_filter_for(None, log::LevelFilter::Trace);
        assert!(
            !f.matches(&record("ort::lifetime", log::Level::Trace)),
            "ort::lifetime TRACE must be off by default, even at a Trace log level"
        );
    }

    /// Silencing is per target: everything else still passes at its level.
    #[test]
    fn quiet_targets_do_not_affect_other_targets() {
        let f = build_filter_for(None, log::LevelFilter::Trace);
        assert!(f.matches(&record("ort::session", log::Level::Trace)));
        assert!(f.matches(&record("service::batch", log::Level::Info)));
        assert!(f.matches(&record("voxix_app_lib::actions", log::Level::Debug)));
    }

    /// A user `RUST_LOG` still overrides the default: the directive is added
    /// BEFORE the spec is parsed, and the later directive wins.
    #[test]
    fn rust_log_overrides_the_default() {
        let f = build_filter_for(Some("trace,ort::lifetime=trace"), log::LevelFilter::Info);
        assert!(
            f.matches(&record("ort::lifetime", log::Level::Trace)),
            "an explicit RUST_LOG directive must win over the default"
        );
    }

    /// A user spec that does not mention the target keeps the default.
    #[test]
    fn rust_log_without_the_target_keeps_it_quiet() {
        let f = build_filter_for(Some("trace"), log::LevelFilter::Info);
        assert!(!f.matches(&record("ort::lifetime", log::Level::Trace)));
        assert!(f.matches(&record("anything_else", log::Level::Trace)));
    }

    /// A spec `env_filter` genuinely rejects (`=maybe` is not a level; a
    /// bare non-level token is accepted as a module directive, which the
    /// daemon separately warns about) falls back to the default level, and
    /// the noise stays quiet.
    #[test]
    fn invalid_rust_log_falls_back_and_stays_quiet() {
        let f = build_filter_for(Some("service::x=maybe"), log::LevelFilter::Info);
        assert!(!f.matches(&record("ort::lifetime", log::Level::Trace)));
        assert!(f.matches(&record("service::x", log::Level::Info)));
    }

    /// The file/webview targets filter on a plain level; they must apply the
    /// same noise list, since that is where the firehose actually landed.
    #[test]
    fn is_quiet_log_target_matches_only_the_noise_target() {
        assert!(is_quiet_log_target("ort::lifetime", log::Level::Trace));
        assert!(is_quiet_log_target("ort::lifetime", log::Level::Error));
        assert!(!is_quiet_log_target("ort::session", log::Level::Trace));
        assert!(!is_quiet_log_target("voxix_app_lib", log::Level::Trace));
    }
}

/// Headless one-shot transcription for the `--transcribe-file` / `--list-devices`
/// path. Drives the same `TranscriptionManager::transcribe` the app uses; no
/// mic, no VAD, no download. Returns a process exit code (0 ok, 1 runtime
/// failure, 2 bad input/usage).
fn run_headless_transcription(app: &AppHandle, args: &CliArgs) -> i32 {
    use std::time::Instant;

    // --list-devices: print registered compute devices (with indices) and exit.
    // Useful on multi-GPU machines to discover the index for --device-index.
    if args.list_devices {
        let devices = crate::managers::transcription::describe_compute_devices();
        if devices.is_empty() {
            println!("No transcribe-cpp compute devices registered.");
        } else {
            println!("transcribe-cpp compute devices:");
            for d in &devices {
                println!("  {}", d);
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    // --list-models: print the model registry (catalog + on-disk + custom) with
    // their ids — the same ids `--model` accepts — then exit. `--json` emits the
    // full ModelInfo array for scripting.
    if args.list_models {
        let model_manager = app.state::<Arc<ModelManager>>();
        let models = model_manager.get_available_models();
        if args.json {
            match serde_json::to_string_pretty(&models) {
                Ok(s) => println!("{}", s),
                Err(e) => {
                    eprintln!("error: failed to serialize models: {}", e);
                    return 1;
                }
            }
        } else if models.is_empty() {
            println!("No models available.");
        } else {
            println!("Available models (✓ = installed):");
            let width = models.iter().map(|m| m.id.len()).max().unwrap_or(0);
            for m in &models {
                let mark = if m.is_downloaded { "✓" } else { " " };
                let rec = if m.is_recommended {
                    "  [recommended]"
                } else {
                    ""
                };
                println!(
                    "  {}  {:<width$}  {}{}",
                    mark,
                    m.id,
                    m.name,
                    rec,
                    width = width
                );
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    let Some(wav) = args.transcribe_file.clone() else {
        return 0;
    };

    // read_wav_samples reads 16-bit int samples and does no validation; the app
    // only ever saves 16 kHz mono 16-bit PCM, so reject anything else rather than
    // transcribe garbage / mis-time / mis-decode.
    match hound::WavReader::open(&wav) {
        Ok(reader) => {
            let spec = reader.spec();
            if spec.sample_rate != 16_000
                || spec.channels != 1
                || spec.bits_per_sample != 16
                || spec.sample_format != hound::SampleFormat::Int
            {
                eprintln!(
                    "error: expected 16 kHz mono 16-bit PCM WAV, got {} Hz / {} ch / {}-bit {:?}",
                    spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
                );
                return 2;
            }
        }
        Err(e) => {
            eprintln!("error: cannot open {}: {}", wav.display(), e);
            return 2;
        }
    }

    let samples = match crate::audio_toolkit::read_wav_samples(&wav) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to read {}: {}", wav.display(), e);
            return 2;
        }
    };
    let audio_secs = samples.len() as f64 / 16_000.0;

    let tm = app.state::<Arc<TranscriptionManager>>();

    let model_id = args
        .model
        .clone()
        .unwrap_or_else(|| get_settings(app).selected_model);
    if model_id.is_empty() {
        eprintln!("error: no model selected (pass --model or pick one in the app)");
        return 2;
    }

    // --device-index hard-selects a compute device by its --list-devices registry
    // index (transcribe-cpp / whisper-family models only; not persisted). Omit it
    // to use the persisted accelerator setting.
    let device_index = args.device_index;
    let requested_device = match device_index {
        Some(idx) => format!("index {}", idx),
        None => "settings".to_string(),
    };

    // Cold load (timed).
    let load_start = Instant::now();
    if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
        eprintln!("error: load_model('{}') failed: {}", model_id, e);
        return 1;
    }
    let load_ms = load_start.elapsed().as_millis() as u64;
    let bound_backend = tm.current_backend();

    let runs = args.repeat.unwrap_or(1).max(1);
    let mut times_ms: Vec<u64> = Vec::new();
    let mut text = String::new();
    for i in 0..runs {
        // If the model's unload-timeout is "Immediately", transcribe() unloads
        // the engine after each run; reload (untimed) so repeats keep working
        // and the inference timing below stays clean.
        if !tm.is_model_loaded() {
            if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
                eprintln!("error: reload before run {} failed: {}", i + 1, e);
                return 1;
            }
        }
        let t = Instant::now();
        match tm.transcribe(samples.clone()) {
            Ok(out) => text = out,
            Err(e) => {
                eprintln!("error: transcribe failed: {}", e);
                return 1;
            }
        }
        times_ms.push(t.elapsed().as_millis() as u64);
    }
    let best_ms = times_ms.iter().copied().min().unwrap_or(0);
    let rtf = if best_ms > 0 {
        audio_secs / (best_ms as f64 / 1000.0)
    } else {
        0.0
    };

    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "model": model_id,
                "requested_device": requested_device,
                "bound_backend": bound_backend,
                "audio_secs": audio_secs,
                "load_ms": load_ms,
                "transcribe_ms": times_ms,
                "best_ms": best_ms,
                "rtf": rtf,
                "text": text,
            })
        );
    } else {
        println!(
            "model={} device={} backend={} audio={:.2}s load={}ms best={}ms rtf={:.2}x",
            model_id,
            requested_device,
            bound_backend.as_deref().unwrap_or("?"),
            audio_secs,
            load_ms,
            best_ms,
            rtf,
        );
        println!("text: {}", text);
    }
    0
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run(cli_args: CliArgs) {
    // Detect portable mode before anything else
    portable::init();

    // Parse console logging directives from RUST_LOG, falling back to info-level logging
    // when the variable is unset
    let console_filter = build_console_filter();

    let specta_builder = Builder::<tauri::Wry>::new()
        .commands(app_commands![
            shortcut::change_binding,
            shortcut::reset_binding,
            shortcut::change_ptt_setting,
            shortcut::change_audio_feedback_setting,
            shortcut::change_audio_feedback_volume_setting,
            shortcut::change_sound_theme_setting,
            shortcut::change_theme_setting,
            shortcut::change_start_hidden_setting,
            shortcut::change_autostart_setting,
            shortcut::change_translate_to_english_setting,
            shortcut::change_selected_language_setting,
            shortcut::change_overlay_position_setting,
            shortcut::change_overlay_style_setting,
            shortcut::change_debug_mode_setting,
            shortcut::change_word_correction_threshold_setting,
            shortcut::change_extra_recording_buffer_setting,
            shortcut::change_paste_delay_ms_setting,
            shortcut::change_paste_delay_after_ms_setting,
            shortcut::change_reliable_paste_setting,
            shortcut::change_paste_method_setting,
            shortcut::change_typing_tool_setting,
            shortcut::change_external_script_path_setting,
            shortcut::change_clipboard_handling_setting,
            shortcut::change_auto_submit_setting,
            shortcut::change_auto_submit_key_setting,
            shortcut::change_post_process_enabled_setting,
            shortcut::change_experimental_enabled_setting,
            shortcut::change_post_process_base_url_setting,
            shortcut::change_post_process_api_key_setting,
            shortcut::change_post_process_model_setting,
            shortcut::set_post_process_provider,
            shortcut::fetch_post_process_models,
            shortcut::set_post_process_selected_prompt,
            shortcut::update_custom_words,
            shortcut::change_mute_while_recording_setting,
            shortcut::change_append_trailing_space_setting,
            shortcut::change_lazy_stream_close_setting,
            shortcut::change_vad_enabled_setting,
            shortcut::change_app_language_setting,
            shortcut::change_update_checks_setting,
            shortcut::change_show_whats_new_on_update_setting,
            shortcut::change_whats_new_last_seen_version_setting,
            shortcut::change_show_tray_icon_setting,
            shortcut::change_transcribe_accelerator_setting,
            shortcut::change_ort_accelerator_setting,
            shortcut::change_transcribe_gpu_device,
            shortcut::voxix_keys::start_voxix_keys_recording,
            shortcut::voxix_keys::stop_voxix_keys_recording,
            commands::cancel_operation,
            overlay::report_overlay_content_size,
            commands::get_app_settings,
            commands::get_default_settings,
            commands::set_log_level,
            commands::initialize_enigo,
            commands::initialize_shortcuts,
            commands::verify_shortcuts,
            commands::set_setting_value,
            macos_permissions::macos_permission_status_command,
            commands::models::get_available_models,
            commands::models::download_model,
            commands::models::delete_model,
            commands::models::cancel_download,
            commands::models::set_active_model,
            commands::models::get_current_model,
            commands::models::rescan_local_models,
            commands::service::service_discover,
            commands::service::service_probe,
            commands::service::service_start,
            commands::service::service_stop,
            commands::service::service_set_token,
            commands::service::service_get_gui_token,
            commands::service::service_rotate_token,
            commands::service::service_get_tailscale_info,
            commands::audio::update_microphone_mode,
            commands::audio::get_available_microphones,
            commands::audio::set_selected_microphone,
            commands::audio::get_available_output_devices,
            commands::audio::set_selected_output_device,
            commands::audio::play_test_sound,
            commands::audio::check_custom_sounds,
            commands::audio::set_clamshell_microphone,
            commands::history::get_history_entries,
            commands::history::set_client_icon,
            commands::history::get_audio_file_path,
            commands::history::delete_history_entry,
            commands::history::delete_all_history,
            commands::history::retry_history_entry_transcription,
            commands::history::update_history_limit,
            commands::history::update_recording_retention_period,
        ])
        .events(app_events![
            managers::history::HistoryUpdatePayload,
            managers::transcription::StreamTextEvent,
            managers::transcription::StreamPhaseEvent,
        ]);

    #[cfg(debug_assertions)] // <- Only export on non-release builds
    {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
            .map(|dir| PathBuf::from(dir).join("../ui/bindings.ts"))
            .unwrap_or_else(|_| PathBuf::from("../ui/bindings.ts"));
        // Regenerating bindings is a developer convenience. An installed debug
        // build runs from an arbitrary working directory where this relative
        // path may not exist or be writable, so never abort the app over it.
        if let Err(err) = specta_builder.export(
            Typescript::default().bigint(BigIntExportBehavior::Number),
            &manifest_dir,
        ) {
            log::warn!(
                "failed to export typescript bindings to {}: {err}",
                manifest_dir.display()
            );
        }
    }

    let invoke_handler = specta_builder.invoke_handler();

    // The headless path must run as its own instance (see the single-instance
    // note below), not forward to an already-running app.
    let headless_mode =
        cli_args.transcribe_file.is_some() || cli_args.list_devices || cli_args.list_models;

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            LogBuilder::new()
                .level(log::LevelFilter::Trace) // Set to most verbose level globally
                .max_file_size(500_000)
                .rotation_strategy(RotationStrategy::KeepOne)
                .clear_targets()
                .targets([
                    // Console output respects RUST_LOG environment variable. In
                    // headless mode (--transcribe-file/--list-devices/--list-models)
                    // stdout carries only the result (JSON or plain), so send console
                    // logs to stderr instead to keep stdout clean for CI parsing.
                    Target::new(if headless_mode {
                        TargetKind::Stderr
                    } else {
                        TargetKind::Stdout
                    })
                    .filter({
                        let console_filter = console_filter.clone();
                        move |metadata| console_filter.enabled(metadata)
                    }),
                    // File logs respect the user's settings (stored in FILE_LOG_LEVEL atomic)
                    Target::new(if let Some(data_dir) = portable::data_dir() {
                        TargetKind::Folder {
                            path: data_dir.join("logs"),
                            file_name: Some("voxix".into()),
                        }
                    } else {
                        TargetKind::LogDir {
                            file_name: Some("voxix".into()),
                        }
                    })
                    .filter(|metadata| {
                        let file_level = FILE_LOG_LEVEL.load(Ordering::Relaxed);
                        metadata.level() <= level_filter_from_u8(file_level)
                            && !is_quiet_log_target(metadata.target(), metadata.level())
                    }),
                    // Stream logs to the webview (via the `log://log` event) so the
                    // debug panel's live log viewer can show them in real time. Only
                    // active while debug mode is on (its sole consumer), and shares the
                    // file log level so the "Log Level" setting controls verbosity.
                    Target::new(TargetKind::Webview).filter(|metadata| {
                        WEBVIEW_LOG_STREAMING.load(Ordering::Relaxed)
                            && metadata.level()
                                <= level_filter_from_u8(FILE_LOG_LEVEL.load(Ordering::Relaxed))
                            && !is_quiet_log_target(metadata.target(), metadata.level())
                    }),
                ])
                .build(),
        );

    #[cfg(target_os = "macos")]
    {
        builder = builder.plugin(tauri_nspanel::init());
    }

    // Single-instance forwards CLI args to an already-running voxix and exits.
    // That would make the headless path
    // (--transcribe-file/--list-devices/--list-models) a silent no-op whenever the
    // app is already open, so skip it in headless mode and run a standalone
    // instance instead.
    if !headless_mode {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|a| a == "--toggle-transcription") {
                signal_handle::send_transcription_input(app, "transcribe", "CLI");
            } else if args.iter().any(|a| a == "--toggle-post-process") {
                signal_handle::send_transcription_input(app, "transcribe_with_post_process", "CLI");
            } else if args.iter().any(|a| a == "--cancel") {
                crate::utils::cancel_current_operation(app);
            } else {
                show_main_window(app);
            }
        }));
    }

    builder
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_macos_permissions::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        .manage(commands::service::ServiceTokenHolder::default())
        .manage(commands::service::ServiceDaemonChild::default())
        .manage(settings::SettingsCacheCell::<tauri::Wry>::default())
        .manage(cli_args.clone())
        .setup(move |app| {
            specta_builder.mount_events(app);

            // Headless one-shot path (`--transcribe-file` / `--list-devices` /
            // `--list-models`): initialize only what transcription needs — the
            // store/paths plugins, the model + transcription managers, and the
            // transcribe-cpp backend + accelerator settings — then run on a worker
            // thread and exit. Deliberately skips the window, tray, overlay, audio
            // recorder (so it never opens the mic, even with always_on_microphone),
            // signal handlers, and autostart that initialize_core_logic sets up.
            if headless_mode {
                let app_handle = app.handle().clone();
                let model_manager = Arc::new(
                    ModelManager::new(&app_handle).expect("Failed to initialize model manager"),
                );
                let transcription_manager = Arc::new(
                    TranscriptionManager::new(&app_handle, model_manager.clone())
                        .expect("Failed to initialize transcription manager"),
                );
                app_handle.manage(model_manager);
                app_handle.manage(transcription_manager);
                managers::transcription::init_transcribe_backend();
                managers::transcription::apply_accelerator_settings(&settings::get_settings(
                    &app_handle,
                ));

                let handle = app_handle.clone();
                let args = cli_args.clone();
                std::thread::spawn(move || {
                    let code = run_headless_guarded(|| run_headless_transcription(&handle, &args));
                    // Drop the loaded engine before teardown: ggml-metal's global
                    // device free asserts (SIGABRT) if a model's Metal resources
                    // are still alive at C++ static-destructor time.
                    if let Some(tm) = handle.try_state::<Arc<TranscriptionManager>>() {
                        let _ = tm.unload_model();
                    }
                    // process::exit (not app.exit, which exits 0 regardless) so the
                    // exit code propagates to the shell for CI gating. Flush first
                    // since process::exit runs no destructors / buffer flushes.
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    let _ = std::io::stderr().flush();
                    std::process::exit(code);
                });
                return Ok(());
            }

            // Create main window programmatically so we can set data_directory
            // for portable mode (redirects WebView2 cache to portable Data dir)
            let mut win_builder =
                tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("/".into()))
                    .title("voxix")
                    .inner_size(760.0, 700.0)
                    .min_inner_size(500.0, 400.0)
                    .resizable(true)
                    .maximizable(true)
                    .visible(false);

            if let Some(data_dir) = portable::data_dir() {
                win_builder = win_builder.data_directory(data_dir.join("webview"));
            }

            win_builder.build()?;

            let mut settings = get_settings(app.handle());

            // Apply the persisted appearance theme to the Windows title bar before
            // the window is shown, so it matches the in-app palette without a flash
            // of the wrong theme. On macOS/Linux, Tauri themes are app-wide and
            // would also affect windows that intentionally keep the system theme.
            #[cfg(target_os = "windows")]
            shortcut::apply_window_theme(app.handle(), settings.theme);

            // CLI --debug flag overrides debug_mode and log level (runtime-only, not persisted)
            if cli_args.debug {
                settings.debug_mode = true;
                settings.log_level = settings::LogLevel::Trace;
            }

            let tauri_log_level: tauri_plugin_log::LogLevel = settings.log_level.into();
            let file_log_level: log::Level = tauri_log_level.into();
            // Store the file log level in the atomic for the filter to use
            FILE_LOG_LEVEL.store(file_log_level.to_level_filter() as u8, Ordering::Relaxed);
            // Only forward logs to the webview while debug mode is on (the live log
            // viewer is the sole consumer and only exists in debug mode). This also
            // honors the runtime `--debug` override applied to `settings` above.
            WEBVIEW_LOG_STREAMING.store(settings.debug_mode, Ordering::Relaxed);
            let app_handle = app.handle().clone();
            app.manage(TranscriptionCoordinator::new(app_handle.clone()));

            initialize_core_logic(&app_handle);

            // Secure Input monitor (macOS): detects stuck secure input that
            // silently blocks keyed shortcuts, warns the user, and activates
            // the Carbon fallback. See secure_input.rs and issue #1578.
            secure_input::init(&app_handle);

            // Startup permission diagnostics (macOS): warn once when the
            // tap would silently deliver only FlagsChanged (Accessibility
            // granted, Input Monitoring missing — VoiceInk #735 class) or
            // when paste injection is missing Accessibility. Same
            // status surface as the `macos_permission_status_command`
            // read; no prompt is ever shown.
            #[cfg(target_os = "macos")]
            crate::macos_permissions::log_startup_permissions();

            // Populate the overlay-enabled cache from initial settings so the
            // audio path (overlay::emit_levels, called ~24 Hz during recording)
            // can do a single atomic load instead of reading the Tauri store.
            // Kept in sync by shortcut::change_overlay_style_setting.
            overlay::update_overlay_enabled_cache(
                settings.overlay_style != settings::OverlayStyle::None,
            );

            // Pre-warm GPU/accelerator enumeration on a background thread. The first
            // get_available_accelerators call enumerates ORT execution providers and
            // transcribe-cpp compute devices, which can take a moment; without this
            // the cost is paid synchronously when the user first opens Advanced
            // settings, freezing the UI. Result is cached in a OnceLock.
            std::thread::spawn(|| {
                let _ = crate::managers::transcription::get_available_accelerators();
            });

            // Hide tray icon if --no-tray was passed
            if cli_args.no_tray {
                tray::set_tray_visibility(&app_handle, false);
            }

            // Show main window only if not starting hidden.
            // CLI --start-hidden flag overrides the setting.
            // But if permission onboarding is required, always show the window.
            let should_hide = settings.start_hidden || cli_args.start_hidden;
            let should_force_show = should_force_show_model_onboarding(&app_handle)
                || should_force_show_permissions_window(&app_handle);

            // If start_hidden but tray is disabled, we must show the window
            // anyway. Without a tray icon, the dock is the only way back in.
            let tray_available = settings.show_tray_icon && !cli_args.no_tray;
            if should_force_show || !should_hide || !tray_available {
                show_main_window(&app_handle);
            }

            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _res = window.hide();

                #[cfg(target_os = "macos")]
                {
                    let settings = get_settings(window.app_handle());
                    let tray_visible =
                        settings.show_tray_icon && !window.app_handle().state::<CliArgs>().no_tray;
                    if tray_visible {
                        // Tray is available: hide the dock icon, app lives in the tray
                        let res = window
                            .app_handle()
                            .set_activation_policy(tauri::ActivationPolicy::Accessory);
                        if let Err(e) = res {
                            log::error!("Failed to set activation policy: {}", e);
                        }
                    }
                    // No tray: keep the dock icon visible so the user can reopen
                }
            }
            tauri::WindowEvent::ThemeChanged(theme) => {
                log::info!("Theme changed to: {:?}", theme);
                // Re-apply the current tray state with the new theme's icon set
                utils::refresh_tray_icon(window.app_handle());
            }
            _ => {}
        })
        .invoke_handler(invoke_handler)
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| match &event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => {
                show_main_window(app);
            }
            // Teardown transcribe.cpp before exit
            tauri::RunEvent::Exit => {
                if let Some(tm) = app.try_state::<Arc<TranscriptionManager>>() {
                    let _ = tm.unload_model();
                }
                // Stop the hotkey-sink monitor, unregister listeners, and
                // remove process-owned Hyprland sinks (external binds are
                // never touched). No-op where the manager was not managed;
                // the state only exists on Linux.
                #[cfg(target_os = "linux")]
                if let Some(manager) =
                    app.try_state::<Arc<shortcut::linux_hotkey_sink::HotkeySinkManager>>()
                {
                    manager.shutdown();
                }
            }
            _ => {}
        });
}
