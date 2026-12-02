# BUG2 — `model load failed: Model not downloaded` on a model that IS downloaded

**Scope:** full lifecycle trace (catalog seed → download → selection → onboarding → idle unload/reload → dictation load → retry), same-class sweep, hex reference, deterministic fix spec.
**Tree:** `/home/xix3r/voxix` branch `dev` @ `d6fa968`. `git status` shows **no uncommitted changes under `core/`** (only README/docs/tests-env edits + untracked scratch files), so every `file:line` below is the committed tree = the `.deb` (`/usr/bin/voxix`, built 2026-12-02 14:28:57 +0530, `strings` contains all 3 `model load failed` producers).
**Processes (live, untouched):** GUI `2437579 /usr/bin/voxix`; daemon `2437668 /usr/bin/voxix serve --token-stdout always` (child of GUI).

---

## 0. TL;DR

| | |
|---|---|
| **Error producer** | `core/src/managers/transcription.rs:512` (`let error_msg = "Model not downloaded";` at `:511-523`), wrapped by `core/src/service/engine.rs:428` (`"model load failed: {e:#}"`). The lower-case `model load failed:` prefix exists **only** in `core/src/service/` (`engine.rs:428`, `models.rs:527`, `ws.rs:1428`) — it never appears on the GUI-local load path. |
| **Which process raised it** | The **daemon** (`voxix serve`, pid 2437668), not the GUI. Log line `actions.rs:1020` is the GUI relaying the HTTP error from `POST /v1/transcriptions`. |
| **Root cause** | **Two independent in-memory `ModelManager` registries, one per process.** The daemon's registry was built at `08:59:52` (`service/mod.rs:114-117` → `ModelManager::with_context` → `update_download_status()` at `model.rs:688`) **30 s before the download began** (`09:00:22`). The GUI's registry got `is_downloaded=true` at `09:04:19` (`model.rs:1726-1727`); the daemon's was **never refreshed** — the batch route (`batch.rs:418` → `engine.rs:499-504` → `ensure_model_loaded` `:407-429`) never calls `refresh_model_status()` (`engine.rs:610-614`). So the daemon has held `is_downloaded=false` for the model **since process start** and will hold it until it exits. |
| **Why 09:37:51 "succeeded"** | That `Loaded whisper model` line is the **GUI's** engine (`transcription.rs:605`), loaded by `TranscribeAction::start` → `initiate_model_load()` (`actions.rs:615`). It was **never used**: the model is `supports_streaming=false` (catalog `capabilities.streaming=false`, confirmed at load), so `stop()` skips streaming (`actions.rs:652`) and `finalize_stream()` returns `Ok(None)` → **falls through to the daemon batch path** (`actions.rs:856-858`). Every non-streaming dictation on this build is transcribed by the daemon. |
| **Why 09:38:45 failed** | First time the daemon's `load_model` was reached in this session. (The 09:04:21 load was also GUI-side; the first real dictation was 09:37:50-09:38:45.) |
| **Fix** | Refresh the daemon registry from disk on the load path, inside the single loader (`ensure_model_loaded`), **before** consulting `is_downloaded`. 1-line call + a pure-path test. Hex's approach (`is_installed()` as a pure FS predicate at load time) is the pattern; adapt it. |

---

## 1. Verbatim timeline

Sources: `~/.local/share/dev.xix3r.voxix/logs/voxix.log` (survives only from 09:39:42) and the GUI's stdout/stderr capture `/tmp/opencode/voxix-firstrun.log` (complete, 1783 lines). Log timestamps are UTC; on-disk mtimes are +0530.

