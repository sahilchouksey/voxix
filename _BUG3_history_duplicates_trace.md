# BUG3 — History duplicates on failed transcription / retry: complete trace + fix spec

**Scope:** `/home/xix3r/voxix`, branch `dev`, HEAD `8719fdf` (traced files unchanged since `d6fa968`). Installed binary `/usr/bin/voxix` (deb 0.1.0, built 2026-12-02 14:28:57 IST) — every file cited below is byte-identical between the build and HEAD (verified: no commit after the build touched `actions.rs`, `batch.rs`, `audio_record.rs`, `inproc.rs`, `commands/history.rs`, `managers/history.rs`, `HistoryTab.tsx`, `VoxixApp.tsx`).
**Mode:** read-only. Live processes pids 2437579 (GUI) / 2437668 (`voxix serve`) untouched. The user was still clicking Retry during the trace — rows 8 appeared live and was captured as corroborating evidence.

---

## TL;DR (one paragraph)

There are **two independent writers** into the same `history.db` `transcription_history` table for every GUI dictation: the GUI (`actions.rs`) and the daemon (`batch.rs:479` → `audio_record.rs:141`). The daemon writes a row for **every settled batch job — success, failure, or panic — with no knowledge of whether the GUI will also write one**, and the daemon's row is written for *every* `POST /v1/transcriptions`, which is also what the **Retry** button calls. So: (1) a failed hotkey dictation produces 2 rows (daemon failure-row + GUI failure-row, `actions.rs:1030` deliberately ignores the `from_daemon` guard in the error branch); (2) **every Retry click produces exactly 1 new row** (the daemon writes a failure-row for the retry job, while the retry command itself never inserts — `commands/history.rs:77-115` is clean); (3) each daemon row also persists a **second copy of the WAV** on disk. The root cause is architectural: a failed transcription is modelled as "a history row with empty text" instead of "a status on the recording's single row", and the daemon/GUI pair have no shared identity to upsert on. Hex never creates rows for failures at all and keys retry on the entry id (`replace_text`).

---

## 1. Evidence timeline (DB rows + on-disk WAVs + logs)

### 1.1 The database (read-only query, `~/.local/share/dev.xix3r.voxix/history.db`, journal_mode=wal, user_version=8)

```
id|file_name                          |timestamp  |local (IST)     |saved|len(text)|client_label
1 |voxix-1796204325-321873074.wav      |1796204325 |15:08:45        |0    |0         |NULL
2 |voxix-1796204325.wav                |1796204325 |15:08:45        |0    |0         |NULL
3 |voxix-1796204437.wav                |1796204437 |15:10:37        |0    |0         |NULL
4 |voxix-1796204438.wav                |1796204438 |15:10:38        |0    |0         |NULL
5 |voxix-1796204439.wav                |1796204439 |15:10:39        |0    |0         |NULL
6 |voxix-1796204485-565437740.wav      |1796204485 |15:11:25        |0    |0         |NULL
7 |voxix-1796204485.wav                |1796204485 |15:11:25        |0    |0         |NULL
8 |voxix-1796205048.wav                |1796205048 |15:20:48        |0    |0         |NULL   ← appeared live during trace (user Retry)
```

Indexes on `transcription_history`: **none** (only the implicit rowid PK). No unique constraint on `file_name`. `service_history.db` (the daemon-owned store): **0 rows** — it is only written on `Completed` (`batch.rs:491`), so it is *not* part of this bug.

### 1.2 Recordings dir (`~/.local/share/dev.xix3r.voxix/recordings/`)

```
voxix-1796204325.wav             1575404 B  15:08:45.305305821   ← GUI write   (actions.rs:831 name)
voxix-1796204325-321873074.wav   1575404 B  15:08:45.317305926   ← daemon write (audio_record.rs:37-41 nano-suffix on collision)
voxix-1796204437.wav             1575404 B  15:10:37.382295047   ← daemon write (retry #1)
voxix-1796204438.wav             1575404 B  15:10:38.474304614   ← daemon write (retry #2)
voxix-1796204439.wav             1575404 B  15:10:39.474313371   ← daemon write (retry #3)
voxix-1796204485.wav               32684 B  15:11:25.550715700   ← GUI write
voxix-1796204485-565437740.wav     32684 B  15:11:25.562715805   ← daemon write (collision → nano-suffix)
voxix-1796205048.wav               32684 B  15:20:48.115499382   ← daemon write (retry #4, live)
```

**The file_name is the fingerprint of the writer.** The GUI names its WAV `voxix-{unix_secs}.wav` at `actions.rs:831`. The daemon names its own with `wav_file_name()` (`audio_record.rs:19-21`, same pattern) and **only** appends `-{nanos}` when the path already exists (`audio_record.rs:36-42`). So `-321873074` / `-565437740` can only be daemon-written. `xxd` confirms each pair is byte-identical (same RIFF size `e4091800` / `a47f0000`, same first samples).

Note the 12 ms gap between the GUI write (`.305`) and the daemon write (`.317`) for the 15:08:45 pair: the GUI spawned `save_wav_file` on a blocking thread (`actions.rs:835-837`) *concurrently* with `transcribe_batch` (`:858`), which POSTs the re-encoded bytes to the daemon, which immediately persists them (`batch.rs:360-371`) before even validating the WAV (`:374`).

### 1.3 Logs — GUI file log (`~/.local/share/dev.xix3r.voxix/logs/voxix.log`, timestamps are **UTC**; IST = UTC+5:30)

Log rotation is `KeepOne` @ 500 KB (`lib.rs:1000-1001`), so the file starts at 09:39:42 UTC and the 09:38:45 DEBUG lines were rotated away; the ERROR line survives in the GUI's stdout capture (`/tmp/opencode/voxix-firstrun.log:1711`).

