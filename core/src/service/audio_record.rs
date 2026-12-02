//! Persist raw batch WAV bytes + GUI history rows (best-effort, log-only).
//!
//! For callers that delegate history to the service (SDK/phone clients —
//! the default `X-History-Mode: service`), the raw request body is written
//! verbatim to `<data_dir>/recordings/<file_name>.wav` using the same
//! `voxix-<unix-secs>.wav` naming the GUI uses, and after the background
//! batch task settles (completed/failed/panicked — never cancelled) a row is
//! inserted into the GUI's `history.db` `transcription_history` table so the
//! History tab can replay the audio or retry the transcription.
//!
//! The GUI itself never delegates: it sends `X-History-Mode: gui` and writes
//! its own single row, so this module is not on the GUI dictation/retry path.
//!
//! All failures are log-only; nothing in this module may panic the worker.

use chrono::{DateTime, Local, Utc};
use rusqlite::{params, Connection};
use std::path::Path;

/// Same naming the GUI uses: `voxix-<unix-secs>.wav`. On a same-second
/// collision (the GUI has the same property) a nanosecond suffix is appended
/// so a concurrent request never overwrites another recording.
pub fn wav_file_name() -> String {
    format!("voxix-{}.wav", Utc::now().timestamp())
}

/// Persist the raw WAV body verbatim (no re-encode). Returns the file_name
/// actually used (it differs from `file_name` only on a same-second name
/// collision). Errors are returned as strings; callers log and continue —
/// persistence failure must not fail the request.
pub fn persist_wav(data_dir: &Path, file_name: &str, body: &[u8]) -> Result<String, String> {
    let recordings_dir = data_dir.join("recordings");
    std::fs::create_dir_all(&recordings_dir).map_err(|e| {
        format!(
            "cannot create recordings dir {}: {e}",
            recordings_dir.display()
        )
    })?;
    let mut path = recordings_dir.join(file_name);
    if path.exists() {
        path = recordings_dir.join(format!(
            "voxix-{}-{}.wav",
            Utc::now().timestamp(),
            Utc::now().timestamp_subsec_nanos()
        ));
    }
    std::fs::write(&path, body).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string()))
}

/// Title generation copied from `HistoryManager::format_timestamp_title` so
/// service-written rows are indistinguishable from GUI-written ones.
fn gui_title(timestamp: i64) -> String {
    match DateTime::from_timestamp(timestamp, 0) {
        Some(utc_datetime) => {
            let local_datetime = utc_datetime.with_timezone(&Local);
            local_datetime.format("%B %e, %Y - %l:%M%p").to_string()
        }
        None => format!("Recording {timestamp}"),
    }
}

const REQUIRED_COLUMNS: [&str; 11] = [
    "id",
    "file_name",
    "timestamp",
    "saved",
    "title",
    "transcription_text",
    "post_processed_text",
    "post_process_prompt",
    "post_process_requested",
    "client_label",
    "client_icon",
];