```
08:59:52  [managers::model]            Seeded 67 catalog model(s) into the registry          (GUI registry)
08:59:52  [managers::transcription]     transcribe-cpp initialized with 1 compute device(s): [CPU (cpu)]
08:59:52  [voxix_app_lib]               voxix service client registered (url recorded; bearer in state dir)
08:59:52  [voxix_app_lib]               Model onboarding is required; forcing main window visible: Choose and install a transcription model before recording.
08:59:52  [voxix_app_lib]               auto-start: daemon ready on port 47832                 ← DAEMON REGISTRY FROZEN HERE (hf_cache empty)
09:00:15  zbus SingleInstance ExecuteCallback (second launch forwarded)
09:00:22  [managers::model]             Downloading HF model xix3r/voxix-cohere-transcribe-03-2026-gguf/cohere-transcribe-03-2026-Q5_K_M.gguf from xix3r/voxix-cohere-transcribe-03-2026-gguf@343942e980e5c80b4585edcd8da1394e7eb297d3 (cohere-transcribe-03-2026-Q5_K_M.gguf)
09:00:22  [managers::model]             HF download attempt 1/4 ... using 4 concurrent stream(s)
09:04:19  [managers::model]             HF model ... downloaded                                           ← GUI registry is_downloaded=true
09:04:19  [managers::transcription]     transcribe.cpp accelerator preference: Auto (applied on next model load)   ← apply_accelerator_settings = a load_model is running (GUI)
09:04:19  [managers::transcription]     ORT accelerator set to: auto
09:04:21  [managers::transcription]     Loaded whisper model '...Q5_K_M.gguf' (requested Auto, gpu_device 0, bound backend 'CPU', supports_streaming=false, ...)   ← GUI process, onboarding eager load
09:09:22  [managers::transcription]     Model idle for 301s (limit: 300s), unloading
09:09:22  [managers::transcription]     Model unloaded due to inactivity (took 183ms)                      ← GUI engine dropped
09:37:31  [shortcut::voxix_keys]        start_voxix_keys_recording requested for binding 'transcribe'   (capture #1)
09:37:33  [shortcut]                    shortcut binding 'transcribe' changed to 'super+/'
09:37:48  [shortcut::voxix_keys]        start_voxix_keys_recording requested for binding 'transcribe'   (capture #2)
09:37:48  [shortcut]                    shortcut capture: unregister 'transcribe' (super+/)
09:37:49  [shortcut]                    shortcut capture: re-register 'transcribe' (super+/)
09:37:49  [shortcut]                    shortcut binding 'transcribe' changed to 'super+/'
09:37:50  [managers::transcription]     transcribe.cpp accelerator preference: Auto (applied on next model load)   ← GUI load_model kicked by TranscribeAction::start
09:37:50  [managers::transcription]     ORT accelerator set to: auto
09:37:50  [ort::logging]                 Discovered OrtHardwareDevice ×3 / Session Options …                    ← ORT session init inside that same GUI load (set_ort_accelerator → ort env init)
09:37:50  [audio_toolkit::recorder]     Using device: Ok("default")
09:37:50  [managers::audio]             Microphone stream initialized in 42.505178ms                      ← DICTATION #1 recording starts (hotkey press, not capture)
09:37:50  [transcribe_cpp]              cohere: fused Q bias into pos_u/pos_v for 48 encoder blocks
09:37:51  [transcribe_cpp]              cohere: promoted 96 conv pointwise weights from F16 → F32 for CPU backend
09:37:51  [managers::transcription]     Loaded whisper model '...Q5_K_M.gguf' (requested Auto, gpu_device 0, bound backend 'CPU', supports_streaming=false, ...)   ← GUI process
09:37:54  [managers::audio]             Microphone stream initialized in 9.630781ms
09:38:45  [actions]                      ERROR Transcription failed: model load failed: Model not downloaded        ← DICTATION #1 result (51 s recording, then daemon batch)
09:38:45  [overlay]                      overlay 'error' …
(09:39:42  voxix.log rotation window begins; log level now DEBUG)
09:41:23  [voxix_keys]                  voxix-keys event: binding=transcribe, hotkey=super+/, state=Pressed
09:41:23  [actions]                      TranscribeAction::start called for binding: transcribe
09:41:23  [managers::audio]             Recording started for binding transcribe
09:41:25  [voxix_keys]                  voxix-keys event: binding=transcribe, hotkey=super+/, state=Released
09:41:25  [actions]                      TranscribeAction::stop called for binding: transcribe
09:41:25  [actions]                      Starting async transcription task for binding: transcribe
09:41:25  [audio_toolkit::utils]         Saved WAV file: ".../recordings/voxix-1796204485.wav"
09:41:25  [reqwest::connect]             starting new connection: http://[::1]:47832/                  ← GUI → DAEMON
09:41:25  [hyper_util…connect]           connecting to [::1]:47832 / connected to [::1]:47832
09:41:25  [hyper_util…pool]              reuse idle connection … (×2)                           ← POST /v1/transcriptions + job poll
09:41:25  [actions]                      ERROR Transcription failed: model load failed: Model not downloaded   ← DICTATION #2, same instant, no load attempted
09:41:25  [managers::history]            Saved history entry with id 7
09:43:42  [managers::transcription]     Model idle for 300s (limit: 300s), unloading              ← GUI engine idle-unloads (it was loaded 09:37:51, last touched 09:38:42)
09:43:43  [managers::transcription]     Model unloaded manually (took 135ms)
```

Corroborating on-disk facts (read-only inspection):
- `~/.local/share/dev.xix3r.voxix/state/discovery.json` → `{"port":47832,"pid":2437668,…}`.
- `state/service_history.db` table `service_history` has **zero rows** → the daemon has never completed a transcription. (The comment at `actions.rs:929-930` says the daemon "writes its own row" on the batch path — it never got that far.)
- GUI `history.db` rows 1–8 all have empty `transcription_text` → every dictation/retry in this session failed.
- `ps -o etimes` → both processes started within 1 s of each other (3049/3048 s at inspection) = the 08:59:52 launch.

**Correction to the brief's narrative:** the "first dictation worked" reading of the 09:37:51 line is wrong. That line is a GUI-side load that preceded the recording at 09:37:50–09:38:45; the dictation itself **failed**. There is no session in which a dictation succeeded on this daemon. The two hotkey changes are **not causal** — see §4.

---

## 2. Full traced flow

### 2.1 Stage map (writer → reader → divergence)