**Failed dictation #2 (→ ids 6+7), `voxix.log:1305-1374`:**
```
09:41:23  TranscribeAction::start called for binding: transcribe
09:41:25  TranscribeAction::stop called
09:41:25  Recording stopped and samples retrieved ... sample count: 16320
09:41:25  Saved WAV file: ".../recordings/voxix-1796204485.wav"          ← actions.rs:836
09:41:25  reqwest: starting new connection: http://[::1]:47832/            ← transcribe_batch POST (inproc.rs:133)
          pooling idle / reuse idle ×2 / pooling idle                      ← POST + 2 polls (failed state) then connection closed
09:41:25  [ERROR] Transcription failed: model load failed: Model not downloaded   ← actions.rs:1020
09:41:25  Saved history entry with id 7                                   ← actions.rs:1030 → history.rs:307
09:41:25  overlay 'error' ...                                              ← actions.rs:1052
```
Nothing in the GUI log says "id 6" — id 6 was inserted by the **daemon process** directly into SQLite (no Tauri event, no log — see §4 anomaly A7).

**Failed dictation #1 (→ ids 1+2), `voxix-firstrun.log:1711`:**
```
09:38:45  [ERROR] Transcription failed: model load failed: Model not downloaded
```
(DEBUG lines rotated out; the DB rows 1+2 with the 12 ms-apart WAV pair are the evidence.)

**Retries #1–#3 (→ ids 3, 4, 5), `voxix.log:793-816`:**
```
09:40:37  starting new connection: http://[::1]:47832/ ; pooling idle ; reuse idle ; pooling idle ; reuse idle ; pooling idle
09:40:38  (identical 6-line block)
09:40:39  (identical 6-line block)
```
For each: **no `TranscribeAction`, no `Saved WAV file`, no `Transcription failed`, no `Saved history entry`**. The 6-line block is `transcribe_via` exactly: POST (`inproc.rs:133`) → pool → poll #1 (`:203`) → reuse → pool → poll #2 sees `state:"failed"` (`inproc.rs:220`) → return `Err` → connection pooled. Rows 3/4/5 have plain names with **no** nano-suffix because no GUI WAV existed for that second (no collision). Their 1575404-byte size equals the 15:08 recording — this is entry id 1 or 2's audio re-read by `read_wav_samples` (`commands/history.rs:89`) and re-encoded by `encode_wav_bytes` (`inproc.rs:89`).

**Retry #4 (→ id 8), captured live, `voxix.log:3854-3861`:** identical 6-line block at `09:50:48`, no `TranscribeAction` anywhere between 09:41:25 and 09:50:48. New file `voxix-1796205048.wav` 32684 B (= the 16320-sample 15:11 recording).

### 1.4 Mapping of rows to events

| ids | event | rows | writers |
|---|---|---|---|
| 1, 2 | hotkey dictation 15:08:45 fails (BUG2 model-load error) | 2 | daemon (`batch.rs:479`) **+** GUI (`actions.rs:1030`) |
| 3, 4, 5 | Retry ×3 on id 1 or 2, 15:10:37/38/39 | 3 | daemon only (`batch.rs:479`) |
| 6, 7 | hotkey dictation 15:11:25 fails | 2 | daemon **+** GUI (`actions.rs:1030`) |
| 8 | Retry ×1 (during this trace), 15:20:48 | 1 | daemon only |

Total: **4 user actions that produce a "recording" (2 dictations) + 4 retry clicks → 8 rows / 8 WAV files** for **2** actual recordings.

---

## 2. Complete insert-path map into `transcription_history`

Every `INSERT INTO transcription_history` in the tree (grep, 34 hits, 2 real insert statements + 1 test helper):

| # | Site | Process | SQL | Identity / name | Emits `history-update-payload`? | Runs cleanup? |
|---|---|---|---|---|---|---|
| **I1** | `core/src/managers/history.rs:266-291` (`HistoryManager::save_entry`, fn at `:252-321`) | GUI | plain `INSERT` | caller-supplied `file_name` | **yes** (`:312-318`, `Added`) | yes (`:309`) |
| **I2** | `core/src/service/audio_record.rs:141-167` (`save_gui_history_entry`, fn at `:82-169`) | **daemon** (`voxix serve`) | plain `INSERT` after `CREATE TABLE IF NOT EXISTS` + `PRAGMA table_info` check | caller-supplied `file_name` | **no** (cannot — no `AppHandle`; `audio_record.rs:1-10`) | **no** |
| — | `core/src/managers/history.rs:751` | test helper (`#[cfg(test)]`) | — | — | — | — |

Callers of I1 (`save_entry`):
- `core/src/actions.rs:932` — **success branch** of the dictation pipeline, guarded by `wav_saved && save_history && !from_daemon` (`:931`).
- `core/src/actions.rs:1030` — **error branch**, guarded by `wav_saved && save_history` (`:1029`) — **`from_daemon` is NOT consulted.**

Callers of I2 (`save_gui_history_entry`): exactly one —
- `core/src/service/batch.rs:479-487`, inside the `tokio::spawn`ed job task, executed **for every committed settled job regardless of `new_state`** (`:471-474` comment: "Written regardless of outcome, so failed/panicked jobs keep a History entry the user can Retry").

Callers of the daemon batch endpoint `POST /v1/transcriptions` from the GUI: exactly one function, `transcribe_batch` (`core/src/service/inproc.rs:72-112`), which is called from exactly two places:
- `core/src/actions.rs:858` — hotkey dictation, batch fallback after `tm.finalize_stream()` returns `Ok(None)`/empty (`:856-859`). This is the **only** branch that sets `from_daemon = true` (`:857`).
- `core/src/commands/history.rs:98` — **Retry** command `retry_history_entry_transcription`.

