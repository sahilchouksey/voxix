use anyhow::{anyhow, Result};
use chrono::{DateTime, Local, Utc};
use log::{debug, error, info};
use rusqlite::{params, Connection, OptionalExtension};
use rusqlite_migration::{Migrations, M};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::fs;
use std::path::PathBuf;
use tauri::AppHandle;
use tauri_specta::Event;

/// Database migrations for transcription history.
/// Each migration is applied in order. The library tracks which migrations
/// have been applied using SQLite's user_version pragma.
///
/// Note: For users upgrading from tauri-plugin-sql, migrate_from_tauri_plugin_sql()
/// converts the old _sqlx_migrations table tracking to the user_version pragma,
/// ensuring migrations don't re-run on existing databases.
pub(crate) static MIGRATIONS: &[M] = &[
    M::up(
        "CREATE TABLE IF NOT EXISTS transcription_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_name TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            saved BOOLEAN NOT NULL DEFAULT 0,
            title TEXT NOT NULL,
            transcription_text TEXT NOT NULL
        );",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_processed_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_prompt TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_requested BOOLEAN NOT NULL DEFAULT 0;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN client_label TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN client_icon TEXT;"),
    M::up(
        "CREATE TABLE IF NOT EXISTS client_icons (
            label TEXT PRIMARY KEY,
            icon TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );",
    ),
    // GUI recordings are not "another client": drop the old self-label so the
    // History page shows no chip for them (same rule applies to new entries).
    M::up(
        "UPDATE transcription_history
         SET client_label = NULL, client_icon = NULL
         WHERE client_label LIKE 'voxix-gui%';",
    ),
    // BUG3: one row per recording (I1). Historically two processes wrote a
    // failure row for the same recording (the GUI and the service), so the
    // table now forbids a second row per file_name. Any same-name duplicates
    // are collapsed by `dedupe_failed_duplicates` before this runs.
    M::up(
        "CREATE UNIQUE INDEX IF NOT EXISTS transcription_history_file_name_uq
         ON transcription_history(file_name);",
    ),
];

/// `user_version` at which the one-row-per-recording index landed. Legacy
/// duplicate rows must be collapsed before a DB reaches this version.
/// `pub(crate)`: the daemon stamps `UNIQUE_FILE_NAME_VERSION - 1` on the
/// table it creates (`service::audio_record`), so the GUI's migration 9 is
/// the only step left to run on a daemon-first install (crawler D2).
pub(crate) const UNIQUE_FILE_NAME_VERSION: i32 = 9;

/// One history row as the pre-migration dedupe sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DedupeRow {
    pub id: i64,
    pub file_name: String,
    /// Empty for a failed transcription.
    pub transcription_text: String,
}

/// What the pre-migration dedupe did. `removed` is `(id, file_name)` per
/// deleted row (for the UI event); `orphan_wavs` are files no surviving row
/// references, to be unlinked only AFTER migration 9 has committed.
#[derive(Debug, Default)]
pub(crate) struct DedupeOutcome {
    pub removed: Vec<(i64, String)>,
    pub orphan_wavs: Vec<PathBuf>,
}

/// A history row whose transcription failed (`transcription_text = ''`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FailedRow {
    pub id: i64,
    pub file_name: String,
}

/// Identity of a recording by content: byte length + sha256 of the first
/// 4 KiB. Two failed rows with the same fingerprint are the same recording.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WavFingerprint {
    pub len: u64,
    pub head: [u8; 32],
}

/// `true` for the service's same-second collision rename
/// (`voxix-<secs>-<nanos>.wav`). Such a name can only have been written by
/// the service: the GUI names recordings `voxix-<secs>.wav` and never
/// appends a suffix.
pub(crate) fn has_nano_suffix(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("voxix-") else {
        return false;
    };
    let Some((secs, nanos)) = rest.strip_suffix(".wav").and_then(|s| s.rsplit_once('-')) else {
        return false;
    };
    !secs.is_empty()
        && !nanos.is_empty()
        && secs.bytes().all(|b| b.is_ascii_digit())
        && nanos.bytes().all(|b| b.is_ascii_digit())
}

/// Fingerprint a WAV file by content. `None` when it cannot be read (the
/// row then keeps its own group and is never deleted).
pub(crate) fn fingerprint_wav(path: &std::path::Path) -> Option<WavFingerprint> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut head = [0u8; 4096];
    let mut filled = 0usize;
    while filled < head.len() {
        let n = file.read(&mut head[filled..]).ok()?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    use sha2::{Digest, Sha256};
    Some(WavFingerprint {
        len,
        head: Sha256::digest(&head[..filled]).into(),
    })
}

/// Rows to delete so at most one *failed* row remains per recording (I1).
///
/// `rows` are the failed rows ordered by id ASC; `fp` resolves a row's
/// `file_name` to its recording's fingerprint (`None` = unreadable, left
/// alone). Pure: no I/O, so the rule is unit-testable against the exact DB
/// shape the bug produced.
///
/// Rule, per fingerprint group of size > 1: keep the first row (lowest id)
/// whose `file_name` has NO nano-suffix — that is the GUI's row, the one the
/// History tab's Retry-able card points at; if the group has no such row,
/// keep the lowest id. Every other row in the group is deleted.
pub(crate) fn duplicate_failed_rows(
    rows: &[FailedRow],
    fp: &dyn Fn(&str) -> Option<WavFingerprint>,
) -> Vec<i64> {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<WavFingerprint, Vec<&FailedRow>> = BTreeMap::new();
    for row in rows {
        if let Some(key) = fp(&row.file_name) {
            groups.entry(key).or_default().push(row);
        }
    }

    let mut delete = Vec::new();
    for (_, group) in groups {
        if group.len() < 2 {
            continue;
        }
        let keeper = group
            .iter()
            .find(|r| !has_nano_suffix(&r.file_name))
            .or_else(|| group.first())
            .expect("group is non-empty");
        delete.extend(group.iter().filter(|r| *r != keeper).map(|r| r.id));
    }
    delete.sort_unstable();
    delete
}

/// Rows to delete so at most ONE row remains per `file_name` — the widened
/// pre-index collapse (BUG3 review B1 / crawler D1). The unique index
/// rejects ANY same-name pair, but the fingerprint pass only ever looks at
/// failed rows with distinct nano-suffixed names, so three shapes slipped
/// past it and made `CREATE UNIQUE INDEX` fail on every launch.
///
/// Pure, and deliberately independent of the WAV on disk: two rows with one
/// `file_name` share one file by construction, so no file is ever removed
/// for this collapse. `rows` are ordered by id ASC.
///
/// Rule, per name held by more than one row: keep the first (lowest id)
/// row with a NON-EMPTY `transcription_text` — a transcript is the only
/// user data a row can hold, and it must never be the row that goes; if no
/// row has one, keep the lowest id.
pub(crate) fn same_name_duplicate_rows(rows: &[DedupeRow]) -> Vec<i64> {
    use std::collections::BTreeMap;
    let mut by_name: BTreeMap<&str, Vec<&DedupeRow>> = BTreeMap::new();
    for row in rows {
        by_name.entry(row.file_name.as_str()).or_default().push(row);
    }

    let mut delete = Vec::new();
    for (_, group) in by_name {
        if group.len() < 2 {
            continue;
        }
        let keeper = group
            .iter()
            .find(|r| !r.transcription_text.is_empty())
            .or_else(|| group.first())
            .expect("group is non-empty");
        delete.extend(group.iter().filter(|r| *r != keeper).map(|r| r.id));
    }
    delete.sort_unstable();
    delete
}