| # | Stage | Writes | Read by the LOAD path | Divergence risk |
|---|---|---|---|---|
| 1 | **Catalog seeding** `model.rs:661` `seed_catalog_models` (`:725`) | In-memory only: `HashMap<String, ModelInfo>` keyed `"{repo_id}/{filename}"` (`:278-283`). Ids come from `core/src/catalog/catalog.json` (entry `models[3]`: `id=xix3r/voxix-cohere-transcribe-03-2026-gguf`, `revision=343942e980e5c80b4585edcd8da1394e7eb297d3`, file sha256 `14d02f1a…`, `size_bytes=1770270208`). **No registry DB exists.** "Selected model" lives only in `settings_store.json.selected_model`. | `get_model_info(id)` `:801-804` (clone from the map) | **Per-process.** Built twice: GUI (`ModelManager::new` `:638`) and daemon (`ModelManager::with_context` `:643`, called from `service/mod.rs:114-117`). Each runs `update_download_status()` once at construction (`:688`). |
| 2 | **Download** `download_model` `:1805-1811` → `download_hf_model` `:1462-1734` | Disk: hf-hub writes blob → snapshot symlink → `refs/<sha>` (`core/crates/hf-hub/src/api/tokio.rs:1000-1008`). Memory (**GUI only**): `cleanup.disarmed=true; self.update_download_status()?` `:1726-1727` → `is_downloaded=true` (`:925-928`), then `model-download-complete` event `:1729-1731`. | `update_download_status` re-derives from disk: `hf_cached_path_for_app(...).is_some() \|\| hf_cached_path(...).is_some() \|\| models_dir/filename.exists()` `:925-928` | **Completion is written by the download task into the GUI's registry only.** No IPC to the daemon. The daemon's registry is a snapshot of an empty `hf_cache`. |
| 3 | **Verification/selection** ("In Use"): Tauri `set_active_model` `commands/models.rs:168-175` → `switch_active_model` `:100-164` | Disk: `settings.selected_model=id; onboarding_completed=true` via `write_settings` `:128-131`. Memory (GUI): eager `transcription_manager.load_model` `:155` (GUI engine). Gate at `:116-118` reads GUI registry `is_downloaded`. | Daemon reads `selected_model` **fresh from file** on every call (`runtime_context.rs:302-317` → `SettingsRepository::load` `settings.rs:1051` → `fs::read_to_string` `:1047`). | Settings are shared and always fresh → the daemon **knows the id**. But it does **not** re-derive `is_downloaded`. Tray path: `tray.rs:283` filters on the same GUI flag. |
| 4 | **Onboarding completion** | `settings_store.json.onboarding_completed=true` (`commands/models.rs:129`; also `model.rs:2299/2328` in tests). Gates: startup window forcing (`lib.rs:28`, `:142` `any(is_downloaded)`), `reconcile_selected_model_if_needed` `model.rs:1080-1111` (clears both if selected not downloaded), `model_readiness.rs` deliberately ignores it. | Daemon: not consulted. | None for the load path (it is bookkeeping only). |
| 5 | **Idle unload → reload** (`transcription.rs:307-366` watcher; `unload_model` `:418-449`) | Clears **only** `engine=None` and `current_model_id=None` `:422-430`; emits `model-state-changed/unloaded`. **Does not touch `ModelManager` at all.** | Next load recomputes nothing from disk; it reads the registry flag `:506-511`. | **H3 refuted**: idle unload cannot flip `is_downloaded`. But note each process has its **own** idle watcher and its own `last_activity`; the daemon's engine was never loaded, so this is moot here. |
| 6 | **Dictation load (non-streaming)** `actions.rs:848-861` | — | `inproc::transcribe_batch` `:72-112` → HTTP `POST {base}/v1/transcriptions` `:134` → daemon `batch.rs:418` `engine.batch_transcribe` → `engine.rs:499-504` `ensure_model_loaded(None)` → `:407-429` `load_model(&target)` → `transcription.rs:476-523` **`:511 if !model_info.is_downloaded` → `:512 "Model not downloaded"`**. | **The reader is the daemon's registry; the writer was the GUI's registry.** This is the bug. |
| 6b | **Dictation load (streaming models)** `actions.rs:652-653` `start_stream` | — | GUI in-process `run_stream_worker` `transcription.rs:814+` → GUI engine. | Streaming models never touch the daemon → **never see this bug**. Explains why it was not caught with a streaming-capable model. |
| 7 | **Retry** `commands/history.rs:77-115` → `:98 inproc::transcribe_batch` | — | Identical to #6 (daemon). Comment at `:96-97` says so explicitly. | Same failure, by construction. |
| 8 | **Accelerator / hotkey change** `shortcut/mod.rs:1623-1661` | Disk: `write_settings`; memory: `reload_model_on_next_use=true` `:1627` (GUI TM only). | Daemon reads accelerator settings fresh from file at `load_model_with_device` → `apply_accelerator_settings` `transcription.rs:490`, `:565-569`. | No flag drift (pure file → read). Hotkey change writes `hotkeys.*` only. **Not causal.** |

### 2.2 Dictation path, file:line (this build, this model)