/// Insert a `transcription_history` row mirroring `HistoryManager::save_entry`:
/// `timestamp` in Unix *seconds*, same local-format title, `saved=0`,
/// `post_processed_text`/`post_process_prompt` NULL, `post_process_requested=0`.
///
/// The daemon does not own `history.db`'s schema: the GUI migrates it with
/// `rusqlite_migration` (`user_version`). So this never alters the table (B1).
/// A brand-new database (no tables at all) gets the table created with the full
/// current schema (the daemon-first install); a database that has other tables
/// but no `transcription_history` is refused, and a present table must already
/// contain every expected column (a legacy GUI schema is refused, not migrated).
/// Returns the new row's `id` so the service can report it to the caller in
/// the job status.
pub fn save_gui_history_entry(
    data_dir: &Path,
    file_name: &str,
    transcription_text: &str,
    client_label: Option<&str>,
    client_icon: Option<&str>,
) -> Result<i64, String> {
    let db_path = data_dir.join("history.db");
    let conn = Connection::open(&db_path)
        .map_err(|e| format!("cannot open {}: {e}", db_path.display()))?;
    // Pure schema probe: no CREATE/ALTER. `Connection::open` on a path that
    // does not exist creates a zero-byte file with no tables, which is
    // indistinguishable from "brand new" — exactly the daemon-first case.
    let existing_tables: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .map_err(|e| format!("cannot read {} schema: {e}", db_path.display()))?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| format!("cannot read {} schema: {e}", db_path.display()))?;
        names
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("cannot read {} schema: {e}", db_path.display()))?
    };
    let has_history_table = existing_tables
        .iter()
        .any(|name| name == "transcription_history");

    if !has_history_table {
        if !existing_tables.is_empty() {
            return Err(format!(
                "history.db at {} has no transcription_history table but is not empty \
                 (tables: {}); it belongs to another writer, refusing to create the schema",
                db_path.display(),
                existing_tables.join(", ")
            ));
        }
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
        .map_err(|e| format!("cannot create transcription_history schema: {e}"))?;
    }

    // WAL + busy_timeout: tolerate WAL contention with the running GUI.
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;")
        .map_err(|e| format!("cannot configure {} pragmas: {e}", db_path.display()))?;

    let mut stmt = conn
        .prepare("PRAGMA table_info(transcription_history)")
        .map_err(|e| format!("cannot read history.db schema: {e}"))?;
    let columns: std::collections::HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| format!("cannot read history.db schema: {e}"))?
        // A row that fails to decode is a real schema-read failure, not a
        // missing column: propagate it (D9).
        .collect::<Result<_, _>>()
        .map_err(|e| format!("cannot read history.db schema: {e}"))?;
    drop(stmt);
    for required in REQUIRED_COLUMNS {
        if !columns.contains(required) {
            return Err(format!(
                "history.db transcription_history is missing column `{required}`; refusing to insert"
            ));
        }
    }

    let timestamp = Utc::now().timestamp(); // seconds, matches save_entry
    let title = gui_title(timestamp);
    conn.execute(
        "INSERT INTO transcription_history (
            file_name,
            timestamp,
            saved,
            title,
            transcription_text,
            post_processed_text,
            post_process_prompt,
            post_process_requested,
            client_label,
            client_icon
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            file_name,
            timestamp,
            false,
            &title,
            transcription_text,
            Option::<String>::None,
            Option::<String>::None,
            false,
            client_label,
            client_icon,
        ],
    )
    .map_err(|e| format!("history.db insert failed: {e}"))?;
    Ok(conn.last_insert_rowid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_gui_history_entry_returns_row_id() {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        let first = save_gui_history_entry(data_dir.path(), "voxix-1.wav", "", None, None)
            .expect("first insert");
        let second = save_gui_history_entry(data_dir.path(), "voxix-2.wav", "hello", None, None)
            .expect("second insert");

        // Invariant: a third-party client gets back the id of the row the
        // daemon wrote for it, so it can address it later.
        assert_eq!((first, second), (1, 2));

        let conn = Connection::open(data_dir.path().join("history.db")).expect("open db");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM transcription_history", [], |r| {
                r.get(0)
            })
            .expect("count");
        let text: String = conn
            .query_row(
                "SELECT transcription_text FROM transcription_history WHERE id = 2",
                [],
                |r| r.get(0),
            )
            .expect("text");
        assert_eq!((count, text.as_str()), (2, "hello"));
    }

    #[test]
    fn save_gui_history_entry_refuses_legacy_schema() {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        let conn = Connection::open(data_dir.path().join("history.db")).expect("open db");
        // Pre-client_icon schema (migration < 6).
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
                client_label TEXT
            );",
        )
        .expect("create legacy schema");
        drop(conn);

        let err = save_gui_history_entry(data_dir.path(), "voxix-1.wav", "", None, None)
            .expect_err("legacy schema must be refused");
        assert!(err.contains("missing column"), "{err}");

        let conn = Connection::open(data_dir.path().join("history.db")).expect("open db");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM transcription_history", [], |r| {
                r.get(0)
            })
            .expect("count");
        // Invariant: a refused write leaves the user's DB untouched.
        assert_eq!(count, 0);
    }

    /// B1 (a): the daemon never creates `transcription_history` in a database
    /// it does not own. A non-empty `history.db` without the table is exactly
    /// what the GUI leaves behind mid-`quarantine_history_db` (main file
    /// renamed, a fresh one not yet open) or a future schema rename; creating
    /// the full-schema table there would hand the GUI a `user_version=0` DB
    /// whose migration then fails on "duplicate column".
    #[test]
    fn save_gui_history_entry_refuses_to_create_table_in_foreign_db() {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        let db_path = data_dir.path().join("history.db");
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute_batch(
            "CREATE TABLE someone_elses_table (id INTEGER PRIMARY KEY); \
             INSERT INTO someone_elses_table (id) VALUES (7);",
        )
        .expect("seed foreign db");
        drop(conn);
        let before = std::fs::read(&db_path).expect("read db before");

        let err = save_gui_history_entry(data_dir.path(), "voxix-1.wav", "x", None, None)
            .expect_err("foreign db must be refused");

        // The error names the path and the owner so the daemon log line is
        // actionable, and the file is byte-for-byte what it was.
        assert!(err.contains(&db_path.display().to_string()), "{err}");
        assert!(err.contains("someone_elses_table"), "{err}");
        assert_eq!(std::fs::read(&db_path).expect("read db after"), before);

        let conn = Connection::open(&db_path).expect("open db");
        let has_table: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' \
                 AND name='transcription_history'",
                [],
                |r| r.get(0),
            )
            .expect("probe");
        assert!(!has_table, "daemon created the table it does not own");
    }

    /// B1 (a): the legacy refusal must not "fix" the schema on the way out.
    /// The daemon leaves a pre-`client_icon` GUI database exactly as found so
    /// the GUI's own migration can still bring it up.
    #[test]
    fn save_gui_history_entry_does_not_migrate_legacy_schema() {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        let db_path = data_dir.path().join("history.db");
        let conn = Connection::open(&db_path).expect("open db");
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
                client_label TEXT
            );",
        )
        .expect("create legacy schema");
        drop(conn);
        let columns_before = table_columns(&db_path);

        let err = save_gui_history_entry(data_dir.path(), "voxix-1.wav", "", None, None)
            .expect_err("legacy schema must be refused");
        assert!(err.contains("missing column `client_icon`"), "{err}");

        // Invariant: no ALTER was run; the schema is what the GUI left.
        assert_eq!(table_columns(&db_path), columns_before);
    }

    fn table_columns(db_path: &Path) -> Vec<String> {
        let conn = Connection::open(db_path).expect("open db");
        let mut stmt = conn
            .prepare("PRAGMA table_info(transcription_history)")
            .expect("pragma");
        stmt.query_map([], |row| row.get::<_, String>(1))
            .expect("columns")
            .map(|r| r.expect("column name"))
            .collect()
    }
}