Not insert paths (verified): `update_transcription` (`history.rs:365-405`) is UPDATE-only; `service_history.db` (`service/history.rs:116-133`) is a *different* table (`service_history`) and only written on `Completed` (`batch.rs:491-517`); `ws.rs` / `routes.rs` have no `save_gui_history_entry`/`persist_wav` calls; the frontend has no insert command (grep `save_entry|insertHistory|saveHistoryEntry` in `ui/voxix` → only the comment at `HistoryTab.tsx:455`).

Both writers target the **same file**: GUI `HistoryManager::new` → `portable::app_data_dir()/history.db` (`history.rs:108-110`); daemon `ServiceConfig::data_dir()` → `portable::data_dir()` else `default_app_data_dir()` (`config.rs:57-62`), and the GUI spawns the daemon with **no `--data-dir`** (`commands/service.rs:426-434`), so both resolve to `~/.local/share/dev.xix3r.voxix/`. Confirmed by `/proc/2437668/fd` (daemon holds `…/dev.xix3r.voxix/state/service_history.db*`) and the daemon-written rows sitting in the GUI's `history.db`.

---

## 3. Exact duplicate mechanics

### 3.1 ids 1+2 (original failed dictation) — **two writers, one recording**

```
hotkey release → TranscribeAction::stop (actions.rs:~779)
 ├─ :831  file_name = "voxix-{now_secs}.wav"                 (GUI name, no suffix)
 ├─ :835  spawn_blocking(save_wav_file)  ──► recordings/voxix-1796204325.wav        (15:08:45.305)
 └─ :848  tm.finalize_stream() → Ok(None) (no live stream)  → :857 from_daemon = true
     └─ :858  inproc::transcribe_batch(&ah, &samples)
         ├─ inproc.rs:89  encode_wav_bytes(samples)
         └─ inproc.rs:133 POST /v1/transcriptions  ──► DAEMON
             ├─ batch.rs:360-371  wav_file_name() = "voxix-1796204325.wav"
             │                    persist_wav(): path EXISTS (GUI wrote it 12 ms earlier)
             │                    → audio_record.rs:37-41 rename to "voxix-1796204325-321873074.wav"
             │                    → writes a 2nd byte-identical WAV                     (15:08:45.317)
             ├─ batch.rs:374-396  validate, acquire inference lease
             ├─ batch.rs:412  tokio::spawn(job)
             │     ├─ :418  engine.batch_transcribe → Err("model load failed: Model not downloaded")
             │     ├─ :429-441  new_state = Failed
             │     ├─ :474  if committed {                       ← true for Failed
             │     └─ :479  save_gui_history_entry(data_dir, "voxix-1796204325-321873074.wav", "", None, None)
             │              → audio_record.rs:141 INSERT  ═══► ROW 1  (daemon, no event)
             │     └─ :491  if new_state == Completed {…}       ← skipped
             └─ :520  202 {job_id, status_url}
         └─ inproc.rs:177-234 poll loop → job.state == "failed" → return Err("model load failed: Model not downloaded")
 ── back in actions.rs:894  match transcription_result { Err(err) => :1010
     ├─ :1020  error!("Transcription failed: …")                              (voxix-firstrun.log:1711)
     ├─ :1029  if wav_saved && save_history {          ← from_daemon NOT checked
     └─ :1030  hm.save_entry("voxix-1796204325.wav", "", …)
              → history.rs:266 INSERT  ═══► ROW 2  (GUI, emits Added)
```

Why two rows: the daemon's "write a row regardless of outcome" (`batch.rs:474`) and the GUI's "save a failed entry so the audio is kept and Retry has an id" (`actions.rs:1021-1043`) were each written assuming the *other* side would not. The author noticed and documented it at `actions.rs:1024-1027` ("this can duplicate the daemon's row — kept deliberately … rare and acceptable"). The premise "rare" is false whenever the model fails to load (BUG2), because then **100 %** of dictations take the error branch. The same code path, with the model working, takes the success branch where `from_daemon` *is* honoured (`:931`) — so the duplicate is specific to the failure branch.

### 3.2 ids 6+7 — same as 3.1, with full log proof (§1.3). Row 6 = daemon, row 7 = GUI (`voxix.log:1374`).

### 3.3 ids 3, 4, 5, 8 — **Retry creates a row per click** (this is the "every click appends another identical row" symptom)

```
HistoryTab.tsx:759  commands.retryHistoryEntryTranscription(entry.id)
 └─ commands/history.rs:82  get_entry_by_id(id)                      (read)
    :88-90  read_wav_samples(recordings/<entry.file_name>)           (read)
    :98     inproc::transcribe_batch(&app, &samples)                 ← SAME function dictation uses
        └─ inproc.rs:133 POST /v1/transcriptions ──► DAEMON
            ├─ batch.rs:360-371  wav_file_name() = "voxix-{retry_secs}.wav"; no collision → plain name
            │                    persist_wav() writes a NEW WAV copy of the old recording
            ├─ batch.rs:412  spawn(job) → engine fails (BUG2) → Failed
            │     └─ :474 committed → :479 save_gui_history_entry(…, "voxix-{retry_secs}.wav", "")
            │              → audio_record.rs:141 INSERT  ═══► NEW ROW (daemon)
            └─ 202 + poll → "failed" → Err
    :98     transcribe_batch returns Err → `?` propagates → command returns Err  (NO insert on the GUI side — confirmed clean)
 └─ HistoryTab.tsx:764  toast.error("Retry failed", { description: "model load failed: Model not downloaded" })
```