```
hotkey super+/ (voxix-keys) → rdev
└─ TranscribeAction::start                         actions.rs:572
   ├─ validate_selected_model_ready                 actions.rs:579 → model_readiness.rs:31-61
   │    reads GUI registry (is_downloaded=true) + get_model_path OK → passes
   │    (its error string is MODEL_NOT_READY_ERROR "Choose and install a transcription model before recording." model_readiness.rs:6-7 — NOT our error)
   ├─ ensure_microphone_permission                  actions.rs:601
   ├─ tm.initiate_model_load()                      actions.rs:615 → transcription.rs:723-750
   │    └─ thread → load_model(selected_model)     transcription.rs:743 → :476 → :485-720
   │         apply_accelerator_settings             transcription.rs:490  ← the two 09:37:50 INFO lines
   │         get_model_info → is_downloaded (GUI)    transcription.rs:506-511  PASS
   │         get_model_path → hf snapshot symlink    model.rs:2149-2173
   │         Model::load_with … "Loaded whisper model" transcription.rs:605-615   ← 09:37:51
   ├─ model_supports_streaming = false               actions.rs:641-644 (catalog caps.streaming=false; runtime reconcile :598-604 confirms)
   ├─ (no start_stream)                              actions.rs:652
   └─ recording …                                    09:37:50 → 09:38:45
TranscribeAction::stop                               actions.rs:754
   └─ tm.finalize_stream() → Ok(None)                actions.rs:848-855  (no active stream)
      └─ service::inproc::transcribe_batch(&ah, &samples)   actions.rs:856-858
           encode WAV → reqwest POST http://[::1]:47832/v1/transcriptions   inproc.rs:89, :134
           poll job → Err(message)                   inproc.rs:96-111
DAEMON (pid 2437668)
  POST /v1/transcriptions                            batch.rs (route table routes.rs)
   └─ spawn_blocking(engine.batch_transcribe)        batch.rs:418
      └─ ensure_model_loaded(None)                   engine.rs:499-504
          target = settings.selected_model (file)    engine.rs:410-414
          needs_load = !is_model_loaded() = true     engine.rs:415-421
          load_model(&target)                        engine.rs:426-428
           └─ get_model_info → is_downloaded == false (daemon registry, frozen since 08:59:52)
                                                     transcription.rs:506-511
              emit loading_failed "Model not downloaded"   transcription.rs:512-522
          map_err "model load failed: {e:#}"        engine.rs:428
      → BatchJob Failed{engine_error, retryable:true}  batch.rs:429-441  (log::error! target service::batch :430 — never reaches the GUI log file)
GUI
  error!("Transcription failed: {}", err)            actions.rs:1020  ← the user's line
  history entry with empty text                      actions.rs:1029-1043
  emit "transcription-error" + error overlay         actions.rs:1044-1053  ("modelLoad failed: Model not downloaded" + Retry)
```

### 2.3 Every producer of the string and which fired

| Producer | Exact text | Reached via | Fired at 09:38:45? |
|---|---|---|---|
| `managers/transcription.rs:512` | `Model not downloaded` (bare) | `load_model_with_device` `:485`; callers: GUI `initiate_model_load` `:743`, `switch_active_model` `commands/models.rs:155`; daemon `ensure_model_loaded` `engine.rs:427` | **Yes — in the daemon**, then wrapped by `engine.rs:428` |
| `commands/models.rs:117` | `Model not downloaded: <id>` | `switch_active_model` (Tauri command / tray) | No (no id suffix; error text differs) |
| `model_readiness.rs:6-7` | `Choose and install a transcription model before recording.` | `TranscribeAction::start` gate `actions.rs:579` | No (recording started; also never wrapped as `model load failed`) |
| `managers/model.rs:2155` | `Model not available: <id>` | `get_model_path` | No |
| `service/engine.rs:428` | `model load failed: {e:#}` | `ensure_model_loaded` | **Wrapper** (adds the prefix) |
| `service/models.rs:527` | `model load failed: {e}` | SSE `POST /v1/models/{id}/prepare` | No (GUI never calls `/v1/models*` — grep: zero callers outside `core/src/service/`) |
| `service/ws.rs:1428` | `model load failed: {e}` | WS stream start | No (not a WS session) |
| `service/models.rs:476-477` + `:561-579` | `model is not installed locally and the service downloads nothing` (`model_not_ready`) | `prepare` when `!is_downloaded` | No (text differs) — but **same stale flag**, see §3 |

The decisive discriminator: the user's text carries the `model load failed:` prefix, which only the service layer adds. Therefore the raising `load_model` ran in the daemon.

### 2.4 Hypotheses from the brief

- **H1 (readiness gate false-negative):** refuted. `validate_selected_model_ready` passed (recording proceeded); its error text differs; and against the real layout `hf_private_cached_path` resolves (reproduced below).
- **H2 (different root / path recomputed differently after re-scan):** refuted for the *path* — both processes use the same `hf_cache_for_app` root (`private_hf_cache_dir` `model.rs:27-31` = `<app_data_dir>/hf_cache`, same `data_dir` for both) and the same resolver. The divergence is the **flag**, not the path.
- **H3 (idle unload clears a downloaded flag):** refuted. `unload_model` `transcription.rs:418-449` touches only `engine` / `current_model_id`.
- **H4 (retry uses a different resolution chain):** refuted as a *cause*; retry and live dictation share `inproc::transcribe_batch` by design (`history.rs:96-98`). Retry fails for the same reason.
- **Actual cause (not in the list):** per-process registry snapshot + a load path that trusts the flag without re-deriving it.

Path-resolution reproduction against the live layout (shell, read-only):
```
refs/343942e980e5c80b4585edcd8da1394e7eb297d3 → 343942e980e5c80b4585edcd8da1394e7eb297d3
snapshots/343942e…/cohere-transcribe-03-2026-Q5_K_M.gguf exists → TRUE   (symlink → ../../blobs/14d02f1a…)
stat -L size = 1770270208 == catalog size_bytes ; blob name == catalog sha256
```
So `update_download_status()` **would** set `is_downloaded=true` in the daemon if anything ever called it there.

---

## 3. Root cause + contributing factors

