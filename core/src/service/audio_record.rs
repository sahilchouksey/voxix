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
        // Create the table AND stamp it with the `user_version` whose schema
        // this DDL is (the pre-index version). Without the stamp the DB sits
        // at `user_version=0` and the GUI's migration 2 (`ALTER TABLE … ADD
        // COLUMN post_processed_text`) fails on "duplicate column name" — a
        // fatal dialog on every launch of a daemon-first install, with the
        // SDK rows unreachable (crawler D2 / P5). Stamped, the GUI's M1 is a
        // no-op, M2–M7 are already satisfied, and M8/M9 are the only steps
        // that do anything. One batch so a table can never exist unstamped.
        conn.execute_batch(&format!(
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
            );
            PRAGMA user_version = {};",
            crate::managers::history::UNIQUE_FILE_NAME_VERSION - 1
        ))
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
    let insert_sql = format!(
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
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10){conflict}",
        // H2: against the GUI's unique `file_name` index (migration 9) a
        // plain INSERT is rejected and the caller never learns its history
        // row was not written. `ON CONFLICT(file_name) DO NOTHING` turns
        // that into the same idempotent write the GUI's `insert_or_get_id`
        // performs. The clause is only valid once the index EXISTS — on a
        // pre-v9 (daemon-first) DB SQLite rejects the conflict target at
        // prepare time ("does not match any PRIMARY KEY or UNIQUE
        // constraint") — so it is appended only when the index is present.
        conflict = if has_file_name_index(&conn)? {
            " ON CONFLICT(file_name) DO NOTHING"
        } else {
            ""
        }
    );
    let inserted = conn
        .execute(
            &insert_sql,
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
    if inserted == 0 {
        // The DO NOTHING arm fired: a row already exists for this
        // recording. Resolve its id explicitly so the caller can address
        // it (the GUI's row is left byte-for-byte unchanged).
        return conn
            .query_row(
                "SELECT id FROM transcription_history WHERE file_name = ?1",
                params![file_name],
                |r| r.get(0),
            )
            .map_err(|e| format!("history.db conflict resolve failed: {e}"));
    }
    Ok(conn.last_insert_rowid())
}

/// Whether the GUI's unique `file_name` index (migration 9,
/// `transcription_history_file_name_uq`) exists in this DB.
fn has_file_name_index(conn: &Connection) -> Result<bool, String> {
    conn.query_row(
        "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'index'
         AND name = 'transcription_history_file_name_uq'",
        [],
        |r| r.get(0),
    )
    .map_err(|e| format!("cannot read history.db schema: {e}"))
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

    /// Crawler D2 / P5: a table the daemon creates from scratch carries the
    /// `user_version` whose schema that DDL is, so the GUI's migration
    /// chain runs to latest instead of failing on "duplicate column".
    #[test]
    fn daemon_created_table_is_stamped_with_the_pre_index_version() {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        save_gui_history_entry(data_dir.path(), "voxix-1.wav", "", None, None)
            .expect("daemon writes into a fresh db");
        let conn = Connection::open(data_dir.path().join("history.db")).expect("open db");
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(
            version,
            crate::managers::history::UNIQUE_FILE_NAME_VERSION - 1
        );
        // And the chain the GUI runs really does land at latest.
        let mut conn = conn;
        rusqlite_migration::Migrations::new(crate::managers::history::MIGRATIONS.to_vec())
            .to_latest(&mut conn)
            .expect("GUI migration must succeed on a daemon-created DB");
    }

    /// BUG3 review H2: against the GUI's unique index the daemon's INSERT
    /// must not be silently rejected. A same-name write resolves to the
    /// existing row's id and leaves that row byte-for-byte unchanged.
    #[test]
    fn insert_against_the_unique_index_resolves_the_existing_row() {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        let first =
            save_gui_history_entry(data_dir.path(), "voxix-1.wav", "user's row", None, None)
                .expect("first");
        let db = data_dir.path().join("history.db");
        // Bring the DB to the GUI's latest (unique index in place).
        let mut conn = Connection::open(&db).expect("open db");
        rusqlite_migration::Migrations::new(crate::managers::history::MIGRATIONS.to_vec())
            .to_latest(&mut conn)
            .expect("migrate");
        drop(conn);

        // THE DEFECT: this was a ConstraintViolation, logged, id lost.
        let again =
            save_gui_history_entry(data_dir.path(), "voxix-1.wav", "daemon dup", None, None)
                .expect("a same-name write must not fail against the index");

        assert_eq!(
            again, first,
            "the caller gets the id of the row that exists"
        );
        let conn = Connection::open(&db).expect("open db");
        let rows: Vec<(i64, String)> = conn
            .prepare("SELECT id, transcription_text FROM transcription_history")
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect");
        assert_eq!(
            rows,
            vec![(first, "user's row".to_string())],
            "exactly one row, and it is still the user's"
        );
    }

    /// H2 on a pre-index (daemon-first) DB: no conflict target is valid
    /// there, so the plain INSERT path must still run — the two writes
    /// land as two rows until the GUI's migration 9 collapses them.
    #[test]
    fn insert_on_a_pre_index_db_uses_the_plain_path() {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        let first =
            save_gui_history_entry(data_dir.path(), "voxix-1.wav", "", None, None).expect("first");
        let second = save_gui_history_entry(data_dir.path(), "voxix-1.wav", "dup", None, None)
            .expect("pre-index DB has no constraint to conflict with");
        assert_eq!((first, second), (1, 2));
    }
}