Who inserted: **the daemon, in the job-settlement hook `batch.rs:474-488`.** The retry command's error path does *not* insert (it has no insert at all — `commands/history.rs:77-115`), the frontend's error handling does *not* insert or re-save (`HistoryTab.tsx:764-773` and `VoxixApp.tsx:405-408` only toast), and the `transcription-error` listener (`VoxixApp.tsx:471-489`) is not involved on retry (the retry command never emits it). The row becomes visible because `HistoryTab` polls `getHistoryEntries` every 1 s (`HistoryTab.tsx:460-462`) — the daemon cannot emit `history-update-payload`, which is exactly why that poll exists.

Two consequences beyond the duplicate row: (a) **each retry leaks one WAV copy** of the recording (`recordings/` holds 3 identical 1.5 MB files from retries 3/4/5); (b) the retry-created rows point at the *retry's* WAV, not the original, so "delete entry" on the original (`history.rs:665-694`) leaves the retry copies orphaned.

---

## 4. Root causes, ranked

**RC1 (design, primary) — a failed transcription is modelled as a new history row instead of a state on the recording's row.**
`transcription_history` has no status column; "failed" is encoded as `transcription_text = ''`. Any code path that wants to "keep the audio for retry" therefore has no choice but to insert a row, and two processes independently took that choice. Hex does the opposite: history holds only successful results (`hex-src/src/history.rs:131-133` `/// One retained successful result.`), and audio retention is a property of the *entry* (`recording_bytes`, `:154-157`), not a reason to create one.

**RC2 (design) — the daemon owns "write the GUI's history row" for every job, including retries and failures, with no idempotency key.**
`batch.rs:471-488` writes unconditionally on settle. `POST /v1/transcriptions` is semantically "transcribe these bytes" and is used for both *new recordings* and *re-transcription of an existing entry*; the daemon cannot tell them apart (no `X-Entry-Id`/idempotency header — `batch.rs:329-338` reads only `X-Client-Label`/`X-Client-Icon`). So every retry is, to the daemon, a brand-new recording.

**RC3 (logic bug) — `actions.rs:1029` ignores `from_daemon` in the error branch.**
`from_daemon` is declared `:847`, set `:857`, and read exactly once at `:931` (success). The error branch at `:1029` checks only `wav_saved && save_history`. Adding `&& !from_daemon` would fix ids 1+2 / 6+7 in one line — but then the Retry toast has no `entry_id` (the stated reason it was "kept deliberately"), because the daemon's row id is never returned to the GUI. This is why RC3 cannot be fixed alone; it needs the daemon to return its id (fix F2).

**RC4 (observability) — the daemon initialises no logger.**
`main.rs:13-50` dispatches `serve` straight into `run_serve_cli` (`service/mod.rs:324`) and `std::process::exit`; no `log`/`tracing` logger is installed anywhere under `core/src/service/` (grep for `env_logger|set_logger|LogBuilder|tracing_subscriber` → 0 hits). Every `log::error!` in `batch.rs` (`:368`, `:430`, `:443`, `:486`, `:513`) and `audio_record.rs` is silently dropped. The GUI's stderr pump at `commands/service.rs:458-467` forwards daemon stderr as `voxix serve: {line}` at DEBUG, but nothing is ever written to stderr, so the grep for `voxix serve:` returns 0 lines in both logs. This is why half of every duplicate pair is invisible in the field.

**RC5 (data hygiene) — the daemon persists a second copy of the WAV even when the GUI already saved the identical bytes.**
`batch.rs:357-371` persists the raw body before validation and before anything else; the GUI saved the same samples 12 ms earlier. For a 10-minute recording that's ~19 MB leaked per dictation, and ~19 MB per retry.

**RC6 (interacts with BUG2 but independent of it).** With BUG2 unfixed, *every* dictation hits the failure branch, so RC2+RC3 fire on 100 % of dictations and 100 % of retries. With BUG2 fixed, RC2 still fires on any transient failure (engine busy → 409 is rejected before the job is created, so no row; but engine_error / panic / model-not-downloaded *do* create rows), and **retry rows are created on success too** — a successful retry would insert a *second, completed* row for the same recording (daemon) and update the original in place (GUI). So the fix must be independent of BUG2.

---

## 5. Fix spec

Target model (hex-aligned, minimal churn): **one row per recording; the GUI is the only writer of `transcription_history`; the daemon never writes it; retry mutates the existing row.**

### F1 — Daemon: stop writing GUI history rows for jobs that carry an entry id; return the row it *did* write otherwise

**`core/src/service/api.rs:381-397`** — extend the batch DTOs (additive, `skip_serializing_if` so SDK clients see no change):

```rust
/// `POST /v1/transcriptions` 202 response (§7).
#[derive(Serialize, Debug, Clone)]
pub struct BatchJobResponse {
    pub job_id: String,
    pub state: &'static str,
    pub status_url: String,
    /// Set when the service persisted a GUI history row for this job
    /// (`X-History-Mode: service`); the GUI adopts this id instead of
    /// inserting its own. Absent for `X-History-Mode: gui` and for SDK clients.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_entry_id: Option<i64>,   // NOTE: filled at settle, so expose on BatchJobStatus, not here — see below
}

/// `GET /v1/transcriptions/{job}` response.
#[derive(Serialize, Debug, Clone)]
pub struct BatchJobStatus {
    pub job_id: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<BatchResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<BatchJobError>,
    /// `transcription_history.id` the service wrote for this job, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_entry_id: Option<i64>,
}
```