**Root cause.** `ModelInfo.is_downloaded` is a per-process in-memory cache of a filesystem fact (`model.rs:123`, `:628`). It is written by the GUI's download task and by any `update_download_status()` call, but the daemon's only refresh points are the `/v1/models*` HTTP handlers (`service/models.rs:130,155,174,274,288` → `engine.rs:610-614`), none of which the GUI's dictation path touches. `ManagersEngine::ensure_model_loaded` (`engine.rs:407-429`) consults `load_model` → `get_model_info().is_downloaded` without refreshing. Invariant violated: **"a model whose complete artifact is on disk is reported downloadable by every process that can load it."**

**Contributing factors**
1. `TranscribeAction::start` loads a full copy of the model in the GUI (`actions.rs:615`) that non-streaming dictation then ignores (`:856-858`). The 09:37:51 log line therefore *looks* like a successful dictation-time load and misled the field report; it also burns ~1.7 GB RSS in the GUI for nothing.
2. Daemon-side `log::error!` (`batch.rs:430`) and `eprintln` are piped and drained at `DEBUG` (`lib.rs:336-345`), so the daemon's own failure line is invisible at the default level. Zero `service::` lines exist in the GUI log.
3. `refresh_download_status_and_reconcile_selection` (`model.rs:1113-1120`) is wired only into the GUI gate (`model_readiness.rs:48`). If the daemon ever ran `reconcile_selected_model_if_needed` on its stale registry, it would **clear the user's selection and onboarding flag** (`:1097-1108`) — a latent second bug (see §3.1 row E).
4. The `.deb` is a fresh install, so daemon start strictly precedes the first download. On an upgrade install with a pre-existing `hf_cache`, the daemon would see the model at startup and the bug would hide — which is why it survived to release.

---

## 4. Why 09:37:51 "succeeded" and 09:38:45 failed

Nothing flipped between them. The daemon's flag was `false` for the entire process lifetime; the GUI's was `true` since 09:04:19. The two timestamps are two different processes:

- **09:37:51** — GUI `load_model` via `initiate_model_load` (kicked at `actions.rs:615` when the hotkey fired at 09:37:50). Success is logged from the GUI.
- **09:38:45** — the recording stopped; `finalize_stream()` had no stream; the GUI posted the audio to the daemon; the daemon's `ensure_model_loaded` hit its frozen registry and refused instantly (no `Starting to load model` line, same second as the POST).

Checked and excluded, in the 09:37:49 → 09:38:45 window:
- **Hotkey change ×2** (`shortcut/mod.rs` binding commands): writes `hotkeys.*` to settings only. The 09:37:50 ORT lines are a **consequence** of the GUI `load_model` at 09:37:50 (`apply_accelerator_settings` → `accel::set_ort_accelerator` `transcription.rs:1877` initialises the ORT env), not of the hotkey change — the first hotkey change at 09:37:33 produced **no** ORT lines.
- **Accelerator re-scan**: not a re-scan at all; no `/usr/lib/voxix` artifact check is involved in `is_downloaded` (it is a pure path probe `model.rs:925-928`).
- **Idle unload**: GUI engine was loaded the whole time (idle-unloads only at 09:43:42). Daemon engine never loaded.
- **Settings rewrite**: `selected_model`/`onboarding_completed` unchanged (`settings_store.json` inspection: both correct).
- **History insert / overlay show**: pure GUI side effects after the error.

---

## 5. Same-class issues found (sweep of every "is it downloaded?" check)

Legend — **trusts**: `G` = GUI-process registry flag, `D` = daemon-process registry flag, `FS` = filesystem probe at use time.

