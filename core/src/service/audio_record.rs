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
/// Defensive schema check first: `CREATE TABLE IF NOT EXISTS` matching the live
/// schema, then `PRAGMA table_info` must contain every expected column — if it
/// doesn't, the insert is skipped rather than writing garbage into a DB whose
/// schema drifted. Returns the new row's `id` so the service can report it to
/// the caller in the job status.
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
    // WAL + busy_timeout: tolerate WAL contention with the running GUI.
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;")
        .map_err(|e| format!("cannot configure {} pragmas: {e}", db_path.display()))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS transcription_history (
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
    .map_err(|e| format!("cannot ensure transcription_history schema: {e}"))?;

    let mut stmt = conn
        .prepare("PRAGMA table_info(transcription_history)")
        .map_err(|e| format!("cannot read history.db schema: {e}"))?;
    let columns: std::collections::HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| format!("cannot read history.db schema: {e}"))?
        .filter_map(|r| r.ok())
        .collect();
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
}