/// History columns with the user-assigned client icon override applied.
///
/// A label-level override lives in `client_icons` and wins over the icon the
/// sending client attached to an individual entry. This lets the History UI
/// assign one icon (emoji, text, image URL or data URI) to every entry coming
/// from the same platform/device label.
const HISTORY_COLUMNS: &str = "id, file_name, timestamp, saved, title, transcription_text, \
    post_processed_text, post_process_prompt, post_process_requested, client_label, \
    COALESCE((SELECT icon FROM client_icons WHERE label = transcription_history.client_label), client_icon) AS client_icon";

/// Upper bound for a user-assigned client icon (text, emoji, URL or data URI).
const MAX_CLIENT_ICON_CHARS: usize = 262_144;

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct PaginatedHistory {
    pub entries: Vec<HistoryEntry>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
#[serde(tag = "action")]
pub enum HistoryUpdatePayload {
    #[serde(rename = "added")]
    Added { entry: HistoryEntry },
    #[serde(rename = "updated")]
    Updated { entry: HistoryEntry },
    #[serde(rename = "deleted")]
    Deleted { id: i64 },
    #[serde(rename = "toggled")]
    Toggled { id: i64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct HistoryEntry {
    pub id: i64,
    pub file_name: String,
    pub timestamp: i64,
    pub saved: bool,
    pub title: String,
    pub transcription_text: String,
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
    pub post_process_requested: bool,
    pub client_label: Option<String>,
    pub client_icon: Option<String>,
}

pub struct HistoryManager {
    app_handle: AppHandle,
    recordings_dir: PathBuf,
    db_path: PathBuf,
}

impl HistoryManager {
    pub fn new(app_handle: &AppHandle) -> Result<Self> {
        // Create recordings directory in app data dir
        let app_data_dir = crate::portable::app_data_dir(app_handle)?;
        let recordings_dir = app_data_dir.join("recordings");
        let db_path = app_data_dir.join("history.db");

        // Ensure recordings directory exists
        if !recordings_dir.exists() {
            fs::create_dir_all(&recordings_dir)?;
            debug!("Created recordings directory: {:?}", recordings_dir);
        }

        let manager = Self {
            app_handle: app_handle.clone(),
            recordings_dir,
            db_path,
        };

        // Initialize database and run migrations synchronously
        manager.init_database()?;

        Ok(manager)
    }

    fn init_database(&self) -> Result<()> {
        info!("Initializing database at {:?}", self.db_path);

        let mut conn = Connection::open(&self.db_path)?;

        // Handle migration from tauri-plugin-sql to rusqlite_migration
        // tauri-plugin-sql used _sqlx_migrations table, rusqlite_migration uses user_version pragma
        self.migrate_from_tauri_plugin_sql(&conn)?;

        // Create migrations object and run to latest version
        let migrations = Migrations::new(MIGRATIONS.to_vec());

        // Validate migrations in debug builds
        #[cfg(debug_assertions)]
        migrations.validate().expect("Invalid migrations");

        // Get current version before migration
        let version_before: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        debug!("Database version before migration: {}", version_before);

        // BUG3: collapse the legacy duplicate failure rows BEFORE the unique
        // file_name index can be created — a DB that still holds two rows for
        // one recording would otherwise fail to migrate (and the GUI would
        // not start). One-time: once no duplicates remain this is a
        // single table scan that changes nothing.
        let mut orphan_wavs: Vec<PathBuf> = Vec::new();
        if version_before < UNIQUE_FILE_NAME_VERSION {
            let outcome = Self::dedupe_failed_duplicates(&conn, &self.recordings_dir)?;
            // Unlinked only after migration 9 has committed, so a failed
            // migration can never leave the DB at v8 with its files gone
            // (BUG3 review B1(c)).
            orphan_wavs = outcome.orphan_wavs;
            for (id, file_name) in &outcome.removed {
                info!(
                    "Removed duplicate history row {} ({}) for an existing recording",
                    id, file_name
                );
                if let Err(e) = (HistoryUpdatePayload::Deleted { id: *id }).emit(&self.app_handle) {
                    error!("Failed to emit history-updated event: {}", e);
                }
            }
            if !outcome.removed.is_empty() {
                info!("Collapsed {} duplicate history rows", outcome.removed.len());
            }
        }

        // Apply any pending migrations
        migrations.to_latest(&mut conn)?;

        // Migration 9 committed: the collapsed rows can no longer come
        // back, so their orphan WAVs are safe to remove. A stray file is
        // cleaned by the next retention sweep and must not block startup.
        for path in &orphan_wavs {
            if path.exists() {
                if let Err(e) = fs::remove_file(path) {
                    error!("Failed to delete duplicate WAV {}: {}", path.display(), e);
                }
            }
        }

        // Get version after migration
        let version_after: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if version_after > version_before {
            info!(
                "Database migrated from version {} to {}",
                version_before, version_after
            );
        } else {
            debug!("Database already at latest version {}", version_after);
        }

        Ok(())
    }

    /// Collapse legacy duplicate rows so migration 9's unique `file_name`
    /// index can be built (BUG3; see `duplicate_failed_rows` and
    /// `same_name_duplicate_rows` for the two rules). Returns `(id,
    /// file_name)` per removed row so the caller can notify the UI. No-op
    /// when the table does not exist yet (fresh install) or holds no
    /// duplicates.
    ///
    /// Two passes, in this order:
    ///
    /// 1. **Same-name sweep** — EVERY `file_name` held by more than one row,
    ///    whatever the rows hold and whether or not the WAV exists. This is
    ///    what makes the index unconditionally buildable (BUG3 review B1,
    ///    crawler D1: the old nano-GLOB guard let "both failed, plain
    ///    names", "failed + successful" and "WAV missing" slip through).
    ///    Never removes a file: same-name rows share one recording.
    /// 2. **Fingerprint pass** — failed rows with DISTINCT names whose WAVs
    ///    are byte-identical (the service's nano-suffixed copy of the GUI's
    ///    row). Content-aware keep-preference lives here, and only here.
    ///
    /// Every `DELETE` runs in ONE transaction. Orphan WAVs are NOT unlinked
    /// here: they are returned so the caller can remove them only after
    /// migration 9 has committed (BUG3 review B1(c)/crawler D4). A failure
    /// mid-way leaves the DB exactly as it was and nothing on disk is
    /// touched.
    fn dedupe_failed_duplicates(
        conn: &Connection,
        recordings_dir: &std::path::Path,
    ) -> Result<DedupeOutcome> {
        let table_exists: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='transcription_history'",
            [],
            |row| row.get(0),
        )?;
        if !table_exists {
            return Ok(DedupeOutcome::default());
        }

        // ---- Pass 1: same-name sweep (no WAV dependency). ---------------
        let all_rows: Vec<DedupeRow> = {
            let mut stmt = conn.prepare(
                "SELECT id, file_name, transcription_text FROM transcription_history ORDER BY id ASC",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(DedupeRow {
                        id: row.get(0)?,
                        file_name: row.get(1)?,
                        transcription_text: row.get(2)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };
        let same_name_delete = same_name_duplicate_rows(&all_rows);
        let same_name_ids: std::collections::HashSet<i64> =
            same_name_delete.iter().copied().collect();

        // ---- Pass 2: fingerprint pass over the failed rows that survive. --
        // Only worth its I/O when a failed row exists at all; the old guard
        // keyed on the service's nano-suffix GLOB, which is exactly the
        // signature the three B1 shapes lack.
        let failed_rows: Vec<FailedRow> = all_rows
            .iter()
            .filter(|r| r.transcription_text.is_empty() && !same_name_ids.contains(&r.id))
            .map(|r| FailedRow {
                id: r.id,
                file_name: r.file_name.clone(),
            })
            .collect();
        let (fingerprint_delete, kept_files) = if failed_rows.is_empty() {
            (
                std::collections::HashSet::new(),
                std::collections::HashSet::new(),
            )
        } else {
            let fp = |name: &str| fingerprint_wav(&recordings_dir.join(name));
            let fingerprint_delete: std::collections::HashSet<i64> =
                duplicate_failed_rows(&failed_rows, &fp)
                    .into_iter()
                    .collect();
            // Every surviving row's name — across ALL rows, not just the
            // failed ones (BUG3 review M2): a successful row may reference
            // the same file, and its audio must never be unlinked.
            let kept_files: std::collections::HashSet<String> = all_rows
                .iter()
                .filter(|r| !fingerprint_delete.contains(&r.id) && !same_name_ids.contains(&r.id))
                .map(|r| r.file_name.clone())
                .collect();
            (fingerprint_delete, kept_files)
        };

        // ---- Apply: one transaction for every DELETE. --------------------
        let mut removed: Vec<(i64, String, bool)> = Vec::new();
        // `(id, file_name, is_fingerprint_pass)`: only fingerprint-pass
        // removals may unlink a file; same-name removals never do.
        for row in &all_rows {
            if same_name_ids.contains(&row.id) {
                removed.push((row.id, row.file_name.clone(), false));
            } else if fingerprint_delete.contains(&row.id) {
                removed.push((row.id, row.file_name.clone(), true));
            }
        }
        if removed.is_empty() {
            return Ok(DedupeOutcome::default());
        }

        let tx = conn.unchecked_transaction()?;
        for (id, _, _) in &removed {
            tx.execute(
                "DELETE FROM transcription_history WHERE id = ?1",
                params![id],
            )?;
        }
        tx.commit()?;

        let mut result = Vec::with_capacity(removed.len());
        let mut orphans = Vec::new();
        for (id, file_name, is_fingerprint_pass) in removed {
            if is_fingerprint_pass && !kept_files.contains(&file_name) {
                orphans.push(recordings_dir.join(&file_name));
            }
            result.push((id, file_name));
        }
        Ok(DedupeOutcome {
            removed: result,
            orphan_wavs: orphans,
        })
    }

    /// Migrate from tauri-plugin-sql's migration tracking to rusqlite_migration's.
    /// tauri-plugin-sql used a _sqlx_migrations table, while rusqlite_migration uses
    /// SQLite's user_version pragma. This function checks if the old system was in use
    /// and sets the user_version accordingly so migrations don't re-run.
    fn migrate_from_tauri_plugin_sql(&self, conn: &Connection) -> Result<()> {
        // Check if the old _sqlx_migrations table exists
        let has_sqlx_migrations: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);

        if !has_sqlx_migrations {
            return Ok(());
        }

        // Check current user_version
        let current_version: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if current_version > 0 {
            // Already migrated to rusqlite_migration system
            return Ok(());
        }

        // Get the highest version from the old migrations table
        let old_version: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        if old_version > 0 {
            info!(
                "Migrating from tauri-plugin-sql (version {}) to rusqlite_migration",
                old_version
            );

            // Set user_version to match the old migration state
            conn.pragma_update(None, "user_version", old_version)?;

            // Optionally drop the old migrations table (keeping it doesn't hurt)
            // conn.execute("DROP TABLE IF EXISTS _sqlx_migrations", [])?;

            info!(
                "Migration tracking converted: user_version set to {}",
                old_version
            );
        }

        Ok(())
    }

    fn get_connection(&self) -> Result<Connection> {
        Ok(Connection::open(&self.db_path)?)
    }

    fn map_history_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
        Ok(HistoryEntry {
            id: row.get("id")?,
            file_name: row.get("file_name")?,
            timestamp: row.get("timestamp")?,
            saved: row.get("saved")?,
            title: row.get("title")?,
            transcription_text: row.get("transcription_text")?,
            post_processed_text: row.get("post_processed_text")?,
            post_process_prompt: row.get("post_process_prompt")?,
            post_process_requested: row.get("post_process_requested")?,
            client_label: row.get("client_label")?,
            client_icon: row.get("client_icon")?,
        })
    }

    pub fn recordings_dir(&self) -> &std::path::Path {
        &self.recordings_dir
    }

    /// Save a new history entry to the database.
    /// The WAV file should already have been written to the recordings directory.
    /// Idempotent on `file_name`: if a row already exists for the recording it
    /// is returned unchanged instead of inserting a second one (I1).
    pub fn save_entry(
        &self,
        file_name: String,
        transcription_text: String,
        post_process_requested: bool,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        client_label: Option<String>,
        client_icon: Option<String>,
    ) -> Result<HistoryEntry> {
        let timestamp = Utc::now().timestamp();
        let title = self.format_timestamp_title(timestamp);

        let conn = self.get_connection()?;
        let id = Self::insert_or_get_id(
            &conn,
            &file_name,
            timestamp,
            &title,
            &transcription_text,
            post_processed_text.as_deref(),
            post_process_prompt.as_deref(),
            post_process_requested,
            client_label.as_deref(),
            client_icon.as_deref(),
        )?;

        let entry = HistoryEntry {
            id,
            file_name,
            timestamp,
            saved: false,
            title,
            transcription_text,
            post_processed_text,
            post_process_prompt,
            post_process_requested,
            client_label,
            client_icon,
        };

        debug!("Saved history entry with id {}", entry.id);

        self.cleanup_old_entries()?;

        // Emit typed event for real-time frontend updates
        if let Err(e) = (HistoryUpdatePayload::Added {
            entry: entry.clone(),
        })
        .emit(&self.app_handle)
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(entry)
    }

    /// Insert a history row, or return the existing row's id when one already
    /// exists for `file_name`. `ON CONFLICT DO NOTHING` needs the unique
    /// index on `file_name` (migration 9) and leaves `last_insert_rowid()`
    /// at the previous insert's id, so the id is resolved explicitly when
    /// `changes() == 0`.
    fn insert_or_get_id(
        conn: &Connection,
        file_name: &str,
        timestamp: i64,
        title: &str,
        transcription_text: &str,
        post_processed_text: Option<&str>,
        post_process_prompt: Option<&str>,
        post_process_requested: bool,
        client_label: Option<&str>,
        client_icon: Option<&str>,
    ) -> rusqlite::Result<i64> {
        let inserted = conn.execute(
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
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ON CONFLICT(file_name) DO NOTHING",
            params![
                file_name,
                timestamp,
                false,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                post_process_requested,
                client_label,
                client_icon,
            ],
        )?;
        if inserted == 0 {
            return conn.query_row(
                "SELECT id FROM transcription_history WHERE file_name = ?1",
                params![file_name],
                |r| r.get(0),
            );
        }
        Ok(conn.last_insert_rowid())
    }

    /// Assign (or clear) the icon shown for every history entry that comes
    /// from the given client label.
    ///
    /// The mapping is stored separately from the entries so it also applies to
    /// future recordings from the same platform or device. Passing `None` (or
    /// an empty string) removes the override, falling back to whatever icon the
    /// client attached to each entry.
    pub fn set_client_icon(&self, label: &str, icon: Option<&str>) -> Result<()> {
        let label = label.trim();
        if label.is_empty() {
            return Err(anyhow!("client label is empty"));
        }
        if label.chars().count() > 128 {
            return Err(anyhow!("client label is too long"));
        }

        let conn = self.get_connection()?;
        let icon = icon.map(str::trim).filter(|value| !value.is_empty());

        match icon {
            Some(icon) => {
                let icon: String = icon.chars().take(MAX_CLIENT_ICON_CHARS).collect();
                conn.execute(
                    "INSERT INTO client_icons (label, icon, updated_at)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(label) DO UPDATE SET
                         icon = excluded.icon,
                         updated_at = excluded.updated_at",
                    params![label, &icon, Utc::now().timestamp()],
                )?;
                debug!("Assigned client icon for label '{label}'");
            }
            None => {
                conn.execute("DELETE FROM client_icons WHERE label = ?1", params![label])?;
                debug!("Cleared client icon for label '{label}'");
            }
        }

        Ok(())
    }

    /// Update an existing history entry with new transcription results (used by retry).
    pub fn update_transcription(
        &self,
        id: i64,
        transcription_text: String,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
    ) -> Result<HistoryEntry> {
        let conn = self.get_connection()?;
        let updated = conn.execute(
            "UPDATE transcription_history
             SET transcription_text = ?1,
                 post_processed_text = ?2,
                 post_process_prompt = ?3
             WHERE id = ?4",
            params![
                transcription_text,
                post_processed_text,
                post_process_prompt,
                id
            ],
        )?;

        if updated == 0 {
            return Err(anyhow!("History entry {} not found", id));
        }

        let sql = format!("SELECT {HISTORY_COLUMNS} FROM transcription_history WHERE id = ?1");
        let entry = conn.query_row(&sql, params![id], Self::map_history_entry)?;

        debug!("Updated transcription for history entry {}", id);

        if let Err(e) = (HistoryUpdatePayload::Updated {
            entry: entry.clone(),
        })
        .emit(&self.app_handle)
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(entry)
    }

    pub fn cleanup_old_entries(&self) -> Result<()> {
        let retention_period = crate::settings::get_recording_retention_period(&self.app_handle);

        match retention_period {
            crate::settings::RecordingRetentionPeriod::Never => {
                // Don't delete anything
                Ok(())
            }
            crate::settings::RecordingRetentionPeriod::PreserveLimit => {
                // Use the old count-based logic with history_limit
                let limit = crate::settings::get_history_limit(&self.app_handle);
                self.cleanup_by_count(limit)
            }
            _ => {
                // Use time-based logic
                self.cleanup_by_time(retention_period)
            }
        }
    }

    fn delete_entries_and_files(&self, entries: &[(i64, String)]) -> Result<usize> {
        if entries.is_empty() {
            return Ok(0);
        }

        let conn = self.get_connection()?;
        let mut deleted_count = 0;

        for (id, file_name) in entries {
            // Delete database entry
            conn.execute(
                "DELETE FROM transcription_history WHERE id = ?1",
                params![id],
            )?;

            // Delete WAV file
            let file_path = self.recordings_dir.join(file_name);
            if file_path.exists() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete WAV file {}: {}", file_name, e);
                } else {
                    debug!("Deleted old WAV file: {}", file_name);
                    deleted_count += 1;
                }
            }
        }

        Ok(deleted_count)
    }

    fn cleanup_by_count(&self, limit: i64) -> Result<()> {
        if limit < 0 {
            return Ok(());
        }
        let limit = limit as usize;
        let conn = self.get_connection()?;

        // Get all entries that are not saved, ordered by timestamp desc
        let mut stmt = conn.prepare(
            "SELECT id, file_name FROM transcription_history WHERE saved = 0 ORDER BY timestamp DESC"
        )?;

        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>("id")?, row.get::<_, String>("file_name")?))
        })?;

        let mut entries: Vec<(i64, String)> = Vec::new();
        for row in rows {
            entries.push(row?);
        }

        if entries.len() > limit {
            let entries_to_delete = &entries[limit..];
            let deleted_count = self.delete_entries_and_files(entries_to_delete)?;

            if deleted_count > 0 {
                debug!("Cleaned up {} old history entries by count", deleted_count);
            }
        }

        Ok(())
    }

    fn cleanup_by_time(
        &self,
        retention_period: crate::settings::RecordingRetentionPeriod,
    ) -> Result<()> {
        let conn = self.get_connection()?;

        // Calculate cutoff timestamp (current time minus retention period)
        let now = Utc::now().timestamp();
        let cutoff_timestamp = match retention_period {
            crate::settings::RecordingRetentionPeriod::Days3 => now - (3 * 24 * 60 * 60), // 3 days in seconds
            crate::settings::RecordingRetentionPeriod::Weeks2 => now - (2 * 7 * 24 * 60 * 60), // 2 weeks in seconds
            crate::settings::RecordingRetentionPeriod::Months3 => now - (3 * 30 * 24 * 60 * 60), // 3 months in seconds (approximate)
            _ => unreachable!("Should not reach here"),
        };

        // Get all unsaved entries older than the cutoff timestamp
        let mut stmt = conn.prepare(
            "SELECT id, file_name FROM transcription_history WHERE saved = 0 AND timestamp < ?1",
        )?;

        let rows = stmt.query_map(params![cutoff_timestamp], |row| {
            Ok((row.get::<_, i64>("id")?, row.get::<_, String>("file_name")?))
        })?;

        let mut entries_to_delete: Vec<(i64, String)> = Vec::new();
        for row in rows {
            entries_to_delete.push(row?);
        }

        let deleted_count = self.delete_entries_and_files(&entries_to_delete)?;

        if deleted_count > 0 {
            debug!(
                "Cleaned up {} old history entries based on retention period",
                deleted_count
            );
        }

        Ok(())
    }

    pub async fn get_history_entries(
        &self,
        cursor: Option<i64>,
        limit: Option<usize>,
    ) -> Result<PaginatedHistory> {
        let conn = self.get_connection()?;
        let limit = limit.map(|l| l.min(100));

        let mut entries: Vec<HistoryEntry> = match (cursor, limit) {
            (Some(cursor_id), Some(lim)) => {
                let fetch_count = (lim + 1) as i64;
                let sql = format!(
                    "SELECT {HISTORY_COLUMNS} FROM transcription_history \
                     WHERE id < ?1 ORDER BY id DESC LIMIT ?2"
                );
                let mut stmt = conn.prepare(&sql)?;
                let result = stmt
                    .query_map(params![cursor_id, fetch_count], Self::map_history_entry)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                result
            }
            (None, Some(lim)) => {
                let fetch_count = (lim + 1) as i64;
                let sql = format!(
                    "SELECT {HISTORY_COLUMNS} FROM transcription_history \
                     ORDER BY id DESC LIMIT ?1"
                );
                let mut stmt = conn.prepare(&sql)?;
                let result = stmt
                    .query_map(params![fetch_count], Self::map_history_entry)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                result
            }
            (_, None) => {
                let sql =
                    format!("SELECT {HISTORY_COLUMNS} FROM transcription_history ORDER BY id DESC");
                let mut stmt = conn.prepare(&sql)?;
                let result = stmt
                    .query_map([], Self::map_history_entry)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                result
            }
        };

        let has_more = limit.is_some_and(|lim| entries.len() > lim);
        if has_more {
            entries.pop();
        }

        Ok(PaginatedHistory { entries, has_more })
    }

    #[cfg(test)]
    fn get_latest_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let sql = format!(
            "SELECT {HISTORY_COLUMNS} FROM transcription_history \
             ORDER BY timestamp DESC LIMIT 1"
        );
        let mut stmt = conn.prepare(&sql)?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    /// Get the latest entry with non-empty transcription text.
    pub fn get_latest_completed_entry(&self) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        Self::get_latest_completed_entry_with_conn(&conn)
    }

    fn get_latest_completed_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let sql = format!(
            "SELECT {HISTORY_COLUMNS} FROM transcription_history \
             WHERE transcription_text != '' ORDER BY timestamp DESC LIMIT 1"
        );
        let mut stmt = conn.prepare(&sql)?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    pub async fn toggle_saved_status(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;

        // Get current saved status
        let current_saved: bool = conn.query_row(
            "SELECT saved FROM transcription_history WHERE id = ?1",
            params![id],
            |row| row.get("saved"),
        )?;

        let new_saved = !current_saved;

        conn.execute(
            "UPDATE transcription_history SET saved = ?1 WHERE id = ?2",
            params![new_saved, id],
        )?;

        debug!("Toggled saved status for entry {}: {}", id, new_saved);

        // Emit history updated event
        if let Err(e) = (HistoryUpdatePayload::Toggled { id }).emit(&self.app_handle) {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    pub fn get_audio_file_path(&self, file_name: &str) -> PathBuf {
        self.recordings_dir.join(file_name)
    }

    pub async fn get_entry_by_id(&self, id: i64) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        let sql = format!("SELECT {HISTORY_COLUMNS} FROM transcription_history WHERE id = ?1");
        let mut stmt = conn.prepare(&sql)?;

        let entry = stmt.query_row([id], Self::map_history_entry).optional()?;

        Ok(entry)
    }

    pub fn delete_all_entries(&self) -> Result<usize> {
        let conn = self.get_connection()?;
        let mut stmt = conn.prepare("SELECT id, file_name FROM transcription_history")?;
        let entries: Vec<(i64, String)> = stmt
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        self.delete_entries_and_files(&entries)
    }

    pub async fn delete_entry(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;

        // Get the entry to find the file name
        if let Some(entry) = self.get_entry_by_id(id).await? {
            // Delete the audio file first
            let file_path = self.get_audio_file_path(&entry.file_name);
            if file_path.exists() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete audio file {}: {}", entry.file_name, e);
                    // Continue with database deletion even if file deletion fails
                }
            }
        }

        // Delete from database
        conn.execute(
            "DELETE FROM transcription_history WHERE id = ?1",
            params![id],
        )?;

        debug!("Deleted history entry with id: {}", id);

        // Emit history updated event
        if let Err(e) = (HistoryUpdatePayload::Deleted { id }).emit(&self.app_handle) {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    fn format_timestamp_title(&self, timestamp: i64) -> String {
        if let Some(utc_datetime) = DateTime::from_timestamp(timestamp, 0) {
            // Convert UTC to local timezone
            let local_datetime = utc_datetime.with_timezone(&Local);
            local_datetime.format("%B %e, %Y - %l:%M%p").to_string()
        } else {
            format!("Recording {}", timestamp)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection};

    fn setup_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("open in-memory db");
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
            );
            CREATE TABLE client_icons (
                label TEXT PRIMARY KEY,
                icon TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
        .expect("create history tables");
        conn
    }

    fn insert_entry(conn: &Connection, timestamp: i64, text: &str, post_processed: Option<&str>) {
        insert_entry_with_client(conn, timestamp, text, post_processed, None, None);
    }

    fn insert_entry_with_client(
        conn: &Connection,
        timestamp: i64,
        text: &str,
        post_processed: Option<&str>,
        client_label: Option<&str>,
        client_icon: Option<&str>,
    ) {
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
                format!("voxix-{}.wav", timestamp),
                timestamp,
                false,
                format!("Recording {}", timestamp),
                text,
                post_processed,
                Option::<String>::None,
                false,
                client_label,
                client_icon,
            ],
        )
        .expect("insert history entry");
    }

    #[test]
    fn client_icon_override_wins_over_entry_icon() {
        let conn = setup_conn();
        conn.execute(
            "INSERT INTO client_icons (label, icon, updated_at) VALUES (?1, ?2, ?3)",
            params!["voxix-gui (linux)", "🖥", 0],
        )
        .expect("insert client icon override");
        insert_entry_with_client(
            &conn,
            100,
            "hello",
            None,
            Some("voxix-gui (linux)"),
            Some("🎙"),
        );

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.client_icon.as_deref(), Some("🖥"));
    }

    #[test]
    fn client_icon_falls_back_to_entry_icon_without_override() {
        let conn = setup_conn();
        insert_entry_with_client(
            &conn,
            100,
            "hello",
            None,
            Some("voxix-gui (linux)"),
            Some("🎙"),
        );

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.client_icon.as_deref(), Some("🎙"));
    }

    #[test]
    fn get_latest_entry_returns_none_when_empty() {
        let conn = setup_conn();
        let entry = HistoryManager::get_latest_entry_with_conn(&conn).expect("fetch latest entry");
        assert!(entry.is_none());
    }

    #[test]
    fn get_latest_entry_returns_newest_entry() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "first", None);
        insert_entry(&conn, 200, "second", Some("processed"));

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.timestamp, 200);
        assert_eq!(entry.transcription_text, "second");
        assert_eq!(entry.post_processed_text.as_deref(), Some("processed"));
    }

    #[test]
    fn get_latest_completed_entry_skips_empty_entries() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "completed", None);
        insert_entry(&conn, 200, "", None);

        let entry = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .expect("fetch latest completed entry")
            .expect("completed entry exists");

        assert_eq!(entry.timestamp, 100);
        assert_eq!(entry.transcription_text, "completed");
    }

    // -----------------------------------------------------------------
    // BUG3: one row per recording.
    // -----------------------------------------------------------------

    fn fp(tag: u8) -> Option<WavFingerprint> {
        Some(WavFingerprint {
            len: 1575404,
            head: [tag; 32],
        })
    }

    fn rows(spec: &[(i64, &str)]) -> Vec<FailedRow> {
        spec.iter()
            .map(|(id, name)| FailedRow {
                id: *id,
                file_name: name.to_string(),
            })
            .collect()
    }

    #[test]
    fn has_nano_suffix_recognises_only_the_service_rename() {
        assert!(has_nano_suffix("voxix-1796204325-321873074.wav"));
        assert!(!has_nano_suffix("voxix-1796204325.wav"));
        assert!(!has_nano_suffix("voxix--.wav"));
        assert!(!has_nano_suffix("voxix-abc-def.wav"));
        assert!(!has_nano_suffix("other.wav"));
    }

    /// The user's exact DB shape: two real recordings, each with a service
    /// nano-suffixed row + a GUI row, plus one row per Retry click.
    const USER_DB: [(i64, &str); 8] = [
        (1, "voxix-1796204325-321873074.wav"),
        (2, "voxix-1796204325.wav"),
        (3, "voxix-1796204437.wav"),
        (4, "voxix-1796204438.wav"),
        (5, "voxix-1796204439.wav"),
        (6, "voxix-1796204485-565437740.wav"),
        (7, "voxix-1796204485.wav"),
        (8, "voxix-1796205048.wav"),
    ];

    fn user_fp(name: &str) -> Option<WavFingerprint> {
        match name {
            n if has_nano_suffix(n) && n.starts_with("voxix-17962043") => fp(1),
            "voxix-1796204325.wav"
            | "voxix-1796204437.wav"
            | "voxix-1796204438.wav"
            | "voxix-1796204439.wav" => fp(1),
            n if n.starts_with("voxix-1796204485") => fp(2),
            "voxix-1796205048.wav" => fp(2),
            _ => None,
        }
    }

    #[test]
    fn duplicate_failed_rows_keeps_plain_name_over_nano_suffix() {
        // Invariant (I1): at most one failed row per recording. The keeper
        // is the GUI's plain-named row — never the service's nano-suffixed
        // one — because that is the row whose WAV the History tab replays.
        let delete = duplicate_failed_rows(&rows(&USER_DB), &user_fp);

        // Regresses if the rule ever falls back to "keep lowest id", which
        // would keep 1 and 6 (the service's rows) and delete 2 and 7.
        assert_eq!(delete, vec![1, 3, 4, 5, 6, 8]);
    }

    #[test]
    fn duplicate_failed_rows_leaves_unique_rows_untouched() {
        let input = rows(&[
            (1, "voxix-100.wav"),
            (2, "voxix-200.wav"),
            (3, "voxix-300.wav"),
        ]);
        let lookup = |name: &str| match name {
            "voxix-100.wav" => fp(1),
            "voxix-200.wav" => fp(2),
            _ => fp(3),
        };
        // Invariant: distinct recordings are never touched.
        assert!(duplicate_failed_rows(&input, &lookup).is_empty());
    }

    #[test]
    fn duplicate_failed_rows_keeps_unreadable_rows() {
        // A row whose WAV is gone cannot be fingerprinted; it must survive.
        let input = rows(&[(1, "voxix-1.wav"), (2, "voxix-2.wav")]);
        let lookup = |_: &str| None;
        assert!(duplicate_failed_rows(&input, &lookup).is_empty());
    }

    #[test]
    fn duplicate_failed_rows_keeps_lowest_id_when_every_name_is_suffixed() {
        let input = rows(&[(4, "voxix-5-1.wav"), (9, "voxix-5-2.wav")]);
        let lookup = |_: &str| fp(1);
        assert_eq!(duplicate_failed_rows(&input, &lookup), vec![9]);
    }

    fn insert_plain(conn: &Connection, file_name: &str, text: &str) -> rusqlite::Result<usize> {
        conn.execute(
            "INSERT INTO transcription_history (
                file_name, timestamp, saved, title, transcription_text,
                post_processed_text, post_process_prompt, post_process_requested,
                client_label, client_icon
            ) VALUES (?1, 1, 0, 't', ?2, NULL, NULL, 0, NULL, NULL)",
            params![file_name, text],
        )
    }

    fn count_rows(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM transcription_history", [], |r| {
            r.get(0)
        })
        .expect("count")
    }

    #[test]
    fn unique_file_name_index_rejects_second_insert() {
        // Invariant (I1) at the schema level: the unique index is what makes
        // a second row for one recording impossible, whichever code tries.
        let conn = setup_conn();
        conn.execute_batch(
            "CREATE UNIQUE INDEX transcription_history_file_name_uq
             ON transcription_history(file_name);",
        )
        .expect("create index");

        insert_plain(&conn, "voxix-1.wav", "").expect("first insert");
        let err = insert_plain(&conn, "voxix-1.wav", "")
            .expect_err("second insert must violate the unique index");
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation),
            "{err}"
        );
        assert_eq!(count_rows(&conn), 1);
    }

    #[test]
    fn insert_or_get_id_is_idempotent() {
        // Invariant: the only remaining writer (the GUI) can never trip the
        // constraint — a repeated save returns the existing row's id.
        let conn = setup_conn();
        conn.execute_batch(
            "CREATE UNIQUE INDEX transcription_history_file_name_uq
             ON transcription_history(file_name);",
        )
        .expect("create index");

        let first = HistoryManager::insert_or_get_id(
            &conn,
            "voxix-1.wav",
            100,
            "t",
            "hello",
            None,
            None,
            false,
            None,
            None,
        )
        .expect("first");
        // A different row first, so a stale last_insert_rowid() would be
        // caught if the conflict path ever returned it.
        conn.execute(
            "INSERT INTO client_icons (label, icon, updated_at) VALUES ('l', 'i', 0)",
            [],
        )
        .expect("unrelated insert");
        let second = HistoryManager::insert_or_get_id(
            &conn,
            "voxix-1.wav",
            200,
            "t",
            "hello again",
            None,
            None,
            false,
            None,
            None,
        )
        .expect("second");

        assert_eq!(first, second);
        assert_eq!(count_rows(&conn), 1);
    }

    #[test]
    fn two_failure_paths_for_one_recording_yield_one_row() {
        // The exact bug: both writers insert a failure row for the same
        // recording. With migration 9 the GUI's save succeeds and the stray
        // legacy service-style INSERT is rejected by the schema.
        let conn = setup_conn();
        conn.execute_batch(
            "CREATE UNIQUE INDEX transcription_history_file_name_uq
             ON transcription_history(file_name);",
        )
        .expect("create index");

        // (a) the GUI's failure save
        HistoryManager::insert_or_get_id(
            &conn,
            "voxix-1796204325.wav",
            1,
            "t",
            "",
            None,
            None,
            false,
            None,
            None,
        )
        .expect("gui save");
        // (b) a stray service-style plain INSERT for the same recording
        let err = insert_plain(&conn, "voxix-1796204325.wav", "")
            .expect_err("stray insert must be rejected");

        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
        assert_eq!(count_rows(&conn), 1);
    }

    #[test]
    fn dedupe_failed_duplicates_collapses_the_user_db_and_removes_orphan_wavs() {
        // End-to-end over the real DB shape: 8 failed rows, 8 WAVs (2 real
        // recordings) -> 2 rows, 2 WAVs, and the survivors are the GUI rows.
        let dir = tempfile::tempdir().expect("temp dir");
        let recordings = dir.path().join("recordings");
        std::fs::create_dir_all(&recordings).expect("recordings dir");
        let audio_a = vec![0xAAu8; 4096];
        let audio_b = vec![0xBBu8; 4096];
        for (id, name) in USER_DB {
            // ids 1-5 are recording A, 6-8 are recording B.
            let bytes = if id <= 5 { &audio_a } else { &audio_b };
            std::fs::write(recordings.join(name), bytes).expect("write wav");
        }

        let conn = setup_conn();
        for (_id, name) in USER_DB {
            insert_plain(&conn, name, "").expect("seed row");
        }

        let outcome = HistoryManager::dedupe_failed_duplicates(&conn, &recordings).expect("dedupe");
        let removed = outcome.removed;

        assert_eq!(
            removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![1, 3, 4, 5, 6, 8]
        );
        let survivors: Vec<String> = conn
            .prepare("SELECT file_name FROM transcription_history ORDER BY id")
            .expect("prepare")
            .query_map([], |r| r.get(0))
            .expect("rows")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect");
        assert_eq!(
            survivors,
            vec!["voxix-1796204325.wav", "voxix-1796204485.wav"]
        );

        // The rows are gone in the dedupe's transaction; the orphan WAVs
        // are handed back, not yet unlinked (BUG3 review B1(c): the caller
        // removes them only after migration 9 has committed).
        assert_eq!(outcome.orphan_wavs.len(), 6);
        let mut before_commit: Vec<String> = std::fs::read_dir(&recordings)
            .expect("read recordings")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        before_commit.sort();
        assert_eq!(before_commit.len(), 8, "no file is touched before commit");
        for path in &outcome.orphan_wavs {
            std::fs::remove_file(path).expect("unlink after commit");
        }

        let mut remaining: Vec<String> = std::fs::read_dir(&recordings)
            .expect("read recordings")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        remaining.sort();
        assert_eq!(
            remaining,
            vec!["voxix-1796204325.wav", "voxix-1796204485.wav"]
        );

        // Idempotent: a second pass is a no-op.
        let again = HistoryManager::dedupe_failed_duplicates(&conn, &recordings).expect("dedupe 2");
        assert!(again.removed.is_empty());
        assert!(again.orphan_wavs.is_empty());
    }

    #[test]
    fn dedupe_failed_duplicates_is_noop_without_the_table_or_without_service_rows() {
        // Fresh install: no table yet — must not error, must not create it.
        let conn = Connection::open_in_memory().expect("open");
        let dir = tempfile::tempdir().expect("temp dir");
        let removed = HistoryManager::dedupe_failed_duplicates(&conn, dir.path()).expect("noop");
        assert!(removed.removed.is_empty());
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='transcription_history'",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(tables, 0);

        // Healthy DB (only distinct GUI-named rows): untouched.
        let conn = setup_conn();
        insert_plain(&conn, "voxix-1.wav", "").expect("row");
        let removed = HistoryManager::dedupe_failed_duplicates(&conn, dir.path()).expect("noop");
        assert!(removed.removed.is_empty());
        assert_eq!(count_rows(&conn), 1);
    }

    #[test]
    fn migrations_reach_unique_index_version() {
        // Invariant: the real migration chain lands at the version the
        // pre-migration dedupe is gated on, and creates the unique index.
        let mut conn = Connection::open_in_memory().expect("open");
        Migrations::new(MIGRATIONS.to_vec())
            .to_latest(&mut conn)
            .expect("migrate");
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, UNIQUE_FILE_NAME_VERSION);
        let indexes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index'
                 AND name='transcription_history_file_name_uq'",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(indexes, 1);
        // The upsert's conflict target must name that index.
        HistoryManager::insert_or_get_id(
            &conn,
            "voxix-1.wav",
            1,
            "t",
            "",
            None,
            None,
            false,
            None,
            None,
        )
        .expect("insert under the migrated schema");
    }

    // -----------------------------------------------------------------
    // BUG3 review B1 / crawler D1: migration 9 must be buildable on EVERY
    // legacy same-`file_name` shape, not only the nano-suffixed one.
    // -----------------------------------------------------------------

    fn dedupe_rows(spec: &[(i64, &str, &str)]) -> Vec<DedupeRow> {
        spec.iter()
            .map(|(id, name, text)| DedupeRow {
                id: *id,
                file_name: name.to_string(),
                transcription_text: text.to_string(),
            })
            .collect()
    }

    /// The same-name keeper rule, pure. A transcript is the only user data
    /// a row can hold, so a row that has one always wins over a lower-id
    /// row that does not; among equals the lowest id wins.
    #[test]
    fn same_name_rule_keeps_a_transcript_over_a_lower_id() {
        let delete = same_name_duplicate_rows(&dedupe_rows(&[
            (1, "voxix-7.wav", ""),
            (2, "voxix-7.wav", "hello"),
            (3, "voxix-7.wav", "later"),
        ]));
        assert_eq!(
            delete,
            vec![1, 3],
            "the FIRST transcript-bearing row (2) is the keeper"
        );

        let delete = same_name_duplicate_rows(&dedupe_rows(&[
            (1, "voxix-7.wav", ""),
            (2, "voxix-7.wav", ""),
        ]));
        assert_eq!(
            delete,
            vec![2],
            "no transcript anywhere: keep the lowest id"
        );

        // Distinct names are never touched, even with identical content.
        let delete = same_name_duplicate_rows(&dedupe_rows(&[
            (1, "voxix-7.wav", ""),
            (2, "voxix-8.wav", ""),
        ]));
        assert!(delete.is_empty());
    }

    /// BUG3 review M2: a FAILED row's WAV must not be unlinked while a
    /// SUCCESSFUL row (outside the fingerprint pass's input) still names
    /// the same file. Two distinct names, byte-identical audio: the
    /// fingerprint pass would normally delete the nano copy, but here the
    /// successful row is what keeps its name alive.
    #[test]
    fn fingerprint_pass_never_deletes_a_wav_a_successful_row_still_uses() {
        let dir = tempfile::tempdir().expect("temp dir");
        let recordings = dir.path().join("recordings");
        std::fs::create_dir_all(&recordings).expect("recordings dir");
        let audio = vec![0xCCu8; 4096];
        std::fs::write(recordings.join("voxix-100.wav"), &audio).expect("wav");
        std::fs::write(recordings.join("voxix-100-1.wav"), &audio).expect("wav");

        let conn = setup_conn();
        insert_plain(&conn, "voxix-100.wav", "a real transcript").expect("success row");
        insert_plain(&conn, "voxix-100-1.wav", "").expect("failed nano row");

        let outcome = HistoryManager::dedupe_failed_duplicates(&conn, &recordings).expect("dedupe");
        // The failed nano row is alone in its fingerprint group (the
        // success row is not in the pass's input), so nothing is deleted
        // and — the point — no orphan is proposed.
        assert!(outcome.removed.is_empty());
        assert!(outcome.orphan_wavs.is_empty());
        assert_eq!(count_rows(&conn), 2);
    }

    /// A v0-shaped legacy table (the 6-column original) holding the given
    /// `(file_name, transcription_text)` rows, with `user_version = 0`, as
    /// an old binary leaves it. The GUI's real chain (dedupe + MIGRATIONS)
    /// is then run against it by `migrate_legacy`.
    fn legacy_db(rows: &[(&str, &str)]) -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(
            "CREATE TABLE transcription_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_name TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                saved BOOLEAN NOT NULL DEFAULT 0,
                title TEXT NOT NULL,
                transcription_text TEXT NOT NULL
            );",
        )
        .expect("legacy schema");
        for (name, text) in rows {
            conn.execute(
                "INSERT INTO transcription_history (file_name, timestamp, saved, title, transcription_text)
                 VALUES (?1, 1, 0, 't', ?2)",
                params![name, text],
            )
            .expect("seed legacy row");
        }
        conn
    }

    /// Run the GUI's startup path (pre-migration dedupe, then the real
    /// migration chain) exactly as `init_database` does, for a DB at
    /// `version_before < UNIQUE_FILE_NAME_VERSION`. Returns the dedupe's
    /// removals and the version it landed on.
    fn migrate_legacy(
        conn: &mut Connection,
        recordings_dir: &std::path::Path,
    ) -> Result<(Vec<(i64, String)>, i32)> {
        let outcome = HistoryManager::dedupe_failed_duplicates(conn, recordings_dir)?;
        Migrations::new(MIGRATIONS.to_vec()).to_latest(conn)?;
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        Ok((outcome.removed, version))
    }

    fn rows_as_names(conn: &Connection) -> Vec<(i64, String, String)> {
        conn.prepare(
            "SELECT id, file_name, transcription_text FROM transcription_history ORDER BY id",
        )
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("rows")
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("collect")
    }

    /// B1.1 — same `file_name`, BOTH rows failed, no nano-suffixed row
    /// anywhere in the DB. The nano-GLOB guard returned early; the pair
    /// survived; `CREATE UNIQUE INDEX` threw `UNIQUE constraint failed`
    /// (ext. 2067) and `user_version` stayed 8.
    #[test]
    fn same_name_both_failed_migrates_to_v9() {
        let mut conn = legacy_db(&[("voxix-7.wav", ""), ("voxix-7.wav", "")]);
        let dir = tempfile::tempdir().expect("temp dir");

        let (removed, version) =
            migrate_legacy(&mut conn, dir.path()).expect("migration 9 must build");

        // Exactly one row survives (the lowest id); nothing else touched.
        assert_eq!(
            removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(version, UNIQUE_FILE_NAME_VERSION);
        assert_eq!(rows_as_names(&conn).len(), 1);
        assert_eq!(rows_as_names(&conn)[0].0, 1);
        // No WAV is deleted for a same-name collapse: the survivor still
        // needs it. (There is none on disk here; the point is nothing is
        // attempted — the dedupe must not depend on WAV presence.)
    }

    /// B1.2 — same `file_name`, one FAILED + one SUCCESSFUL. The dedupe's
    /// `WHERE transcription_text = ''` input made the success row invisible,
    /// so the failed row was a group of one and the index creation failed.
    /// The keeper must be the row that holds a transcript.
    #[test]
    fn same_name_failed_plus_successful_migrates_to_v9_keeping_the_transcript() {
        let mut conn = legacy_db(&[("voxix-7.wav", ""), ("voxix-7.wav", "hello world")]);
        let dir = tempfile::tempdir().expect("temp dir");

        let (removed, version) =
            migrate_legacy(&mut conn, dir.path()).expect("migration 9 must build");

        assert_eq!(version, UNIQUE_FILE_NAME_VERSION);
        // THE DEFECT: the success row (id 2) must be the keeper even though
        // the failed row (id 1) has the lower id.
        assert_eq!(
            removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![1]
        );
        let survivors = rows_as_names(&conn);
        assert_eq!(survivors.len(), 1);
        assert_eq!(survivors[0].2, "hello world");
        assert_eq!(survivors[0].0, 2);
    }

    /// The inverse order (success first, failure second): the success row
    /// is also the lowest id and is kept.
    #[test]
    fn same_name_successful_plus_failed_keeps_the_lowest_id_success() {
        let mut conn = legacy_db(&[("voxix-7.wav", "hello"), ("voxix-7.wav", "")]);
        let dir = tempfile::tempdir().expect("temp dir");

        let (removed, _) = migrate_legacy(&mut conn, dir.path()).expect("migration 9 must build");
        assert_eq!(
            removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(rows_as_names(&conn)[0].0, 1);
    }

    /// B1.3 — same `file_name`, WAV missing (user pruned `recordings/`).
    /// `fingerprint_wav` → `None` → rows excluded from grouping → index
    /// creation failed. The same-name sweep must not look at the WAV at all.
    #[test]
    fn same_name_missing_wav_migrates_to_v9() {
        let mut conn = legacy_db(&[("voxix-7.wav", ""), ("voxix-7.wav", "")]);
        // recordings dir exists but holds no WAV.
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("recordings")).expect("recordings dir");

        let (removed, version) = migrate_legacy(&mut conn, &dir.path().join("recordings"))
            .expect("migration 9 must build");

        assert_eq!(
            removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(version, UNIQUE_FILE_NAME_VERSION);
        assert_eq!(rows_as_names(&conn).len(), 1);
    }

    /// Crawler P2 — two SUCCESSFUL rows under one name (two dictations
    /// stopping in the same wall-clock second under the old binary). Not a
    /// `transcription_text = ''` shape at all, but the index rejects it the
    /// same way. Keep the lowest id; never lose the row, only the dup.
    #[test]
    fn same_name_two_successful_rows_migrates_to_v9() {
        let mut conn = legacy_db(&[("voxix-7.wav", "first"), ("voxix-7.wav", "second")]);
        let dir = tempfile::tempdir().expect("temp dir");

        let (removed, version) =
            migrate_legacy(&mut conn, dir.path()).expect("migration 9 must build");

        assert_eq!(version, UNIQUE_FILE_NAME_VERSION);
        assert_eq!(
            removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![2]
        );
        let survivors = rows_as_names(&conn);
        assert_eq!(survivors.len(), 1);
        assert_eq!(survivors[0].2, "first");
    }

    /// A same-name group never deletes the WAV the survivor still points
    /// at, and the survivor's audio stays playable after the collapse.
    #[test]
    fn same_name_collapse_never_deletes_the_survivors_wav() {
        let mut conn = legacy_db(&[("voxix-7.wav", ""), ("voxix-7.wav", "hello")]);
        let dir = tempfile::tempdir().expect("temp dir");
        let recordings = dir.path().join("recordings");
        std::fs::create_dir_all(&recordings).expect("recordings dir");
        std::fs::write(recordings.join("voxix-7.wav"), b"RIFF....").expect("wav");

        let (removed, _) = migrate_legacy(&mut conn, &recordings).expect("migration 9 must build");

        assert_eq!(
            removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![1]
        );
        assert!(
            recordings.join("voxix-7.wav").exists(),
            "the keeper's audio must survive the same-name collapse"
        );
    }

    /// Idempotent: a second startup after the collapse changes nothing.
    #[test]
    fn same_name_collapse_is_idempotent() {
        let mut conn = legacy_db(&[("voxix-7.wav", ""), ("voxix-7.wav", "hello")]);
        let dir = tempfile::tempdir().expect("temp dir");
        migrate_legacy(&mut conn, dir.path()).expect("first startup");
        let (again, version) = migrate_legacy(&mut conn, dir.path()).expect("second startup");
        assert!(again.is_empty(), "second pass must be a no-op: {again:?}");
        assert_eq!(version, UNIQUE_FILE_NAME_VERSION);
    }
}