| # | Check | file:line | Trusts | Exposure to "downloaded-but-reported-missing" | Covered by fix? |
|---|---|---|---|---|---|
| A | `load_model_with_device` gate | `transcription.rs:511` | caller's process flag | **The bug** (daemon instance). GUI instance is always fresh because the download task writes into the same registry. | **Yes** (fix #1 refreshes before this read in the daemon) |
| B | `ManagersEngine::ensure_model_loaded` | `engine.rs:407-429` | D | Entry point for batch (`:503`), WS start (`ws.rs:1420`), prepare (`models.rs:507`), `model_select` (`engine.rs:711`). Only `GET /v1/models*` refreshes beforehand (`models.rs:130/155/174`); POST prepare, batch, WS, select do **not**. | **Yes** — fix #1 is placed inside this function, so all four callers are covered |
| C | `put_selected` (`PUT /v1/models/selected`) | `service/models.rs:394` | D | Third-party clients get `409 model_not_ready` for an installed model | Covered transitively if the client did a GET first; **own fix** recommended: call `refresh_model_status()` at the top of `put_selected` (1 line) |
| D | `download_model` (`POST /v1/models/{id}/download`) | `service/models.rs:255-283` | D (no refresh before the `is_downloaded`/`is_downloading` branches at `:273-283`) | A second client asking to "download" an already-present model gets `202` and a spurious managed download instead of `200 completed` | **Own fix**: move `refresh_model_status()` above `:255` |
| E | `model_select` | `engine.rs:688-694` | D | `model_not_ready` + selection revert | Covered by fix #1 (`:711` goes through `ensure_model_loaded`) |
| F | `model_ready` | `engine.rs:591-608` | D + `is_model_loaded` | Session handshake may report not-ready | Not on the load path; refresh inside `ensure_model_loaded` fixes it on the next call. **Optional** 1-line refresh |
| G | `negotiated_streaming_mode` | `engine.rs:553-568` | D (`supports_streaming`) | Capability flag, not availability; catalog-seeded so correct | n/a |
| H | `reconcile_selected_model_if_needed` | `model.rs:1080-1111` | current process flag | **Latent, worse**: if ever invoked on the daemon with the stale flag it **clears `selected_model` and `onboarding_completed` on disk** (`:1104-1108`) → GUI onboarding re-opens. Currently only called on the GUI (`:692`, `:793`, `model_readiness.rs:48`), so not triggered today. | Guarded by fix #1 (flag fresh) + rule in §6 |
| I | `validate_selected_model_ready` (GUI gate) | `model_readiness.rs:31-61` | G + `get_model_path` | Robust: on any miss it re-derives (`:48`). But its reconcile path is H — on the GUI that is correct | n/a |
| J | `switch_active_model` (Tauri/tray) | `commands/models.rs:116` | G | GUI only; writer is the same registry | n/a |
| K | Tray "downloaded" list | `tray.rs:283` | G | GUI only | n/a |
| L | `get_model_path` | `model.rs:2149-2192` | flag then FS | Read after the gate; ordering differs from `update_download_status` (shared-cache-first at `:2168` vs private-first at `:926-927`). Can only matter if **both** caches hold different files of the same repo+name; cosmetic | **Optional**: align order to private-first for determinism |
| M | Startup `any(is_downloaded)` window forcing | `lib.rs:142` | G | GUI only | n/a |
| N | Accelerator (CUDA/Vulkan/OpenVINO/CPU, `transcribe_gpu_device`) | write `shortcut/mod.rs:1637/1649/1658`; read `transcription.rs:565-569`, `:1862-1878` | `settings_store.json`, re-read from disk on every load in both processes | **Not exposed** — no cached flag | n/a |
| O | Post-process / LLM | `actions.rs:522-561` → `post_process_transcription(&settings,…)` | settings; remote HTTP LLM | No local asset with download-then-flag → **not exposed** | n/a |
| P | VAD model | `managers/audio.rs:525-544`, candidates `:269` | bundled resource path probe at use | **Not exposed** (FS at use) | n/a |
| Q | hf_cache resolution across quant variants (Q4 vs Q8, GGUF) | `hf_private_cached_path` `:420-443`, `hf_cached_path` `:398-418`, `get_model_path` `:2166-2192`, discovery `:1340-1414`, `pick_hf_revision` `:1445-1456` | FS | Same `repo_id/revision/filename` triple is used by the downloader (`download_hf_model` `:1555-1559` uses `Repo::with_revision(repo, Model, revision)` with the catalog revision; filename `:1592`) and by the resolver → **no path disagreement**. Alternate quants discovered in cache are registered with `is_downloaded:true` (`:1383`) but then re-derived by `update_download_status` — correct because the resolver is the same. Edge: `pick_hf_revision` prefers `refs/main`; a cache populated by a third-party tool under `main` only is handled by the `revision != "main"` fallback at `:436-442`. **Not exposed.** | n/a |
| R | hf-hub `CacheRepo::get` semantics | `core/crates/hf-hub/src/lib.rs:141-151` | FS (`refs/<rev>` read + `pointer_path.exists()`) | Requires **both** `refs/<rev>` and the snapshot pointer. Downloader writes blob → pointer → ref in that order (`api/tokio.rs:1000-1008`), so a completed download always satisfies both. Known upstream race hf-hub#245 (non-atomic `refs` rewrite) affects branch revisions rewritten *on every load* by hf-hub ≥1.0; VoxiX pins SHAs and uses vendored 0.5.0, and `create_ref` is called only on download → **not exposed**. | n/a |

Summary: the bug class is exactly "a per-process cached filesystem fact read without re-derivation". It is confined to the daemon (`D` rows). Rows A, B, E are fixed by #1; C, D need one line each; F, L optional.

---

## 6. Fix spec

### Invariant
> **A model whose complete, verified artifact is resolvable on disk is never refused by `load_model` in any process.** Equivalently: `is_downloaded` is *derived from the filesystem at the point of use* in the daemon, never trusted as a cross-process fact.

### Fix #1 (primary, minimal, deterministic) — refresh inside the single loader

`core/src/service/engine.rs`, `ManagersEngine::ensure_model_loaded`, before the `needs_load` computation:

```rust
    fn ensure_model_loaded(&self, model: Option<&str>) -> Result<EngineMediaFacts, String> {
        // Resolve the target model id (session snapshot → None means the
        // selected model; empty is the same default).
        let selected = self.settings.settings().selected_model;
        let target = model
            .filter(|m| !m.is_empty())
            .unwrap_or(&selected)
            .to_string();
+        // `is_downloaded` is a per-process cache of a filesystem fact. The GUI
+        // (or another client) may have installed a model after this process
+        // built its registry, so re-derive from disk before trusting the flag —
+        // never refuse a load for an artifact that is on disk (BUG2).
+       self.refresh_model_status();
        let needs_load = !self.transcription_manager.is_model_loaded()
```

Why here and not elsewhere:
- It is the **only** funnel through which the daemon loads (`batch.rs:418` → `:503`, `ws.rs:1420`, `models.rs:507`, `engine.rs:711`), so one call covers all four entry points.
- It runs **before** `load_model` → `transcription.rs:511`, i.e. before the flag is read. No race: `update_download_status()` takes `available_models` lock, probes paths, releases (`model.rs:911-999`); `load_model` re-acquires and clones (`get_model_info` `:801-804`). The flag is fresh for this load.
- Cost: one `read_to_string` + one `exists()` per catalog HF entry (67) per load → sub-millisecond, and only on a load (which is a multi-second operation anyway). It is not on the per-chunk decode path.
- It also refreshes `supports_streaming` consumers? No — `update_download_status` only touches `is_downloaded/is_downloading/partial_size`; capability reconcile stays at `:598-604`. Good: no behaviour change for streaming.