**`core/src/service/state.rs`** — add to `BatchJob` (struct near `:237`'s module; the `BatchJob { job_id, state, result, error, created_at_ms }` literal is at `batch.rs:401-407`): `pub history_entry_id: Option<i64>` (init `None` at `:401-407`). In `get_transcription` (`batch.rs:540-546`) copy it into `BatchJobStatus`.

**`core/src/service/batch.rs:329-338`** — read one more header next to the client headers:

```rust
    // 3.5 History ownership: "gui" (default for the GUI's own dictation) means
    // the caller writes the history row itself and the service must not;
    // "service" (SDK/phone clients, and the GUI only when it explicitly opts
    // in) keeps the service-owned row. Retry requests send "gui" plus
    // X-Entry-Id so the service never creates a row for a re-transcription.
    let history_mode = request
        .headers()
        .get("x-history-mode")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "service".to_string());
    let history_mode = if history_mode == "gui" { HistoryMode::Gui } else { HistoryMode::Service };
```

(declare `#[derive(Clone, Copy)] enum HistoryMode { Gui, Service }` at the top of `batch.rs`).

**`core/src/service/batch.rs:474-488`** — gate the write and record the id:

```rust
        // GUI history row: written only when the caller delegated history to
        // the service. The GUI dictation path sends X-History-Mode: gui and
        // writes its own single row (success or failure) keyed on its own
        // WAV name — so the service never produces a second row for the same
        // recording. Written regardless of *outcome* (failed/panicked jobs
        // keep a History entry the user can Retry), skipped on user-cancel.
        let mut history_entry_id = None;
        if committed && history_mode == HistoryMode::Service {
            let text = result_field
                .as_ref()
                .map(|r| r.transcript.clone())
                .unwrap_or_default();
            match crate::service::audio_record::save_gui_history_entry(
                &task_state.config.data_dir,
                &recorded_file_name,
                &text,
                client_label.as_deref(),
                client_icon.as_deref(),
            ) {
                Ok(id) => history_entry_id = Some(id),
                Err(e) => log::error!(target: "service::batch", "job {task_jid} gui history write failed: {e}"),
            }
        }
        // (move the job-lock block from :459-469 to *after* this so the id is stored with the state:)
        {
            let mut jobs = task_state.jobs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = jobs.get_mut(&task_jid) {
                if job.state == BatchJobState::Processing {
                    job.state = new_state.clone();
                    job.result = result_field.clone();
                    job.error = error_field;
                    job.history_entry_id = history_entry_id;
                }
            }
        }
```

(`committed` becomes unnecessary if the lock block moves after the write; keep the existing ordering if you prefer, by storing the id into the job in a second short lock. Either way: **the write must happen only when the job actually settles** — same semantics as today.)

**`core/src/service/batch.rs:357-371`** — do not persist a WAV copy when the caller owns history *and* already saved the audio; the GUI sends its own file name so retries address the original:

```rust
    // 3.5 Persist the raw WAV verbatim (best-effort). Skipped when the caller
    // owns the recording: the GUI already wrote the identical bytes under
    // X-Recording-Name, so a second copy is pure disk leak (RC5).
    let recorded_file_name = request
        .headers()
        .get("x-recording-name")
        .and_then(|v| v.to_str().ok())
        .filter(|n| safe_wav_name(n))     // see pure helper below
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let wav_file_name = crate::service::audio_record::wav_file_name();
            match crate::service::audio_record::persist_wav(&state.config.data_dir, &wav_file_name, &body_bytes) {
                Ok(name) => name,
                Err(e) => { log::error!(target: "service::batch", "failed to persist WAV {wav_file_name}: {e}"); wav_file_name }
            }
        });
```

Pure helper (add next to `parse_wav_header`, unit-testable):
```rust
/// A recording name is acceptable only if it is a bare `voxix-*.wav`
/// basename: no separators, no `..`, bounded length. It is joined onto the
/// recordings dir by the GUI later, so treat it as untrusted input.
fn safe_wav_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.starts_with("voxix-")
        && name.ends_with(".wav")
        && !name.contains(['/', '\\', '\0'])
        && !name.contains("..")
}
```

**`core/src/service/audio_record.rs:82-169`** — return the row id so the daemon can report it:

```diff
 pub fn save_gui_history_entry(
     data_dir: &Path,
     file_name: &str,
     transcription_text: &str,
     client_label: Option<&str>,
     client_icon: Option<&str>,
-) -> Result<(), String> {
+) -> Result<i64, String> {
     …
-    .map_err(|e| format!("history.db insert failed: {e}"))?;
-    Ok(())
+    .map_err(|e| format!("history.db insert failed: {e}"))?;
+    Ok(conn.last_insert_rowid())
 }
```

(Also fix the stale doc at `audio_record.rs:128-137`: the `for (col, ty) in [("client_label","TEXT"), ("client_icon","TEXT")]` loop at `:129-137` is dead code — both columns are in `REQUIRED_COLUMNS` (`:62-72`), so the function already returned at `:121-127` if either is missing. Either delete `:128-137` or move the two columns out of `REQUIRED_COLUMNS`. Not a bug, but it misleads.)

### F2 — GUI dictation: one row per recording, adopted by the daemon's response when the service wrote it

**`core/src/service/inproc.rs:116-235` (`transcribe_via`)** — send the headers and surface the id:

```diff
+/// What the service reported about the history row it (may have) written.
+#[derive(Debug, Default, Clone)]
+pub struct BatchOutcome {
+    pub transcript: String,
+    /// `transcription_history.id` written by the service, when the caller
+    /// delegated history to it (`X-History-Mode: service`). `None` when the
+    /// caller owns the row (GUI dictation, retry).
+    pub history_entry_id: Option<i64>,
+    /// Error message when the job settled as failed/cancelled.
+    pub error: Option<String>,
+}
+
 async fn transcribe_via(
     client: &reqwest::Client,
     base: &str,
     plaintext: &str,
     wav: &[u8],
+    headers: (&str, Option<&str>),   // (history_mode, recording_name)
 ) -> Result<BatchOutcome, (bool, String)> {
     …
     let post = client
         .post(format!("{base}/v1/transcriptions"))
         .bearer_auth(&plaintext)
         .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
+        .header("X-History-Mode", headers.0)
+        .header("X-Recording-Name", headers.1.unwrap_or(""))
         …
         #[derive(serde::Deserialize)]
         struct JobStatus {
             state: String,
             result: Option<JobResult>,
             error: Option<JobError>,
+            #[serde(default)]
+            history_entry_id: Option<i64>,
         }
         …
             "completed" => {
-                return job.result.map(|r| r.transcript)
-                    .ok_or_else(|| (false, "completed job carried no transcript".to_string()));
+                return job.result
+                    .map(|r| BatchOutcome { transcript: r.transcript, history_entry_id: job.history_entry_id, error: None })
+                    .ok_or_else(|| (false, "completed job carried no transcript".to_string()));
             }
-            "failed" => { return Err((false, job.error.map(|e| e.message).unwrap_or_else(|| "transcription failed".to_string()))) }
+            "failed" => { return Err((false, job.error.map(|e| e.message).unwrap_or_else(|| "transcription failed".to_string()))) }
```

**`core/src/service/inproc.rs:72-112` (`transcribe_batch`)** — keep the signature for the dictation caller but add a history-owning variant for retry:

```rust
 /// Dictation hot path: the GUI owns the history row (`X-History-Mode: gui`)
 /// and tells the service which recording it is for, so the service never
 /// writes a row or a WAV copy for it.
 pub async fn transcribe_batch(app: &AppHandle, samples: &[f32], recording_name: &str) -> Result<String, String> {
     transcribe_batch_ex(app, samples, "gui", Some(recording_name)).await.map(|o| o.transcript)
 }

 /// Retry path: identical to the dictation path (no service row, no WAV copy)
 /// and the service also learns which entry is being re-transcribed so future
 /// telemetry can distinguish the two.
 pub async fn retranscribe_entry(app: &AppHandle, samples: &[f32], entry_id: i64) -> Result<String, String> {
     transcribe_batch_ex(app, samples, "gui", None).await.map(|o| o.transcript)   // + header X-Entry-Id: entry_id
 }
```

**`core/src/actions.rs`** — the four hunks:

```diff
@@ :847-861
                     let mut from_daemon = false;
                     let transcription_result = match tm.finalize_stream() {
                         Ok(Some(text)) if !text.trim().is_empty() => Ok(text),
                         Ok(_) => {
                             from_daemon = true;
-                            crate::service::inproc::transcribe_batch(&ah, &samples).await
+                            crate::service::inproc::transcribe_batch(&ah, &samples, &file_name).await
                         }
                         Err(err) => Err(err.to_string()),
                     };
@@ :928-943  (success — unchanged semantics; `from_daemon` stays true only if the service *actually* wrote a row, which it no longer does for gui mode → simplify)
                             // One row per recording, written here by the GUI for both
                             // outcomes. The service is told X-History-Mode: gui and
                             // never writes a row for this request.
-                            if wav_saved && get_settings(&ah).save_history && !from_daemon {
+                            if wav_saved && get_settings(&ah).save_history {
@@ :1020-1043  (error — the actual fix for RC3)
-                            // NOTE: on the daemon batch path this can duplicate the
-                            // daemon's row — kept deliberately: the Retry toast needs
-                            // a GUI-side entry_id, and the edge (batch fallback that
-                            // then errors) is rare and acceptable.
                             let mut failed_entry_id: Option<i64> = None;
                             if wav_saved && get_settings(&ah).save_history {
```

With F1 in place `from_daemon` is redundant on both branches (the daemon never writes in gui mode). Remove the variable (`:847`, `:857`, `:931`) to prevent the next reader from re-introducing the asymmetry — or keep it as a hard `debug_assert!(!from_daemon)` if you want belt-and-braces.

**`core/src/commands/history.rs:96-98`** — retry must never create a row, and must carry the id:

```diff
-    let transcription = crate::service::inproc::transcribe_batch(&app, &samples).await?;
+    let transcription = crate::service::inproc::retranscribe_entry(&app, &samples, id).await?;
```

### F3 — Schema hardening (migration 9): make the invariant enforceable

Add to `MIGRATIONS` (`core/src/managers/history.rs:20-50`):

```rust
    // BUG3: one row per recording. Service-written rows historically used a
    // nanosecond-suffixed copy of the GUI's WAV name (`voxix-<secs>-<nanos>.wav`)
    // for the *same* recording; fold those into the GUI row first, then forbid
    // a second row for the same file. See dedupe_failed_duplicates() for the
    // pure rule. Committed rows with the same file_name are never merged.
    M::up(
        "DELETE FROM transcription_history
         WHERE transcription_text = ''
           AND id NOT IN (
             SELECT MIN(id) FROM transcription_history
             WHERE transcription_text = ''
             GROUP BY file_name
           );",
    ),
    M::up(
        "CREATE UNIQUE INDEX IF NOT EXISTS transcription_history_file_name_uq
         ON transcription_history(file_name);",
    ),
```

and make `save_entry` an upsert so the constraint can never throw from the only remaining writer:

```diff
@@ history.rs:266-291
-        conn.execute(
-            "INSERT INTO transcription_history (
+        conn.execute(
+            "INSERT INTO transcription_history (
                 file_name, timestamp, saved, title, transcription_text,
                 post_processed_text, post_process_prompt, post_process_requested,
                 client_label, client_icon
-            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
+            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
+            ON CONFLICT(file_name) DO NOTHING",
```
and after it: `let id = conn.last_insert_rowid(); if id == 0 { /* conflict: load the existing row and return it */ }`. ( rusqlite `last_insert_rowid` is the *previous* insert's id when `DO NOTHING` fired — so instead use `conn.query_row("SELECT id FROM transcription_history WHERE file_name = ?1", …)` when `conn.changes() == 0`.)

The `audio_record.rs:95-110` `CREATE TABLE IF NOT EXISTS` in the daemon does **not** create this index (it only runs when the table is absent); the daemon must not create indexes in a DB it no longer writes to. If you keep the daemon's `service`-mode write for SDK clients, add the same `CREATE UNIQUE INDEX IF NOT EXISTS` to `audio_record.rs:95-110` so a daemon started before the GUI migrated cannot violate it.

**Backfill of the user's 8 junk rows**: the migration above dedupes **by `file_name` only**. The retry rows (3, 4, 5, 8) have *different* file names (one per retry), so the SQL migration cannot recognise them as duplicates of the original. Two options:
- **(recommended)** Do the retry-row cleanup in Rust as a one-time startup step, where the rule can be expressed: *a row with empty text whose WAV is byte-identical (size + first 4 KiB hash) to another row's WAV is a duplicate; keep the lowest id.* Implement `HistoryManager::dedupe_failed_duplicates()` (below) and call it once from `init_database` after `to_latest` (`history.rs:152`). Guard with a `PRAGMA user_version >= 9` check so it runs once.
- Or leave retry copies and just hide them: not acceptable — the user sees them and each is a leaked WAV.

**Pure rule (unit-testable without `AppHandle`)** — put beside `cleanup_by_count` (`history.rs:457`):

```rust
    /// Rows to remove so that at most one *failed* row remains per recording.
    /// Two failed rows are the same recording when they share a file_name, or
    /// when their WAVs have the same byte length and the same first-4-KiB
    /// digest (the service wrote a re-encoded copy under a fresh name on each
    /// Retry). Successful rows are never removed. Returns ids to delete,
    /// keeping the lowest id in each group (the GUI's own row).
    #[cfg_attr(test, visibility::make(pub))]   // or just `pub(crate)`
    fn duplicate_failed_rows(rows: &[(i64, String)], wav_fingerprint: impl Fn(&str) -> Option<(u64, [u8; 32])>) -> Vec<i64> {
        let mut keep: Vec<(i64, (u64, [u8; 32]))> = Vec::new();
        let mut drop = Vec::new();
        for (id, name) in rows.iter().filter(|(_, n)| /* failed */ true) {
            let Some(fp) = wav_fingerprint(name) else { continue };
            if keep.iter().any(|(_, k)| *k == fp) { drop.push(*id); } else { keep.push((*id, fp)); }
        }
        drop
    }
```
(pseudocode — the implementer should take `&[FailedRow{id, file_name}]` where the caller already selected `transcription_text = ''` rows ordered by id ASC; the function then needs no knowledge of "failed".)

### F4 — Daemon logging (RC4), so the next field bug is visible

In `core/src/service/mod.rs:324` (`run_serve_cli`) before building the runtime, install a minimal file logger writing to `<data_dir>/logs/voxix-serve.log` (same folder as the GUI's `voxix.log`, different file name so `KeepOne` rotation of one cannot eat the other):

```rust
    // The daemon has no Tauri log plugin; without this every log::error! in
    // service/* (engine failures, history-write failures) is dropped.
    let log_path = cfg.data_dir.join("logs").join("voxix-serve.log");
    let _ = std::fs::create_dir_all(log_path.parent().unwrap_or(&cfg.data_dir));
    // (e.g. `tauri_plugin_log` is not available headless; use `simplelog`/`fern`/`env_logger`-style
    //  init here, level from RUST_LOG or Info; keep stdout clean for the token line.)
```
Additionally, `commands/service.rs:462` already forwards daemon stderr at DEBUG — once the daemon writes stderr, those lines appear in `voxix.log` as `voxix serve: …`, which is what the author intended.

### F5 — Frontend (defensive, optional)

`HistoryTab.tsx:438` sorts by `timestamp` only; same-second rows are shown in DB order. After F3 this is moot, but a stable secondary sort `|| b.id - a.id` costs nothing. No change needed in `VoxixApp.tsx:400-410` / `:471-489` — the retry toast logic is correct once the backend stops creating rows.

### Regression tests

**Pure logic (`core/src/service/batch.rs`, new `#[cfg(test)] mod tests`)** — style: existing `service/history.rs:247-391` tests.
1. `safe_wav_name_accepts_bare_voxix_wav` — `"voxix-1796204325.wav"` → true.
2. `safe_wav_name_rejects_traversal_and_garbage` — `"../x.wav"`, `"a/b.wav"`, `"voxix-x.wav\0"`, `"foo.wav"`, `""`, 200-char name → false.
3. `history_mode_header_defaults_to_service_and_parses_gui` — extract the `:329-338`-style parsing into `fn history_mode(headers: &HeaderMap) -> HistoryMode` and test absent → `Service`, `"gui"`/`"GUI"` → `Gui`, `"other"` → `Service`.

**DB-level, in-memory sqlite (`core/src/service/audio_record.rs`, new `#[cfg(test)] mod tests`)** — the function takes `data_dir: &Path`, so point it at a `tempfile::tempdir()`:
4. `save_gui_history_entry_returns_row_id` — two inserts → ids `1`, `2`.
5. `save_gui_history_entry_refuses_legacy_schema` — create table without `client_icon`, call → `Err(contains "missing column")`.

**DB-level (`core/src/managers/history.rs` tests module, extend the existing `setup_conn()` at `:712-736`)**:
6. `unique_file_name_index_rejects_second_insert` — `setup_conn()` + the F3 index; `insert_entry(conn, …)` twice with same `file_name` → second `execute` returns `Err(SqliteFailure(code: ConstraintViolation))`.
7. `save_entry_on_conflict_returns_existing_id` — needs an `AppHandle` (the real `save_entry` emits an event); test the SQL shape via a small `fn insert_or_get_id(conn, …) -> i64` extracted from `save_entry` so it is testable without Tauri. Twice same name → same id, `COUNT(*) == 1`.
8. `migration_9_collapses_same_file_name_failed_rows` — run `MIGRATIONS` against an in-memory DB seeded with rows `(1,"a.wav","")`, `(2,"a.wav","")`, `(3,"b.wav","text")`, `(4,"b.wav","text2")` (the last two must **not** be merged — adjust the migration SQL to only dedupe empty-text pairs *before* creating the unique index, or the index creation will fail on real user DBs that legitimately hold two completed rows for one file — verify against production data first; the user's DB has only empty-text pairs, so this is safe for them).
9. `duplicate_failed_rows_keeps_lowest_id_per_fingerprint` — rows `[(1,"a"), (2,"a-1"), (3,"b"), (4,"b-1"), (5,"c")]` with fingerprints `a≡a-1`, `b≡b-1`, `c` unique → returns `[2, 4]`.

**Integration (optional, needs a running daemon — matches the `tests/` harness style)**:
10. `retry_does_not_create_history_row` — seed one entry, call `retry_history_entry_transcription` with the engine forced to fail (BUG2 condition), assert `SELECT COUNT(*)` unchanged and no new file in `recordings/`.

---

## 6. Hex reference (clone at `/tmp/opencode/hex-src`)

| Concern | Hex | Voxix today |
|---|---|---|
| Does a *failed* transcription create a history row? | **No.** `src/history.rs:131-133`: `/// One retained successful result.` on `HistoryEntry`; `src/history.rs:442-446`: `/// Record one successful result.` on `History::record`; the only production caller `src/dictation/modes/output.rs:407-433` (`record_history`, doc `/// Records one successfully delivered dictation in History`) is reached only after `Delivered`. Transcription errors return at `output.rs:378-382` before any history call. | **Yes** — twice (daemon `batch.rs:474-488`, GUI `actions.rs:1029-1043`). |
| Is audio retention a reason to create a row? | **No.** Audio is a property of a successful entry: `HistoryEntry.recording_bytes` (`history.rs:154-157`), `has_recording()` (`:178-181`); `record_result` writes the recording *into the entry being created* (`:466-471`). | Yes — the stated reason at `actions.rs:1021-1023`. |
| Retry ("Transcribe again") identity | **Keyed on the entry id; updates in place.** `src/rune_ui/history.rs:620-645` spawns `history::recordings::retranscribe(&path, selection)` (`src/history/recordings.rs:161-189`) and stores `Again { id, … }`; result lands via `store.replace_text(id, transcript)` (`rune_ui/history.rs:693-704`) — the old text is pushed into `entry.versions` (`history.rs:168-170`), never a new row. A failed re-transcribe just sets `again.result = Some(Err(..))` (`:273-285`) — no row, no file. | Retry posts the audio as a brand-new job; the daemon has no id to key on; a row + WAV copy per click. |
| Two writers for one store? | **No.** Single process, `History` owns the store; `save_record()` (`history.rs:502`) is the only persistence. | Two processes (GUI + daemon) plain-INSERT into the same SQLite file with no shared key (`audio_record.rs:92-94` only adds WAL + busy_timeout so they don't corrupt each other). |
| Failure persistence semantics | A *save* failure is handled (`history.rs:388-389`, `:554`, `:1130-1140`: "keeping it in memory / will retry") — the store never loses an entry, but never *creates* one for a failed dictation. | n/a |

Net: hex's invariant is "history = successful results, one row per dictation, retry mutates". Voxix's fix (F1–F3) reaches the same invariant with minimal churn: the GUI stays the single writer for GUI dictations; the daemon's row-write becomes an explicit opt-in for SDK clients; the schema enforces one-row-per-file.

---

## 7. Sources

- Code: all `file:line` references above, verified against working tree == HEAD `8719fdf` (`git diff --stat HEAD -- <traced files>` empty); binary/source parity confirmed by `git log --since=<build time> --name-only -- <traced files>` → no changes.
- Live DB: `sqlite3 -readonly ~/.local/share/dev.xix3r.voxix/history.db` (rows, schema, indexes, user_version=8, journal_mode=wal); `…/state/service_history.db` → 0 rows.
- Live FS: `ls --time-style=full-iso ~/.local/share/dev.xix3r.voxix/recordings/`, `xxd -l 64` on each WAV (byte-identical pairs).
- Logs: `~/.local/share/dev.xix3r.voxix/logs/voxix.log` lines 785-816, 1305-1374, 3854-3861; `/tmp/opencode/voxix-firstrun.log:1711`, `:1770`.
- Processes: `ps -o pid,ppid,cmd -p 2437579,2437668`; `/proc/2437668/fd/{1,2,11,12,13}`; `/proc/2437579/fd/{1,2,14}`.
- Hex: `/tmp/opencode/hex-src/src/history.rs`, `src/history/recordings.rs`, `src/rune_ui/history.rs`, `src/dictation/modes/output.rs` (lines cited in §6).
- No web searches were needed; every claim is from the tree, the live DB/FS/logs, or the hex clone.