### Fix #2 — same class, one line each (service/models.rs)

```rust
 pub async fn put_selected(...) -> Response {
+    state.engine.refresh_model_status();
     let load = match request.load.as_deref().unwrap_or("eager") {
```
```rust
 pub async fn download_model(...) -> Response {
     let id = crate::service::routes::decode_model_id(&id);
+    state.engine.refresh_model_status();
     let Some(info) = state.engine.model_info(&id) else {
```

### Fix #3 (regression guard, pure logic, no Tauri) — `core/src/managers/model.rs` tests

Two tests, using the existing `test_registry_with_context` (`:1123-1137`) and `RuntimeContext::file` pattern (`:2296`):

```rust
    /// Regression (BUG2): a registry built while the artifact was absent must
    /// flip to downloaded once the HF cache layout appears on disk — this is
    /// exactly what the daemon's registry sees after the GUI downloads.
    #[test]
    fn update_download_status_recovers_model_installed_after_startup() {
        let temp = TempDir::new().unwrap();
        let ctx = Arc::new(RuntimeContext::file(temp.path().to_path_buf(), None));
        let repo_id = "org/repo";
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let filename = "model-Q5_K_M.gguf";
        let id = format!("{repo_id}/{filename}");

        // Seeded as a not-downloaded HF catalog entry (startup state).
        let mut entry = readiness_test_model(&id, false);
        entry.filename = filename.to_string();
        entry.source = ModelSource::HuggingFace { repo_id: repo_id.to_string(), revision: revision.to_string() };
        let manager = ModelManager::test_registry_with_context(ctx, HashMap::from([(id.clone(), entry)]));
        assert!(!manager.get_model_info(&id).unwrap().is_downloaded);

        // Simulate hf-hub's completed download: blob, snapshot symlink, ref.
        let repo_dir = temp.path().join("hf_cache").join(format!("models--{}", repo_id.replace('/', "--")));
        let blob = repo_dir.join("blobs").join("deadbeef");
        fs::create_dir_all(repo_dir.join("blobs")).unwrap();
        fs::create_dir_all(repo_dir.join("snapshots").join(revision)).unwrap();
        fs::create_dir_all(repo_dir.join("refs")).unwrap();
        fs::write(&blob, b"gguf").unwrap();
        std::os::unix::fs::symlink(
            std::path::Path::new("../../blobs").join("deadbeef"),
            repo_dir.join("snapshots").join(revision).join(filename),
        )
        .unwrap();
        fs::write(repo_dir.join("refs").join(revision), revision).unwrap();

        // The daemon's load path does this before consulting the flag.
        manager.update_download_status().unwrap();

        let info = manager.get_model_info(&id).unwrap();
        assert!(info.is_downloaded, "artifact on disk must be reported downloaded");
        assert!(manager.get_model_path(&id).is_ok());
    }

    /// The load path must consult the filesystem, not a stale flag: after the
    /// refresh above the selection must survive reconciliation (it would be
    /// cleared if the flag stayed false — see reconcile_selected_model_if_needed).
    #[test]
    fn reconcile_keeps_selection_once_artifact_appears() {
        // same setup as above with settings.selected_model = id, onboarding_completed = true
        // manager.reconcile_selected_model_if_needed().unwrap();
        // assert selected_model == id && onboarding_completed
    }
```

(`readiness_test_model` is the existing helper at `model.rs:~2270`; it yields `ModelSource::Local`, hence the explicit `source` override.)

**Regression proof:** on the current tree the first test still passes (it tests `update_download_status`, which is already correct). The *behavioural* regression test must target the funnel. Add to `core/tests/service_m3.rs`-style harness (the M-suite already drives the HTTP API against a real `ManagersEngine`? — if it uses `TestEngine`, add a unit test on `ManagersEngine` instead):

```rust
// core/src/service/engine.rs #[cfg(test)]
// Build a ManagersEngine over a RuntimeContext::file temp dir whose registry was
// constructed BEFORE the artifact was created, then call
// EngineRuntime::ensure_model_loaded(&engine, Some(&id)) and assert the error is
// NOT "model load failed: Model not downloaded" (it may legitimately fail later
// at GGUF decode with a fixture file; the gate must pass). Without fix #1 this
// returns the BUG2 string and the test fails.
```

### Fix #4 (hardening, recommended but separable) — stop loading the model in the GUI for non-streaming dictations

`actions.rs:615` `tm.initiate_model_load()` should be skipped when `!model_supports_streaming` (move the `selected_model_info` lookup above it). Rationale: `stop()` will route to the daemon anyway (`:856-858`); the GUI copy is ~1.7 GB RSS for nothing, and its `Loaded whisper model` log line is what made this bug look like a flapping load. **Behaviour change**: none for the transcript (the daemon still loads). Keep the VAD preload. This is the "hex: don't keep two copies" principle — see §7.

### Rule to add to the daemon (prevents row H)
Never call `reconcile_selected_model_if_needed()` on the daemon's registry unless `update_download_status()` ran in the same call — `refresh_download_status_and_reconcile_selection` (`model.rs:1113`) already encodes this order; use only that.

### Live check (after the fix is built into the `.deb`)
1. Fresh install, start app (daemon autostarts with an empty `hf_cache`), download the Cohere Q5_K_M model, select it.
2. `journal`/`voxix.log`: confirm `auto-start: daemon ready` precedes `HF model … downloaded` (reproduces the ordering).
3. Dictate (non-streaming model). Expect `Transcription completed` and a row in `state/service_history.db` (`sqlite3 … 'select count(*) from service_history'` ≥ 1). Before the fix this count is 0 and the toast reads `model load failed: Model not downloaded`.
4. Hit Retry from History on a deliberately-failed entry → same path → succeeds.
5. Raise the log level and confirm the daemon line `service::batch … engine failure` is absent.

---

## 7. Hex reference (mandatory comparison)

Hex (`/tmp/opencode/hex-src`) stores nothing but the file and resolves everything at use:

- **Path resolution is a pure function of the definition**: `model_path(model)` `src/transcription/models.rs:462-476` (managed dir, else adopted in-place candidate).
- **Installed = filesystem predicate at call time**: `is_installed()` `:489-501` — `fs::metadata(path)?.len() == artifact.bytes`, no cached boolean. Verified via a receipt next to the file (`is_verified` `:503-514`, `verify_installed_at` `:532-549`).
- **Readiness is derived, not stored**: `readiness.rs:26-40` computes `installed = is_installed(...)` on every call.
- **The loader checks presence at load time**: `local_transcriber.rs:455-470` — `if !is_installed(&definition, …) { bail }` then `model_path()` then `Model::load_with`. Same in `file_transcript.rs:159` and `preparation.rs:209`.
- Hex's transcription engine runs **in-process** (`engine.rs` worker threads; no daemon) — so it never has a second registry to drift.

**Verdict: adapt hex's approach.** VoxiX legitimately has a daemon (the GUI/daemon split is a product decision), so "evaluate `is_installed` inline" must become "re-derive the flag from disk at the single load funnel" — which is fix #1 and is what hex proves works in this exact domain. The deeper alignment (fix #4) is hex's "one engine, one model copy": don't load the model in the GUI when the daemon will transcribe. Not adopting hex's byte-size receipt check here: VoxiX's hf-hub layout already pins content by SHA-named blob + `refs/<sha>`, so `CacheRepo::get` succeeding is an equivalent integrity proof for this path.

---

## 8. Sources

Code (this repo, cited inline): `core/src/managers/model.rs`, `core/src/managers/transcription.rs`, `core/src/model_readiness.rs`, `core/src/commands/models.rs`, `core/src/commands/history.rs`, `core/src/actions.rs`, `core/src/shortcut/mod.rs`, `core/src/runtime_context.rs`, `core/src/settings.rs`, `core/src/lib.rs`, `core/src/service/{mod,engine,batch,models,ws,inproc}.rs`, `core/src/catalog/catalog.json`, `core/crates/hf-hub/src/{lib.rs,api/tokio.rs}` (vendored hf-hub 0.5.0; `core/Cargo.toml:97` path dependency).

Hex: `/tmp/opencode/hex-src/src/transcription/{models.rs,readiness.rs,local_transcriber.rs,file_transcript.rs,preparation.rs}`.

Live evidence (read-only): `/tmp/opencode/voxix-firstrun.log` (GUI stdout/stderr, complete), `~/.local/share/dev.xix3r.voxix/logs/voxix.log`, `state/discovery.json`, `state/service_history.db`, `history.db`, `settings_store.json`, `hf_cache/models--xix3r--voxix-cohere-transcribe-03-2026-gguf/{blobs,refs,snapshots}`, `/proc/{2437579,2437668}/{cmdline,fd}`.

External:
- Hugging Face hub cache layout (refs = commit hash of a reference; blobs = real files named by hash; snapshots = symlinks to blobs, one dir per revision): https://github.com/huggingface/huggingface_hub/blob/main/docs/source/en/guides/manage-cache.md (lines 54-94 of the raw file; fetched 2026-12-02). Mirrors the vendored `CacheRepo::get` implementation, `core/crates/hf-hub/src/lib.rs:141-199`.
- `hf_hub::CacheRepo::get` — "Will return `None` if file is not already present in cache": https://docs.rs/hf-hub/0.4.3/hf_hub/struct.CacheRepo.html. `ApiRepo::get` = cache hit else **download** (network): vendored `api/tokio.rs:872-878` — hence VoxiX correctly uses `Cache::repo(..).get()` and never `ApiRepo::get()` on the load path.
- Completed-download guarantee: vendored `api/tokio.rs:1000-1010` (blob rename → `symlink_or_rename` → `create_ref`) — both conditions of `get()` are satisfied by a completed download.
- Known upstream issue of the same *shape* (cached file reported missing): huggingface/hf-hub#245 "Concurrent loads of a cached file can read an empty refs/<branch>…" https://github.com/huggingface/hf-hub/issues/245 — applies to hf-hub ≥1.0 branch revisions rewritten per load; not applicable to VoxiX (SHA-pinned, vendored 0.5.0). Inverse issue: #129 "ApiRepo unnecessary downloads" https://github.com/huggingface/hf-hub/issues/129.
- Note: `websearch` returned HTTP 402 during this session; the HF docs page at `huggingface.co/docs/.../guides/cache` 404'd, so the GitHub-sourced doc above is the citation.
