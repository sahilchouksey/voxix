# Progress — Self-Healing Hyprland Hotkey Sink

Spec: /tmp/opencode/voxix-hotkey-sink-self-heal-spec.md (delta to /tmp/opencode/voxix-model-onboarding-spec.md)

## Context reads
- [x] Both specs re-read in full (contracts locked)
- [x] linux_hotkey_sink.rs (847L), shortcut/mod.rs (1121L), tauri_impl.rs, voxix_keys.rs, rdev_backend.rs, handler.rs, commands/mod.rs, lib.rs key regions, settings.rs/model.rs regions, secure_input.rs gate, settingsStore.ts, VoxixApp.tsx, HotkeySinkSection.tsx, en/translation.json, check-translations.ts, modelStore (pending)

## CHECKPOINT (compiling, unwired) — 2026-11-28

Goal reached: a coherent COMPILING checkpoint so the onboarding subagent can proceed
independently. `cargo check -p voxix` is GREEN; zero warnings in the two changed
files. The feature is UNWIRED (manager never instantiated; bulk initializers
unchanged) → zero runtime behavior change.

Modified in this checkpoint (only these two files):
- `core/src/shortcut/linux_hotkey_sink.rs` (untracked, ~2890L): Parts 1–3 complete
  - Part 3 landed: `session_type()`, free functions `get_info`/`apply`/`remove`
    (the 3 existing tauri commands now resolve), `DiagnosticRemoveOutcome`,
    manager methods `tracked_ownership` / `diagnostic_apply` (passive, "diagnostic"
    reference) / `diagnostic_remove` (Owned + unreferenced + fresh-exact only).
  - First full compile pass fixed 23 pre-existing errors: `ChangeOutcome` enum
    moved out of impl to module scope; `HyprBind` made `pub(crate)` (was exposed
    through `pub(crate)` items); unix-only event-socket code gated `#[cfg(unix)]`
    (`std::os::unix::net::UnixStream`, `EventConnection`, `connect_event_socket`,
    `next_event` stub on non-unix); `XDG_RUNTIME_DIR` `Some`→`Ok`; missing `{}`
    format arg in verify_applied_locked; borrow restructures in `ensure_locked`
    (tracked arm + generation capture), `release_locked`, `release_reference_only`
    (spec/display/ownership captured before mutating); `pre.map(Ok)` in
    `reconcile_locked`; `reclassify_locked` SinkError→HotkeySafetyError conversion;
    `reconcile_active_shortcuts`/`check_health`/`handle_disconnect` `return None`
    blocks restructured; `tracked_ownership` temporary lifetime; non-exhaustive
    ownership match wildcard.
- `core/src/shortcut/mod.rs`: Phase B minimum only — `register_shortcut_unchecked`
  / `unregister_shortcut_unchecked` (`pub(crate)`, `&ShortcutBinding` params,
  clones at owned-backend dispatch); `register_shortcut`/`unregister_shortcut`
  now delegate to them (identical behavior). No routing/persistence changes;
  bulk initializers unchanged.

Verified: `cargo check -p voxix` exit 0; live runtime sink still active
(`hyprctl binds -j` → `slash / exec / /bin/true / non_consuming:false`);
`git status` shows only the pre-existing dirty set + these edits.

Known deferred work (next session), in priority order:
1. **CRITICAL same-id transaction defect** in `change_binding_transaction`:
   in this codebase `change_binding` keeps `old.id == new.id`, so step 5 inserts
   `bindings_by_id[new.id]` then `release_reference_only(&old.id)` removes that
   SAME mapping and drops a reference from the NEW sink → new sink unbound right
   after "success". Fix: split `ensure_locked` → `ensure_key_locked(state, spec,
   reference, record_binding)`; new `drop_sink_reference(state, key, reference)`
   (no by-id lookup); reimplement `release_locked` on top; delete
   `release_reference_only`; rewrite transaction with same-effective-key skip +
   swap-mapping-then-drop-old flow.
2. `raw_by_id` not populated for non-sink bindings in `register_checked`/
   `resume_binding` (shutdown would rebuild with `raw = id`).
3. `unregister_active(state, manager, all: bool)` → explicit-id list +
   `active_sink_ids` helper.
4. Phase B remainder: checked register/unregister routing, per-binding
   `init_shortcuts`, `change_binding` through the transaction, suspend/resume,
   post_process via checked path, backend start-without-registrations.
5. Phase C: `model_readiness.rs`, commands strict 5-step order +
   `ShortcutsInitResult`, lib.rs `manage_state::<Arc<HotkeySinkManager>>` /
   Exit / collect_events. (lib.rs overlaps the onboarding agent — coordinate.)
6. Phase D: frontend defer-init + `hotkey-safety-changed` listener + banner,
   i18n 24 locales, bindings.ts via Specta regen.
7. Phase E: 14 Rust fake-control scenarios + command/frontend tests.
8. Phase F: validation gates. Phase G: live 10-scenario + .deb + health gate.
   Phase H: verification doc.

## Phases
- [x] A. linux_hotkey_sink.rs rewrite: types, HyprlandControl trait, SinkKey/SinkSpec/SinkOwnership/SinkState/DesiredSink, classification over ALL matches, is_printable_key/sink_spec, HotkeySinkManager (ensure/release/reconcile/shutdown/monitor), Specta types + event, 3 diagnostic commands routed through shared classification — FILE COMPLETE AND COMPILING; semantic defects 1–3 above remain
- [ ] B. shortcut/mod.rs: unchecked primitives ✅ (done), checked register/unregister, per-binding init_shortcuts, change_binding_transaction, suspend/resume, post_process via checked path; backend start-without-registrations
- [ ] C. model_readiness.rs (validate_selected_model_ready), commands/mod.rs strict 5-step order + ShortcutsInitResult, lib.rs manage/Exit/collect_events
- [ ] D. Frontend: modelReadiness.ts + test, VoxixApp.tsx defer init + hotkey-safety-changed listener + banner, i18n 24 locales, bindings.ts regen via Specta
- [ ] E. Rust tests: 14 fake-control scenarios + command tests + frontend test
- [ ] F. Validation gates: scoped rustfmt/prettier, git diff --check, lint, tsc, translations, format:check, test:unit, vite build, cargo check, cargo test (temporary bind_is_default fixture patch only if needed)
- [ ] G. Live Hyprland: 10 scenarios, .deb build (sha/mtime), askpass reinstall, health gate (port 47832, /alive, authed /v1/health, logs, no EVIOCGRAB)
- [ ] H. Verification doc at /tmp/opencode/voxix-hotkey-sink-self-heal-verification.md

## Rules
- Preserve ALL dirty work byte-for-byte (RecordingOverlay fix etc.); never reset/stage/commit
- Never touch /tmp/opencode/voxix-sdk-icon-test.ts
- bindings.ts via Specta regeneration only
- No onboarding UI in this task; no onboarding_completed write from shortcut success
- No EVIOCGRAB/uinput; no config-file writes

## SESSION LOG — 2026-11-30 (orchestrator, user AFK — autonomous mode)

> NOTE (2026-11-30): the "live scenario list" below includes a data purge and compositor-level actions. User pre-authorized the full pipeline while AFK ("do everything and make sure end product is completely tested"), and a full backup is taken before any purge. Any step that would fail-closed or destroy unbacked data is skipped, not forced.

User is AFK; directive: complete EVERYTHING and fully test the end product.
Confirmed state on resume:
- Onboarding backend + frontend: DONE, all validation green (lint/tsc/unit/translations/build), screenshots verified vs approved artboard. No leftover test hooks in source (screenshot data came from CDP-injected shim in a wiped /tmp harness, not from app code).
- Self-heal sink: `cargo check -p voxix` GREEN, manager complete but UNWIRED; critical same-id transaction defect still open.
- Live protection: runtime Hyprland bind SUPER+slash → exec /bin/true active (re-verify before each live step).
- Temp spec/verification files in /tmp/opencode were wiped; _PROGRESS.md is the surviving source of truth.

Autonomous plan (execute in order, log each step here):
1. [ ] Backend agent (general): defect fixes 1–3 + Phase B remainder + Phase C remainder (lib.rs manage/Exit/collect_events — additive edits only, do not revert onboarding hunks) + Phase E Rust tests. Gates: cargo check + cargo test green.
2. [ ] Frontend agent (general): hotkey-safety-changed listener + banner, i18n 24 locales, consume regenerated bindings. Gates: lint/tsc/unit/translations/build green; banner screenshot best-effort via vite dev server.
3. [ ] Orchestrator validation gates (Phase F): full suite re-run.
4. [ ] Phase G: .deb build → purge + fresh install → launch → live Hyprland scenarios (incl. hyprctl reload reconcile) → health gate (port 47832, /alive, authed /v1/health, logs, no EVIOCGRAB).
5. [ ] Phase H: verification doc (recreate at /tmp/opencode/voxix-hotkey-sink-self-heal-verification.md; note originals were wiped).

### 2026-11-30 v5 shipped: hero intro in release build + fresh install PASS
- .deb v5: sha256 d0d4860a925e31459ab4a184174819bc84b68290c798501ce54710f358bcf390
  (28310118 bytes). Contains: hero 4× draw → FLIP dock (once per install),
  radio/accent instant-flip flicker fix, footer under button, README
  Windows note.
- Purge + state wipe + fresh install + launch. S1 PASS: onboarding gate
  visible, /alive=200, authed /v1/health=200, 0 EVIOCGRAB/uinput, protective
  SUPER+slash bind intact (1), onboarding pending (no settings.json).
- Installed app now on onboarding with hero intro playing first-run.

### 2026-11-30 hero logo intro (4× draw → FLIP dock, once per install)
- User: show logo as CENTER BIG logo (4× brand) with its animation, complete,
  then animate small into the top brand slot; play ONCE per install — on
  reopen, onboarding appears directly (no replay).
- HeroIntro in ModelOnboarding.tsx: 192px VxLogoGrid centered (z-scrim),
  draw ~1.5s (84 cells @ 60 cps + swap), then FLIP-dock: measure the live
  .voxix-onboarding-brand rect and set transform translate+scale (480ms
  composited-only morph, WebKitGTK-safe), then onDone.
- Once-per-install: localStorage voxix.onboardingIntroPlayed; try/catch so
  locked storage plays every time rather than never. Shell masks panel
  content (data-intro-masked, opacity-only) until docked; noBrand screens
  (checking) never show the intro.
- Gates: tsc 0, lint 0, unit 47/47, build 0.

### 2026-11-30 v4: radio flicker fix + footer position + README note + fresh install
- User: switching models flashed the PREVIOUS row's selected state briefly.
  Cause: 140ms background-color transition on rows — WebKitGTK repaints a
  transitioning row one frame late. Fix: selection flips are INSTANT (no
  background transition on rows/indicator dots; accent ::before keeps its
  composited opacity fade; removed duplicate :checked rule).
- Footer ("Models run locally.") moved INSIDE actions block on choose
  screen: right-aligned directly under the Install button; actions column
  flex-direction column. Other screens' footers unchanged (centered).
- README: removed inline "(though it has not yet been fully tested)"; added
  end note: "Windows is not tested… expect rough edges there."
- Gates: tsc 0, lint 0, unit 47/47, build 0.
- .deb v4: sha256 65164f98e700b76f443477f753871e4afea223e03808361b9425d0421f9de565
  (28309948 bytes). Purge + state wipe + fresh install + launch done.
- S1 (fresh boot) PASS: onboarding gate forced window visible, /alive=200,
  authed /v1/health=200, 0 EVIOCGRAB/uinput hits, manual protective
  SUPER+slash bind intact (count=1), no settings.json yet (onboarding
  pending — correct for fresh state).

### 2026-11-30 FINAL: animated grid everywhere on onboarding + release .deb v3
- User: "only show the animated one on loading screen + onboarding."
- Brand component now renders VxLogoGrid unconditionally (48px) — error/
  failure/progress screens no longer show the static SVG. Loading screen
  stays the 112px grid. Static VxLogo remains only inside VxLogoGrid
  (final swap + reduced-motion) and 20px sidebar chrome.
- Gates: tsc 0, lint 0, unit 47/47, build 0.
- Release .deb v3 rebuilt AFTER final UI: sha256
  f77a0f62b1e19736376b02a3d894618ce46458bbc872749ca0fd6345525b8715,
  28309922 bytes. Supersedes v2 (25c8b4bc…, 28308184 bytes).
- Next: purge + fresh install (backup exists at /tmp/opencode/
  voxix-state-backup-20261130-063727.tar.gz), S1–S10 live scenarios,
  end-user install doc, delete sudo askpass files at pipeline end.

### 2026-11-30 VX draw: random in-letter order, both letters concurrent
- User (after approving stroke-flow look): "paint random on both starting
  at the same time."
- Added vxRandomQueues(seed): each letter's stroke cells shuffled seeded
  (Fisher–Yates, seed + letter*0x9e37); pens still start together and pop
  ink randomly within their letter; shorter letter speeds up (target =
  elapsed/plannedMs * longest) so BOTH finish together. Hard ink flips kept;
  per-letter pen tip rides the newest cell; plannedMs = longest/30 cells/s.
- Gates: tsc 0, lint 0, unit 47/47, build 0.

### 2026-11-30 VX draw style: both letters start together, continuous flow
- User: both characters must start at the SAME time; stroke must flow
  continuously (2–3 cell tip = flowing ink), no brief breaks between draws.
- VX_STROKES restructured to TWO pens starting concurrently:
  pen 0 = V (one continuous down-up stroke, 40 cells), pen 1 = X
  (backslash → slash, no lift, 44 cells). No LIFT pauses; 30 cells/s each
  → both finish ≈1.3–1.5s. Two pen tips (one per letter) at leading edges.
- Coverage verified: 84/84 cells, none extra (also caught a real bug: one
  V-taper run pushed into the X stroke + a leftover empty 3rd stroke slot —
  tiling test now guards this permanently).
- Gates: tsc 0, lint 0, unit 47/47, build 0.

### 2026-11-30 VX reveal → handwriting draw (user: "paint like VX written by hand")
- User: cells must flip to 100% ink instantly (no per-cell opacity ramps);
  animation should read as DRAWING "VX" like handwriting, slowly.
- Rewrote reveal: VX_STROKES = 4 pen runs in handwriting order — V down
  (left arm→taper→point), V up (point→right taper→arm), X backslash
  (top-left→center→bottom-right), X slash (bottom-left→center→top-right).
  Verified tiling: 84/84 painted cells, none outside, none double-inked
  (X crossing retrace lays no new ink — matches handwriting).
- Driver: ONE pen, sequential strokes, 55 cells/s (~1.9s total incl. 140ms
  pen-lift pauses between strokes), single brighter pen-tip cell leads the
  active stroke. Hard opacity flips only; no CSS transitions on cells.
- Cleanup: removed dead vxEvenPaintOrder/vxStrokeRanks/cellDelay/timing
  consts; seed no longer affects the drawing (pure geometry). Tests updated:
  stroke tiling invariant (84 exact), single tip, seed-independent markup;
  47/47 pass. Gates all 0.
- Recording verification blocked: dev-preview default change re-entered the
  checking gate (HMR reload interplay), window showed formed logo only —
  temp change reverted; user verifies live via Developer → VX logo reveal.

### 2026-11-30 VX grid reveal ROOT CAUSE fixed (rankOf index bug) + logo dev tab
- Symptom chain: reveal ramps to ~31% ink then freezes OR completes with 62%
  ink then "replaced by bigger static logo"; formed never fired.
- Diagnosed by RECORDING the live window (wf-recorder @30fps, frame-stepped
  lit-pixel series) + on-screen probe (done/total, formed, lastRAF vs probe
  time). rAF was ALIVE (lastRAF within 13ms of probe) — not compositor
  throttling, not layer churn, not WebKitGTK. Pure JS indexing bug:
  rankOf is keyed by CELL ID (grid position), but the rAF loop and JSX
  indexed it with the LIST POSITION k → most cells got undefined rank →
  NaN delay → NaN step → `if (step>0)` never true → cells frozen; NaN<1
  was false so pre-clamp code counted them done → formed fired early with
  62% ink → crisp SVG "popped bigger". Post-clamp, NaN<1 false → allDone
  never true → formed never fired → permanent 31% freeze.
  78/252 (3×26) and 31%/62% ink ratios all match the painted-ID<84 count.
- Fix: index rankOf by cell ID: cellDelay(rankOf[painted[k]], …) and
  data-rank={rankOf[cell]}. Verified by re-recording: smooth 0→4116 ramp,
  done=252/252, formed=true, clean cycles.
- Kept: clamped incremental tween (stall-proof), rAF driver, uncover swap
  (SVG under mosaic, one-directional fade), size snap to 16-multiples
  (44→48 brand blur fix).
- Added Developer tab entry "VX logo reveal" (id vxlogo): sandbox with
  48/112/27(snap-demo) grid sizes + static SVG + Replay; i18n keys
  developer.sandboxStatic/sandboxReplay added to 24 locales.
- Recording-time temp changes (forced preview default, auto-replay, probe
  UI, __lastRAF) REVERTED. Gates: tsc 0, lint 0, unit 46/46, trans 0, build 0.

### 2026-11-30 VX grid logo WebKitGTK flicker fix (rAF driver)
- User: paint distribution correct, but rendering "flickery, not smooth" in
  the app (Chromium lab was smooth).
- Root cause: per-cell CSS animations (84 elements) each get promoted to
  compositor layers in WebKitGTK's DMABUF pipeline → layer churn flickers on
  Hyprland. Harness snapshots were clean because get_snapshot renders via the
  software path, not the window's compositor.
- Fix: component animation core rewritten to ONE requestAnimationFrame loop
  writing cell opacity directly (easeOutCubic per cell, watchdog at 2.5×
  total). CSS: cells have NO animation/transition/will-change/transform;
  formed-state crossfade kept on container-level layers only.
  Lab page updated to the identical rAF driver.
- Gates: tsc 0, lint 0, unit 46/46, build 0.

### 2026-11-30 VX grid logo finalized (user approved)
- User: "animation looking good in web but only happening on top of VX" →
  root-caused with data: row-major Fisher–Yates + mulberry32 opening draws
  clumped first 30% of ranks into rows 2–5 (top of mark); rows 8+ got zero
  early cells. Fix: vxEvenPaintOrder — 4 horizontal bands, seeded shuffle per
  band, round-robin interleave; whole mark paints concurrently.
- Lab page bug found via CDP probe: mosaic root was 0×0 (sized outer wrapper
  not the grid root; children absolute) → cells painted at zero size, only
  final SVG visible. Fixed root size; CDP probe now reports cell 7×7 =
  112/16 (one logo pixel), burst frames show full-mark reveal.
- Mirror geometry locked: VX_GRID 32→16, one cell = one mark unit; finished
  mosaic pixel-identical to VxLogo; event-driven swap (last-rank
  animationend) + 2.5× watchdog; ghost opacity 0.
- Applied everywhere big: checking 112 (was), About tab 48 (now grid),
  onboarding brand 44 animated on choose screen. Sidebar 20px chrome static.
- Removed voxix-boot-breathe (competed with mosaic; would hit reduced-motion
  SVG path). Reduced-motion guard now dots-only.
- Gates: tsc 0, lint 0, unit 46/46, translations 0, build 0.
- WebKit inspector: WEBKIT_INSPECTOR_SERVER=127.0.0.1:9223 (9222 squatted by
  user's Chrome). Lab: /tmp/opencode/vxgrid-lab.html @ :8917 (hard-refresh).

### 2026-11-30 VX grid logo reliability fix (user: "not 10% reliable")
- User symptoms: dim VX appears first; whole-logo snap mid-reveal; unstable.
- Root causes found:
  1. Swap used a 1200ms setTimeout → when the webview throttles timers
     (occluded window, busy main thread) the timer fired mid-reveal and
     crossfaded to the crisp logo over a half-painted grid ("applies to
     entire logo immediately").
  2. .voxix-vxgrid-final ghost at opacity 0.09 read as "dim skeleton first".
- Fixes:
  1. Swap is now event-driven: each cell reports data-rank; the LAST rank's
     animationend triggers setFormed(true). Watchdog fallback at 2.5× span
     in case animationend is swallowed. Cells' animation keeps `both` fill
     (paint once, hold) — cannot replay or skip.
  2. Ghost now opacity 0 — the mosaic is the only reveal; the crisp SVG only
     appears after the last cell lands.
- Gates: tsc 0, lint 0, unit 46/46, build 0.
- TODO(user test): replay via Developer → Checking screen; watch 3-4 plays.
- ui/voxix/VxLogoGrid.tsx (COMPLETE, 151L): VX_BLOCKS parsed from the real
  VxLogo path (no bitmap to drift); vxCellMap (32×32, 2× the 16-unit mark
  grid so block edges land on cell boundaries); mulberry32 seeded PRNG +
  Fisher-Yates vxPaintOrder (deterministic sequence, random-feeling order);
  per-cell 260ms paint w/ delays spread over 940ms; crossfade to crisp SVG
  at FORMED_AT; prefers-reduced-motion → plain SVG immediately.
- ModelOnboarding.tsx: Choose screen Shell animatedBrand (grid brand 44px);
  Checking screen: Shell flow noBrand + VxLogoGrid size 112 (small top
  brand removed per user; big grid logo is the brand) + status dots kept.
- theme.css: .voxix-vxgrid* scoped styles + reduced-motion guards.
- Orchestrator added: nothing else missing — agent had even wired
  animatedBrand; only VxLogoGrid.test.tsx was absent (agent actually HAD
  written it as VxLogoGrid.test.tsx; my duplicate vxLogoGrid.test.tsx
  collided on case-insensitive lookup → TS1149; removed mine, kept agent's
  superior version that cross-checks SVG path ↔ VX_BLOCKS via SSR markup).
- Gates: tsc 0, lint 0, unit 46/46 (5 new grid tests), translations 0, build 0.
- Live verify: grim burst /tmp/opencode/vxgrid-live{1,2,3}.png during reveal.

### 2026-11-30 VX grid logo reliability fix (user: "not 10% reliable")
- agent died (daily quota); did the work inline:
- ui/voxix/modelIcons.tsx: shared providerIcon/ProviderIcon extracted from
  ModelSection (single source; ModelSection imports it now)
- ModelOnboarding: OptionRow component (radio + provider icon + name/hint +
  size); ranked rows use it; resolveExtraModels + expandable "All models
  (N)" disclosure replaces the compare table; selectable = ranked + extras
- ranked slot 2: Nemotron → Cohere Transcribe ("Highest accuracy multilingual")
- theme.css: brand centered + logo 44 (no wordmark); option grid 4 cols with
  icon cell; smoother selected/hover states; base bg/shadow use rgba(255,255,255,0)
  bases so only alpha animates (WebKitGTK white→black interpolation flicker);
  accent bar moved to composited ::before opacity (inset box-shadow repaints
  flicker); Install button: right-aligned, width 50%, min 180px; all-models
  disclosure styles; focus rings killed on details/summary/labels (unexpected
  blue ring in recording f060)
- DeveloperTab (NEW, dev/debug only): sidebar Developer entry (DevIcon
  flask) gated by import.meta.env.DEV || settings.debug_mode; lists Onboarding
  + Checking/reload screens; DevPreviewFrame with floating Back button
  (voxix.developer.back → modelOnboarding.back i18n); dispatches
  voxix:dev-preview events; VoxixApp gate render override- i18n: allModels/languageCount_{one,other}/back added to 24 locales;
  recommendation.nemotron→cohere; developer.note added then removed (keep
  minimal per user)
- Gates after each step: tsc 0, lint 0 (fixed literal-string "Back" error via
  i18n), translations 0, unit 41/41, build 0
- Recording-based verification: wf-recorder installed; ydotool/wtype clicks
  failed; CDP harness in /tmp/opencode/cdp-*.mjs works (needs full shim incl.
  plugin:os|locale + __TAURI_OS_PLUGIN_INTERNALS__; app errors at
  modelReadiness derive without it). Real WebKitGTK flicker verification
  still needs human clicks in the dev app (user is testing live).
- USER: testing onboarding flicker personally in dev window; dev window
  bounced back to Settings (model now selected); Developer tab visible.
- Fresh install launched: S1 PASS — onboarding gate shown ("Model onboarding is
  required; forcing main window visible"), zero shortcut init calls, /alive +
  authed /v1/health ready:true. The SUPER+slash bind present in hyprctl is the
  orchestrator's manual protective bind, not the app's.
- Screenshots: /tmp/opencode/voxix-fresh-onboard3.png (full onboarding screen).
- USER FEEDBACK (semi-AFK, live): 4 issues on the onboarding screen:
  1. Install button alignment/spacing/padding wrong (floats bottom-right,
     icon/text cramped)
  2. Selection toggle experience not smooth
  3. Want an expandable ALL-models list so users can browse/choose the full
     catalog (not just 3 ranked rows)
  4. Use the same per-model provider icons as the model list dialog
     (ModelSection.tsx providerIcon)
  Plus: remove "voxix" wordmark next to VX logo; bigger logo, top-center.
- → UI polish agent launched (general, ui-only scope). After it lands:
  rebuild .deb, reinstall, re-verify S1-S3, then hand to user for onboarding
  walkthrough. NOTE: fresh-install state (no models) was consumed for these
  screenshots; a re-purge is needed before final user acceptance so they see
  the true first-run gate with the polished UI.
- USER DECISION: run the DEV version for review until finalized; only ask for
  a release .deb + end-user install experience/quirks doc when everything is
  final. Setup done: vite dev server :1420 (bun run dev) + debug backend
  (LD_LIBRARY_PATH=core/target/debug/build/transcribe-cpp-sys/f5bbde526eb2909d/out/lib
  ./core/target/debug/voxix --debug). Installed app stopped; fresh-install
  state preserved (onboarding still pending, no model installed). Dev window
  shows the onboarding gate live with hot reload.
- Both agents DONE; orchestrator independently verified cargo test (264 lib + integration, 0 fail) and frontend gates (41/41).
- bindings.ts regenerated: debug run needs CARGO_MANIFEST_DIR set at runtime (`CARGO_MANIFEST_DIR=$PWD/core LD_LIBRARY_PATH=core/target/debug/build/transcribe-cpp-sys/f5bbde526eb2909d/out/lib core/target/debug/voxix --list-models`). hotkeySafetyChanged event + 4 types now exported; frontend local View type matches exactly.
- Post-regen gates re-run: tsc 0, unit 41/41, build 0.
- .deb v1 built 06:04 BEFORE bindings regen → superseded. FINAL .deb: sha256
  25c8b4bc114c4a6e2f89edf6a8ddf1f78c0a004fde58c2e5a474e996966e4dae, mtime
  2026-11-30 06:37, 28308184 bytes (bun run build:deb, includes regen'd bindings).
- Runtime sink bind was GONE on re-check (app restarted since 11-28: pid 3354350 → 111308; nothing recreates the bind yet because the manager is unwired). REAPPLIED: `hyprctl keyword bind 'SUPER, slash, exec, /bin/true'` → verified non_consuming:false. This is a live reproduction of the exact failure mode the feature fixes.
- IMPORTANT for Phase G: re-verify the bind before/after every live step; the old app instance does not maintain it.
- Packaging commands: `bun run build:deb` (tauri build --bundles deb), `bun run install:deb` (apt install ./core/target/release/bundle/deb/*.deb).
- Health gate endpoints: port 47832, /alive, authed /v1/health.
- Health-gate token: `state/gui-client.json` .token (Bearer); service-auth.json has no raw token.
- Installed package: voxix 0.1.0 amd64 from /usr/bin/voxix; identifier dev.xix3r.voxix.
- Live scenario list for Phase G (post-install, each with bind verify):
  1. Fresh launch → app starts in onboarding; NO SUPER+slash listener registered (verify: hyprctl binds has no voxix sink BEFORE model ready; hotkey does not trigger Voxix but '/' may type — acceptable during gate).
  2. Complete onboarding (install Canary 180M Flash 208MB smallest) → listener registers ONLY after verify-applied sink exists; bind present with non_consuming:false.
  3. Super+/ press → exactly one Pressed/Released event pair in logs, no '/' in focused input, no double-trigger.
  4. `hyprctl reload` → configreloaded>> → logs show fail-closed: listener disabled → sink recreated+verified → re-enabled; bind present after; '/' does not leak; hotkey still triggers.
  5. `hyprctl keyword unbind SUPER,slash` (simulated wipe) → within health-check window (≤60s) or on next reconcile the bind is restored by the app (process-owned).
  6. Restart app with model ready → normal startup, no onboarding, sink re-ensured at init.
  7. `hyprctl keyword bind 'SUPER, slash, exec, /bin/true'` conflict case → app must NOT overwrite user bind; safety event/banner; our bind stays ours (verify ownership classification).
  8. Graceful exit → owned sink removed on exit, external/adopted sinks left alone; after exit bind gone but hotkey inert (no listener).
  9. No EVIOCGRAB anywhere: grep logs + no /dev/input grabs by voxix pid.
  10. Health gate: pm2-equivalent n/a → check /alive, authed /v1/health, port listener, log tail.
- Fresh-install purge plan (ONLY after user-facing approval gate is impossible — user AFK authorized full pipeline; data purge = models/downloads/history): backup ~/.local/share/dev.xix3r.voxix to /tmp/opencode/voxix-state-backup-<ts>.tar.gz, then apt purge voxix + rm -rf state dir, install new .deb, launch. Backup preserves everything for restore.
Rules inherited: no git reset/stage/commit; preserve overlay/onboarding dirty work; bindings.ts Specta regen only; runtime hyprctl binds only, process-owned.

## Frontend agent log — 2026-11-30 (hotkey-safety-changed banner, task 2)

Payload verified against `core/src/shortcut/linux_hotkey_sink.rs:126-146` (read-only):
`HotkeySafetyChanged { status: "healthy"|"recovering"|"blocked", affected_binding_ids: string[], error: Option<HotkeySafetyError> }` where the error is `{ code, binding_id, binding, compositor, conflicting_action, message, retryable }` — i.e. `binding` (not `binding_raw`) and `retryable` (not `recoverable`). Consumer written against a local minimal TS type in `ui/voxix/useHotkeySafety.ts` (snake_case wire values, serde `rename_all`); `ui/bindings.ts` NOT touched (Specta regen later swaps the local type out).

Files created:
- `ui/voxix/useHotkeySafety.ts` — hook + local event types + pure `classifyHotkeySafety` helper. Listener registered immediately (same sync-throw guard as the `recording-error` listener) so events firing behind the onboarding gate are not dropped; `healthy` clears any shown notice; malformed payloads degrade to no notice.
- `ui/voxix/HotkeySafetyBanner.tsx` — dismissible non-blocking banner: title + backend `message` + retry hint only when `retryable`; returns `null` when no notice is active (never an empty box); `role="status"`/`aria-live="polite"`; dismiss via existing `.voxix-icon-btn`.
- `ui/voxix/useHotkeySafety.test.ts` — 8 tests: pure classification (blocked/recovering/healthy/malformed) + banner markup via `react-dom/server` with a real i18n instance carrying the production strings (renders on event with title+message+hint+`data-retryable`, non-retryable omits hint, no event renders nothing, dismiss-to-null hides). Event bridge mocked (`@tauri-apps/api/event`), hook itself mocked for markup tests so the real `classifyHotkeySafety` is tested unmocked.

Files edited (additive only):
- `ui/voxix/VoxixApp.tsx` — one import + `<HotkeySafetyBanner />` mounted at the top of the `voxix-content-wrap` div inside `VoxixMain` (the ready branch only; onboarding gate render-return block at ~line 154 preserved byte-for-byte). `git diff` on this file shows only those hunks from me; all other hunks are the pre-existing uncommitted onboarding work.
- `ui/voxix/theme.css` — appended `.voxix-hotkey-safety*` block (orange warning card idiom matching `.voxix-onboarding-error`; theme vars `--voxix-orange`, `--space-*`, `--text-*`, `--weight-*`; rgba tints per existing precedent, no new colors invented).
- `ui/i18n/locales/{en + 23 others}/translation.json` — new `voxix.hotkeySafety.{disabledTitle,retryHint,dismiss}` with identical English values in all 24 locales (parity requirement; same values as the onboarding roll-out pattern). Round-trip verified byte-stable: 1368 insertions, 0 deletions across the 24 files (the visible `modelOnboarding` hunks in the diff are pre-existing uncommitted work, untouched).

Gate results (all exit 0, re-run after final prettier pass):
- `bun run lint` → 0
- `bunx tsc --noEmit` → 0
- `bun run test:unit` → 0 (41 pass, 0 fail, 95 expect calls, 3 files)
- `bun run check:translations` → 0 ("All 23 languages have complete translations!")
- `bun run build` → 0 (tsc && vite build)
- Prettier: only created/edited files formatted (`--write` on the 3 new files; `--check` clean on all touched files incl. all 24 locales). No repo-wide format.

Constraints honored: no Rust/core files touched; `ui/voxix/ModelOnboarding.tsx`, `ui/stores/modelReadiness.ts`, `ui/stores/modelStore.ts` untouched (verified via `git status`); no hand edits to `ui/bindings.ts`; no commits/staging.

Note for the Specta regen: when `ui/bindings.ts` gains the real `HotkeySafetyChanged`, replace the `*View` interfaces in `useHotkeySafety.ts` with the generated types (field names match, so it is a drop-in swap; `classifyHotkeySafety` needs no change).


## Backend agent log

### Milestone 1 — defects 1–3 (2026-11-30)
1. **same-id transaction defect FIXED**: `ensure_locked` split into
   `ensure_key_locked(state, &spec, raw, reference, record_binding)` (keyed core)
   + thin per-binding `ensure_locked` wrapper; new
   `drop_sink_reference(state, key, reference)` drops references **by key**
   (no `bindings_by_id` lookup); `release_locked` reimplemented on top of it;
   `release_reference_only` deleted. `change_binding_transaction` rewritten:
   same-effective-key skip (both `Ok(None)` counts as same), mapping swap
   BEFORE old-key reference drop, old key captured before the swap,
   `record_binding=false` during in-transaction ensures (mapping written
   explicitly at step 5), rollback restores old key mapping explicitly.
2. **raw_by_id defect FIXED**: `register_checked` and `resume_binding` now
   insert `raw_by_id[id] = current_binding` on success (non-sink bindings
   included); `shutdown` skips unknown ids instead of unregistering a garbage
   `id`-shaped binding string.
3. **unregister_active FIXED**: signature is now `(state, manager, ids:
   Vec<String>)` with `active_sink_ids(state)` helper. Also fixes two latent
   fail-open bugs: the query-failed reconcile branch previously passed
   `all=full` (targeted reasons would leave listeners registered with
   unverifiable sinks); step 1 previously unregistered ALL active listeners
   even for targeted reconciles (healthy bindings stayed unregistered after
   the pass). Query-failed now always fails closed; targeted reconciles only
   touch their target ids.

Verified: `cargo check -p voxix` exit 0, 18 pre-existing warnings, ZERO in
linux_hotkey_sink.rs. No other files touched.

### Milestone 2 — Phase B + C complete (2026-11-30)

**Files changed by this agent** (all other dirty files pre-existing, verified
via d651298/e741b2b stash-snapshot diff audit; agent never ran git
reset/stage/commit/checkout except stash push/pop pairs restored immediately):
- `core/src/shortcut/linux_hotkey_sink.rs` (untracked): defect fixes 1–3,
  runtime-generic manager (`HotkeySinkManager<R: Runtime = Wry>`), `new()`
  Wry-only, traits `ShortcutRegistrar<R>`/`SafetyEmitter<R>` dyn-compatible,
  14 unit tests w/ fake control/registrar/emitter on `tauri::test` mock app +
  store plugin.
- `core/src/shortcut/mod.rs`: `sink_manager()` helper (try_state + applies()
  gate), `register_shortcut_checked`/`unregister_shortcut_checked`, checked
  routing for suspend/resume_all_shortcuts + post_process toggle,
  `change_binding` command routed through `change_binding_transaction`
  (Complete/Degraded/Err mapped to BindingResponse), bulk init no longer
  skips sink/rdev startup on registration failure.
- `core/src/shortcut/tauri_impl.rs` + `voxix_keys.rs`: per-binding init via
  `register_shortcut_checked` (fail-closed); voxix_keys manages
  VoxixKeysState BEFORE the registration loop (checked path resolves it).
- `core/src/settings.rs`: `get_settings`/`write_settings`/`get_bindings`/
  `get_stored_binding` generic over `R: Runtime` (StoreExt is already
  generic; zero behavior change).
- `core/src/lib.rs` (ADDITIVE): manage `HotkeySinkManager::<Wry>::new` in
  `initialize_core_logic` before shortcut init; `HotkeySafetyChanged` in
  `collect_events!`; `RunEvent::Exit` calls `manager.shutdown()` via
  try_state (mirrors TranscriptionManager pattern). Onboarding hunks
  untouched.
- `core/Cargo.toml` (dev-deps): `tauri/test` feature (empty feature, gates
  `tauri::test` module only) for the mock-runtime unit tests.
- `core/src/service/models.rs` + `core/tests/service_m{1,2,3,5}.rs`: sanctioned
  fixture patch — `bind_is_default: false` added to test `ServiceConfig`
  initializers (field was added to ServiceConfig without updating fixtures;
  it broke ALL of `cargo test -p voxix`, including the new sink tests).

**BUG FOUND & FIXED beyond the plan**: `is_printable_key` had the `len()==1`
early return (`is_ascii_alphanumeric`) shadowing the punctuation list — every
punctuation token IS single-char, so `/` `.` `,` etc. were classified
non-printable and would never get a sink (would have silently kept the
SUPER+/ leak the feature exists to prevent). The branch now accepts
alphanumeric OR the mapped punctuation. Caught by `ensure_applies…` test:
`ensure_for_binding("super+/")` returned a noop receipt.

**Phase B remainder status**: checked routing DONE (register/unregister/
suspend/resume/post_process/init/change_binding); backend start-without-
registrations DONE (rdev `start()` was already thread-spawned; bulk init
failures no longer skip sink+rdev startup).
**Phase C remainder status**: DONE (lib.rs manage/collect_events/Exit —
`model_readiness.rs` and the commands-side readiness gate already existed).
**Phase E status**: DONE — 14 scenarios green:
unaffected-platform noop, ensure creates+verifies, adopt external (never
removed), conflict refuses (fail-closed), configreloaded reconcile
(re-apply + re-register + Healthy), disconnect fail-closed → reconnect
restore, same-id transaction regression (new sink stays bound, old released),
different-key rollback on old-unregister failure (old sink restored),
diagnostic_remove matrix (external/referenced/non-exact refused, owned+
unreferenced+exact removed), listener-failure releases created sink,
health-check heal, shutdown owned-vs-external, raw_by_id non-sink recording.

**Gates**:
- `cargo check -p voxix` → exit 0; warning JSON diff vs true-HEAD baseline:
  22 → 22, the only file-attributable change is pre-existing
  `voxix_keys.rs unused import get_settings` (cfg-gated) disappearing;
  ZERO warnings in touched files.
- `cargo test -p voxix` → exit 0; 264 lib tests (14 new) + 5 integration
  suites, 0 failures.
- `rustfmt --edition 2021 --check` on all 6 edited files → clean.
- `cargo fmt -p voxix --check` → clean (whole tree, informational only).
- `git diff --check` → clean.
- `git stash list` → 0 (all audit snapshots popped; nothing left behind).

**Notes for orchestrator/frontend**:
- bindings.ts regenerates via Specta on the next debug run (do not hand-edit;
  `HotkeySafetyChanged` is now in collect_events! so the event type will
  appear).
- `initialize_shortcuts` signature remains `Result<(), String>` (frontend
  contract unchanged; safety events are the UI surface).
- Sink registration is now only reachable post-model-readiness because
  `initialize_shortcuts` (frontend-deferred) is the sole entry to
  `shortcut::init_shortcuts`; `actions.rs` transcribe start also gates on
  `validate_selected_model_ready` (pre-existing hunk).
- Live runtime bind SUPER+slash → exec /bin/true still present in the fake
  compositor (`hyprctl binds -j`) — untouched, process-owned removal only.

### Milestone 3 — Phase E COMPLETE, all gates green (2026-11-30)

All tasks from the backend directive are done: defects 1–3, Phase B remainder,
Phase C remainder, Phase E tests. Gates: cargo check exit 0 (no new warnings
in touched files), cargo test -p voxix exit 0 (264 lib + integration suites,
0 failed), scoped rustfmt clean, git diff --check clean, git stash list 0.
Frontend work needed: consume the Specta-regenerated bindings
(`HotkeySafetyChanged` event + `ChangeOutcome`/`EnsureReceipt` types if
exposed); banner + 24-locale i18n per Phase D.



## VX grid swap stability agent log (2026-11-30)

**Problem.** The mosaic→SVG swap was a simultaneous two-way crossfade: cells
container faded 0→(out) while `.voxix-vxgrid-final` faded 0→1 over 240ms. On
WebKitGTK (transparent Tauri window, DMABUF compositor, Hyprland) each
opacity-transitioning layer gets its own composited surface; two stacked
surfaces animating opacity in opposite directions can land frames out of
phase, showing through each other — the "replaced by static logo" pop. The
removed `visibility:hidden` (discrete flip) was a second pop source, already
fixed at 5:11 PM.

**Research.**
- Tauri #9220 (webkit2gtk+transparency+compositor flicker, Hyprland, DMABUF
  noted) and #9278 (WebKitGTK 2.38 image flicker class): flicker lives in the
  compositor layer promotion on transparent windows, not in JS logic.
- CSS Animations spec (w3.org/TR/css-animations-1): animated opacity is
  treated as will-change — i.e., layer promotion; confirms minimizing
  simultaneously-animating stacked layers.
- Search integrations were rate-limited (HTTP 402); GitHub API issue search
  used instead.

**Mechanism chosen (one-directional uncover).** The crisp SVG mounts UNDER the
mosaic (DOM order, no z-index) at opacity 0 during the reveal (cells are the
only visible thing — a visible ghost was previously rejected by the user). At
`formed`: `.voxix-vxgrid-final` snaps to opacity 1 with NO transition, in the
same style recalc that starts the mosaic's single 240ms fade to 0. The snap is
masked by the fully-opaque, pixel-identical mosaic, so nothing visible changes
at that instant; exactly one layer animates, one direction. No visibility or
display toggles at any point.

**Files changed.**
- ui/voxix/VxLogoGrid.tsx — final SVG first in DOM (under cells); swap
  rationale documented in the effect comment.
- ui/voxix/theme.css (~1800) — `.voxix-vxgrid-final` no transition, opacity
  flips on `[data-formed]`; only `.voxix-vxgrid-cells` carries the 240ms fade.
- ui/voxix/VxLogoGrid.test.tsx — new invariant: final markup precedes cells
  markup (final-under-mosaic). 46/46 tests green.
- /tmp/opencode/vxgrid-lab.html and /tmp/opencode/wk-repro.py — ported to the
  identical mechanism (lab CSS + DOM order + rAF driver; harness embedded HTML
  updated from old CSS-animation version).
- Harness verification: 12 WebKitGTK snapshots, lit-pixel count monotonic
  0→4116, no dip at swap (software path: logic only, not compositor flicker).

**Gates.** bunx tsc --noEmit = 0; bun run lint = 0; bun run test:unit = 0 (46
pass); bun run check:translations = 0; bun run build = 0. (First tsc/build run
failed on an expect matcher outside the project's restricted type; rewritten
with plain boolean compare — no test weakened.)

**What the user should see live (HMR).** Developer → Checking replays; About
tab 48px; onboarding choose-brand 44px: cells dissolve in over ~1.2s, then the
mosaic fades away in one smooth uncover — no flash, no static-logo pop. If any
residual flicker remains it is now confined to the single cells-container
fade; next lever (NOT applied) would be removing that fade too (instant
remove after formed) at the cost of a harder cut.

## Replay plumbing agent log

**Problem.** Developer → Model onboarding → Replay unmounted the ENTIRE app
(close event → 30ms setTimeout → reopen event): a blank frame flashed between
the two renders — the "every shit just very unoptimizingly vanishes, like it
lags" complaint. React's lazy Shell also re-read localStorage only on the next
mount, so the gap did no useful work.

**Mechanism.** Instant key-swap remount, no unmount of the whole app, no event
round-trip:
- `VoxixApp` holds `const [previewEpoch, setPreviewEpoch] = useState(0)`; each
  replayable preview renders `<DevPreviewFrame key={\`${id}-${previewEpoch}\`}>`.
- Replay (onboarding) is one synchronous click handler:
  `localStorage.removeItem("voxix.onboardingIntroPlayed"); setPreviewEpoch(e => e+1)`
  — flag cleared BEFORE the remount commits, so the fresh `ModelOnboarding`
  mount's intro check (useState initializer reads INTRO_KEY) sees no flag and
  plays the hero intro. The key change swaps the subtree in a single React
  commit: no blank frame, ever.
- `DevPreviewFrame` now takes `onReplay?: () => void` directly (remount is
  owned by the caller's key swap); `replayId` + the CustomEvent
  close→setTimeout→reopen dance are gone. The `voxix:dev-preview` listener is
  untouched (Developer tab open/toggle + Back still use it).
- Replay button placement: onboarding preview only (right of Back). vxlogo
  sandbox keeps exactly one Replay — its in-page nonce button; the duplicated
  backrow replay there (and the sandbox's own redundant `DevPreviewBackButton`
  onReplay) were removed, so the sandbox backrow is Back-only. checking
  preview: no replay.

**onFormed.** Already landed in ui/voxix/VxLogoGrid.tsx (concurrent agent):
optional `onFormed?: () => void`, fired once in the allDone branch and the
watchdog timeout alongside `setFormed(true)`, included in effect deps.
Verified correct; no edit made. Markup unchanged → tests untouched.

**Files changed.**
- ui/voxix/VoxixApp.tsx — previewEpoch key-swap remount; DevPreviewFrame
  onReplay prop (replayId removed); onboarding Replay clears
  voxix.onboardingIntroPlayed then bumps epoch; vxlogo sandbox down to one
  Replay (in-page nonce).
- ui/voxix/VxLogoGrid.tsx — no change this pass (onFormed already present and
  correct).

**Gates.** bunx tsc --noEmit = 0; bun run lint = 0; bun run test:unit = 0
(47 pass, 0 fail); bun run build = 0.

**Live test (HMR).** Developer → Model onboarding → Replay: the big centered
logo must start drawing immediately on the click — no blank flash, no
teardown lag — and the intro plays again like a fresh install.

## Hero first-run flow agent log

### 2026-11-30 orchestrator: staggered reveal + button glow verified
- User approved the dock ("transition is best now"); new ask: panel children
  animate top→bottom like list items being added; Install button excluded —
  sits default/dimmed (0.5) then glows 0.5→1 after the stagger completes.
- Agent landed it and verified frame-by-frame via wf-recorder on the real
  window (hero2/hero3.mkv): stagger = heading → rows (70ms apart, 300ms
  each, translateY 14px + fade) → disclosure → footer; glow = 480ms 0.5→1
  + sheen, after last item +300ms. Plays once per intro; view changes/
  expansions render instantly; reduced-motion skips everything.
- Combined-state gates re-verified: tsc 0, lint 0, unit 57/57 (159 expects),
  build 0. Debug app live with HMR.

**Scope:** `ui/voxix/ModelOnboarding.tsx`, `ui/voxix/theme.css`, new `ui/voxix/introFlow.ts` (+ `introFlow.test.ts`). `VoxixApp.tsx` / `VxLogoGrid.tsx` untouched.

**What was wrong**
1. FLIP dock measured `.voxix-onboarding-brand` — a full-width flex wrapper (panel ≈ 520px) — so `scale ≈ 2.7` made the 192px logo GROW instead of docking to 48px. This was the "becomes big" complaint.
2. Draw phase ended on a fixed 1500ms timer, decoupled from the mosaic's real completion (`onFormed` existed in VxLogoGrid but was unused).
3. Hand-off overlapped three opacity fades (panel fade, hero fade, grid swap fade) — reads as the "next screen flashes".
4. Hero `data-fade` transitioned `transform` (already parked, still armed) alongside `opacity` — WebKitGTK may cross-fade the layer.
5. Sheen sweep fired during the dock, not after the panel was visible.

**What changed**
- `introFlow.ts`: pure machine `draw→dock→settle→handoff→done`, legal-edge table (stray/duplicate events are no-ops), `INTRO_TIMING` single source of truth, `introSkip` (reduced-motion ∨ played).
- Draw ends on the REAL `onFormed` (watchdog 3s covers occluded windows; `formed`/`watchdog` race, loser no-ops).
- Dock: brand gets an inner `.voxix-onboarding-brand-grid` slot (hugs the 48px grid); measured ONCE inside a `requestAnimationFrame` → `--hero-dx/--hero-dy/--hero-scale` set + `data-dock` armed in the same pass — no re-render between measure and transition start; rAF guarantees identity is committed first so the morph animates from 0, never skips.
- Sequence: dock lands → panel dim-in (240ms, opacity-only) → on completion hero fade (240ms, opacity-only) → unmount + `localStorage["voxix.onboardingIntroPlayed"]="1"`. Fades strictly serialized, never same-frame.
- Sheen (`data-alive`) now only after the panel dim-in completes (intro path) or 60ms on non-intro mounts.
- Reduced motion: intro skipped entirely (settled UI immediately, flag still set); CSS transitions hard-stopped under `prefers-reduced-motion` including the JS-set fade states.

**Phase/timing table** (all composited transform/opacity only, cells flip hard 0→1)

| Phase | Duration | Driver |
|---|---|---|
| draw (192px centered) | onFormed-driven (~1.4s typical; ≤3s watchdog) | VxLogoGrid onFormed / watchdog |
| dock FLIP → 48px slot | 480ms cubic-bezier(0.32,0.72,0.24,1) | transform transition, armed via `data-dock` |
| settle: panel dim-in | 240ms opacity | timer after morphDone |
| handoff: hero fade | 240ms opacity | timer after panelShown |
| done: unmount + flag | instant | after hero fade |
| sheen sweep | 720ms, starts +120ms after panel fully visible | `data-alive` |

**Gates:** `bunx tsc --noEmit` 0 · `bun run lint` 0 · `bun run test:unit` 54 pass / 0 fail (7 new introFlow tests) · `bun run build` 0.

**Addendum — panel-children reveal (stagger + button glow), verified by recording**

After the user approved the dock ("the transition is best now"), one follow-up: panel content must build top → bottom after the hand-off, with the Install button as its own dimmed → glow beat. Implemented without touching the hero machine:

- `introFlow.ts`: additive `STAGGER` pacing (base 60ms, step 70ms, item 300ms, glow 480ms) + `staggerDelayMs`/`glowAfterMs` helpers (pure, tested). Machine edges unchanged.
- `ModelOnboarding.tsx`: `Reveal` wrapper (context-driven `data-reveal="armed"` while the hero plays; single flip after `intro → null` staggers items via `transitionDelay`); Choose view wraps heading, each model row, the all-models disclosure and the footer; `introItems` counts wrapped items so the shell flips `data-alive` only at `glowAfterMs(count)`. Plays exactly once per intro — later view changes/expansions never re-hide (context defaults to revealed; non-intro mounts start revealed).
- `theme.css`: `.voxix-onboarding-reveal` transform+opacity transition (translateY 14px while armed); border compensation for wrapped rows (`.voxix-onboarding-reveal + … .voxix-onboarding-option`); Install button pinned at `opacity: .5` pre-alive (reduced-motion exempt), `data-alive` → 480ms 0.5→1 transition + existing sheen sweep; all reduced-motion paths hard-stop.
- Verified live with wf-recorder frame series (genuine first run: flag cleared + `selected_model` blanked, then full-screen 60fps capture): draw → dock 480ms continuous decelerating transform, zero missing-logo frames → parked pixel-exact on slot → panel dim-in → top-to-bottom stagger (row 1 in while row 2 still hidden, frame-exact) → button at 0.5 through the whole stagger → glow to 1 after the last item → sheen. No frame with both layers half-faded, no flashes.
- User env restored after the test runs (`selected_model` restored from backup, app relaunched on Settings at 1017,23 902x1056, intro flag set so it won't replay).

**Gates (final):** `bunx tsc --noEmit` 0 · `bun run lint` 0 · `bun run test:unit` 57 pass / 0 fail · `bun run build` 0.

## Empty-transcript history fix agent log

### 2026-12-01 batch empty-transcript → Failed + retry-in-place (core/src only)

**Symptom.** canary-180m-flash returns Ok("") in 0.2–0.45 s on real 15–25 s
speech (parakeet transcribes all three clips fully; canary handled 92 s/238 s
clips fine → content-dependent). App bug 1: `batch.rs` saved a GUI history row
"regardless of outcome" with `unwrap_or_default()` → blank row; job marked
Completed because `Ok("")` is not `Err` → GUI error toast (with Retry) in
`actions.rs` never fired. App bug 2: Retry → `inproc::transcribe_batch` →
POST /v1/transcriptions → persisted ANOTHER WAV + ANOTHER history row per
click, then `Err("Recording contains no speech")`; `update_transcription`
never reached (evidence: 6 byte-identical duplicate WAVs/rows from 3 failures).

**Root cause confirmation.** Both verified: live repro against the daemon via
SDK + DB reads (rows 19/20 in the user's history.db are the orphan blanks
from the earlier SDK run — reported, NOT deleted). The canary empty-return
itself is a model behavior (decoder emits EOS immediately); the app-level fix
is to treat a content-free transcript on non-trivial audio as a FAILURE.

**Changes (all inside the listed files; every other dirty line untouched).**
- `core/src/service/batch.rs` (+~210, incl. tests):
  - `classify_batch_outcome(text, audio_sample_count, nonzero_samples,
    duration_ms)` — pure decision helper. `has_usable_text` (Unicode
    alphanumeric-aware, so CJK counts; "" / "   " / "…" / "?!." all empty) →
    non-empty = Success; empty + any-non-zero-decoded-sample + ≥1 s DECODED
    audio → `EmptyTranscript { code: "empty_transcript", message:
    "model produced no text for Ns of audio …; retry with a different model" }`;
    short (<1 s decoded) or all-zero audio keeps the historical benign
    Success(""). The gate is on DECODED sample count, not header duration
    (truncated/hostile headers can claim more than they carry). Chosen at the
    batch.rs layer, not engine.rs: engine trait is shared with the WS finalize
    path (`ws.rs:1900` swallows engine errors via `.ok()`) and batch.rs already
    holds both policy inputs (decoded samples + header duration) and the typed
    `BatchJobError`; CLI `--transcribe-file` and GUI direct-path semantics
    ("print empty / no paste") stay untouched.
  - `Ok(Ok(text))` arm routes through the classifier → Failed jobs get
    `retryable: true` error; the ~:491 Completed gate now writes no
    service_history row; WARN logged with job id (→ daemon file log).
  - `is_retry_of_existing(headers)` — internal `x-voxix-retry: 1` marker.
    When set: skip the WAV persist (step 3.5) AND the GUI history row.
    (Header, not in-process engine call: GUI and daemon are separate
    processes — an in-process decode would load a second model copy in the
    GUI, which `commands/history.rs`'s existing comment explicitly avoids by
    going through the daemon.)
  - GUI-row write now requires a usable transcript: no blank-text rows from
    ANY path (engine error, panic, empty transcript, retry). Genuine failures
    no longer keep a daemon-written row — consistent with `actions.rs`
    ~:1011–1025, where the toast path already creates the failed entry with
    its own entry_id (stale "can duplicate" NOTE there updated).
- `core/src/service/inproc.rs`: `transcribe_retry(app, samples)` — same
  transport/base-fallback/polling as the hot path, posts `x-voxix-retry: 1`;
  `transcribe_via` gained the `retry_of_existing` param (hot path passes
  false; behavior unchanged).
- `core/src/commands/history.rs` (`retry_history_entry_transcription`): early
  guards — no samples / <1 s / all-zero → clear Err, no row touched; calls
  `transcribe_retry` (in-place: no new WAV, no new row); empty-response
  belt-and-braces now `has_usable_text`-based; success → existing
  `update_transcription` (now actually reached). Missing audio file still
  errors via `read_wav_samples` (no row touched). 429 queue-full from a
  running job surfaces through the inproc poll mapping as a retryable Err —
  no row created. Concurrent double-retry: each POST takes the capacity-1
  command slot; the loser gets 429 → retryable Err, no row.
- `core/src/managers/transcription.rs` ~:1433: empty result now WARN with
  audio seconds + model id (was `info!` with no context).
- `core/src/service/mod.rs`: `install_serve_file_logger(&cfg.data_dir)` —
  the daemon previously installed NO `log` logger, so every log:: record it
  emitted was lost (the GUI's stderr pipe forwards at debug! into a process
  that had no logger either; under systemd stderr goes to journald only).
  New minimal append-only logger → `<data_dir>/logs/voxix-serve.log` at
  Debug, write-fail → logger disables itself. GUI and daemon now share the
  same logs/ directory (voxix.log / voxix-serve.log). lib.rs left untouched
  (heavy in-flight hotkey-sink work; the daemon-side fix is the clean one and
  also covers externally-started daemons).
- Tests (`batch.rs #[cfg(test)]`, 9): empty-on-real-audio → failure (with
  code+message assertions); whitespace/punctuation-only → failure;
  non-empty preserved verbatim; CJK counts usable; <1 s stays success;
  exactly-1 s boundary is failure; all-zero samples stay success at any
  duration; decoded-count gates (header lies); retry-header parsing.

**Case table (before → after).**
| Case | Before | After |
|---|---|---|
| Empty transcript, ≥1 s real audio | Completed + blank GUI row + no toast | Failed `empty_transcript` (retryable) + no row + GUI Err → toast/Retry |
| Empty transcript, <1 s | Completed, empty result | Unchanged (benign Success "") |
| All-zero samples, any length | Completed, empty result | Unchanged (benign Success "") |
| Whitespace/punctuation-only text | Completed + blank-ish row | Failed `empty_transcript`, no row |
| Engine Err / panic | Failed + blank GUI row | Failed + NO row (toast path owns the failed entry) |
| User cancel | No row | Unchanged |
| Retry success | New WAV + new row + orphan original | NO new WAV/row; entry updated in place |
| Retry of empty-model audio | New WAV + new row + Err | Failed job surfaced, nothing persisted |
| Retry, audio file missing | Err before any POST | Unchanged (Err, nothing persisted) |
| Retry while job running | 429 → generic Err | 429 mapped retryable Err, no row |
| Concurrent double-retry | 2 rows/2 WAVs risk | Loser gets 429, no row |

**Gates.** `cargo test -p voxix`: 273 lib (264 baseline + 9 new) + 46
integration (5 suites) — 0 failures. `cargo check`: 18 lib warnings =
baseline exactly (none in touched files). `cargo build` debug OK.

**Live verification.** The user's running daemon (pid 3448700) predates the
fix (its /proc exe is the deleted pre-fix binary) and the user is testing the
UI live in that app — NOT killed/restarted. Instead ran an ISOLATED side
daemon (new debug binary, `--data-dir /tmp/opencode/voxix-sidecheck`,
ephemeral port, models via symlinks to the hf_cache; user state untouched):
- SDK repro (same 3 clips): parakeet completed with full text (389/175/317
  chars); canary `state=failed` with
  `{"code":"empty_transcript","message":"model produced no text for 25.5s of
  audio …","retryable":true}` on all three (0 chars). 0 blank rows in the
  side history.db; 6 WARN lines with job ids in `logs/voxix-serve.log` plus
  the transcription.rs WARN with duration + model id.
- Retry semantics via raw POST with `x-voxix-retry: 1`: canary → failed (no
  error row), parakeet → completed 389 chars, WAV count 15→15, history rows
  6→6 (in-place confirmed live).
- Headless CLI (`--transcribe-file … --json`): parakeet 389 chars; canary
  `text: ""` exit 0 — benign-empty CLI semantics intentionally preserved
  (failure classification is scoped to the batch service path).
- `selected_model` in the user's settings_store.json verified untouched:
  `xix3r/voxix-parakeet-unified-en-0.6b-gguf/parakeet-unified-en-0.6b-Q8_0.gguf`.
**Not verified live:** the GUI toast + Retry button flow in the running app
(requires the user's stale daemon to restart with the new binary — next
natural app relaunch picks it up; no rows/WAVs deleted).

**For the user.** Rows 19 + 20 (`voxix-1796068793.wav`,
`voxix-1796068793-913900787.wav`) in
`~/.local/share/dev.xix3r.voxix/history.db` are blank-text orphans from the
earlier SDK repro — delete from History at will; all other rows are real
data and were not touched.

## Linux paste regression fix agent log

### 2026-12-01 paste default/migration/outcome-honesty (core/src/clipboard.rs + core/src/settings.rs only)

**Symptom.** On this machine (Hyprland Wayland): dictated text never pasted,
nothing reported. Chain: uncommitted change made Linux default `ShiftInsert`
(wtype chord) → chord tool exited 0 → the only completion log was a DEBUG line
in actions.rs → nothing pasted, nothing surfaced. Secondary: the v2 schema
migration rewrote an explicitly saved `ctrl_v` → `shift_insert` on Linux,
overriding user choice; clipboard restore/clear errors were swallowed by
`let _ =` (an observed orphan `xclip -selection clipboard` holder kept owning
the clipboard after a failed restore).

**Changes — core/src/settings.rs.**
- `impl Default for PasteMethod` (~:200): Linux default restored to
  `PasteMethod::Direct` (types text via native tools, no clipboard round-trip,
  no chord to lose); macOS/Windows stay `CtrlV`. All variants kept
  first-class; `CURRENT_SETTINGS_SCHEMA_VERSION` stays `2`.
- v2 migration (~:1175): deleted the `ctrl_v → shift_insert` rewrite block;
  kept the schema stamp + `updated = true`. Comment documents that migrations
  add missing keys and stamp the version, never rewriting an explicit saved
  choice.
- Tests (~:1399-1426): `linux_fresh_install_defaults_to_shift_insert` →
  `linux_fresh_install_defaults_to_direct` (asserts `Direct`);
  `linux_ctrl_v_paste_migrates_to_shift_insert` →
  `linux_saved_ctrl_v_survives_v2_migration` (asserts `CtrlV` preserved after
  the v2 stamp); `linux_current_schema_keeps_ctrl_v` unchanged. Added
  `assert_eq!(settings.paste_method, PasteMethod::CtrlV)` to the frozen
  v0.9.0 fixture test (locks "saved ctrl_v survives" for a realistic old
  store).

**Changes — core/src/clipboard.rs.**
- `PasteOutcome` enum (`Delivered`/`Unverified`/`Failed(String)`) + pure
  `classify_paste_outcome(direct, tool_result)` after `should_restore_clipboard`
  (~:58). Not cfg-gated; 4 unit tests in the tests module.
- `warn_unverified_paste_once()` (`std::sync::Once`): one-time WARN advising
  Settings → Paste method → Direct.
- `paste_via_clipboard` tail: chord result classified — `Failed` returns Err
  (error overlay in actions.rs stays correct), `Unverified` logs
  `info!("Paste chord sent via {method:?}; delivery not verified")` + the
  one-time WARN, still `Ok(())` (no false error overlay).
- `paste_direct`: one `info!("Direct paste delivered")` per `Ok(())` path
  (Linux native-tool arm and both enigo arms).
- `paste()`: `info!("Paste complete via {:?}", paste_method)` after
  `paste_result?` — the user-visible receipt replacing DEBUG-only completion.
- `is_wtype_usable`: doc comment rewritten (body untouched) — proves the tool
  can RUN (binary exists, compositor not KDE/GNOME), not that a chord reaches
  the target.
- De-`let _ =` 7 sites: pre-clear sites → `log::debug!` (best-effort);
  restore/clear-after sites → `log::warn!` with per-path messages. A failed
  restore is now visible instead of silently leaving the transcript's xclip
  holder owning the clipboard.
- Extracted `wait_for_x11_clipboard_text(expected, timeout_ms)` (cfg linux,
  read-only xclip -o / xsel --output probe, never synthesizes input); reused
  at the original pre-chord verify site (500 ms) and after the text restore
  on Wayland (200 ms, only when an X11 tool exists) with a `warn!` when the
  restore doesn't converge. No pid-tracking/kill logic added.

**Before/after (plan §3, confirmed).**

| Scenario | Before | After (implemented) |
|---|---|---|
| Fresh Linux default | `ShiftInsert` (chord, silent-failure path) | `Direct` (typed text, no clipboard/race) |
| Saved `ctrl_v`, schema v1 | Rewritten to `shift_insert` by v2 migration | Stays `ctrl_v`; schema stamped to 2 |
| Saved `shift_insert` | Used as-is | Stays (never rewrite; user picks Direct manually) |
| `Direct` user | Completion only at DEBUG | `info!("Direct paste delivered")` + `info!("Paste complete via Direct")`, classified `Delivered` |
| wtype chord exit ≠ 0 | `Err` after restore → error overlay | Same (`Failed`), classification explicit |
| wtype chord exit 0 | DEBUG-only; nothing reported | `info!("Paste chord sent via ShiftInsert; delivery not verified")` + one-time WARN; still `Ok(())` |
| Restore failure | `let _ =` silent; stale holder owns clipboard | `warn!` per failed restore + `warn!` if X11 restore doesn't converge |

**Gates.** `cargo test -p voxix`: **277 lib passed** (273 baseline + 4
classifier), 0 failed; integration 1+13+11+16+5 = 46 passed, 0 failed.
`cargo check`: **18 lib warnings = baseline exactly**, zero new, none in
clipboard.rs/settings.rs (settings.rs warnings at :402/:984/:1058 are
pre-existing, outside my edits). `cargo build` debug OK, 18 warnings.
`bunx tsc --noEmit` clean (exit 0); `bun run lint` clean (exit 0). UI
untouched (the required `SettingsTab.tsx:261` fallback change is routed to
the orchestrator per plan §6).

**Verified by unit test:** Direct is the Linux default; a saved `ctrl_v`
survives the v2 migration stamp at both schema v1 and the v0.9.0 fixture;
classifier mapping (chord exit 0 → `Unverified` with message preserved on
`Failed`, direct Ok → `Delivered`); restore/clear error paths now log.
**Needs live validation by the user (no synthetic input allowed):** (1) real
dictation into a GUI app + terminal with default Direct → text appears at
cursor, log shows `Paste complete via Direct`; (2) picker on ShiftInsert →
if nothing pastes, log shows `delivery not verified` + one-time WARN, no
error overlay; (3) clipboard restored after dictation and no stale
`xclip -selection clipboard` holder from voxix after paste settles. Actual
chord delivery cannot be proven on Wayland by any unit test — by design the
code reports `Unverified` instead of faking it.

**Not done / out of scope:** `utils.rs`, `input.rs` untouched (not needed);
`actions.rs`, `paste_tx/`, `shortcut/`, `ui/` untouched (plan §6 routes the
`SettingsTab.tsx` fallback change to the orchestrator). The running daemons
(pids 3448619, 3448700) were not touched — user relaunches to pick up the
fix.

## Hotkey Wayland fix agent log — 2026-12-01

Implemented `_PLAN_hotkey_wayland.md` verbatim (branch `dev`), orchestrator
sign-offs honored (§4.5 sink-file scope granted for Change 1+2+3). No
synthetic input, no compositor commands, running pids 3448619/3448700
untouched, no git history operations, forbidden files untouched.

**Baseline (Step 1, recorded).** `cargo test` (voxix-keys): 77 unit + 6
doc, 0 failed. `cargo test -p voxix`: 277 lib + 1/13/11/16/5 integration,
0 failed. `cargo check -p voxix`: 18 lib warnings, none in scope files
(pre-existing `rdev_backend.rs:169` "method `stop` is never used" noted).
`cargo build` OK. Tree already carried other agents' uncommitted work
(`d93b4da`/`b5e5c8e` era); all plan line anchors re-verified with grep
before each edit.

**Changes.**
- Step 2 — `core/crates/voxix-keys/src/manager.rs`: RC7 modifier-mismatch
  diagnostic. `ManagerState.mismatch_logged: HashMap<(HotkeyId, u32),
  Instant)` (:20), 5 s per-(id, held-bits) rate limit, `eprintln!` naming
  held vs required modifiers (:54-78, :109-126). Tests
  `modifier_only_hotkey_ignores_extra_modifier` (:694),
  `modifier_only_hotkey_no_refire_while_held` (:715),
  `modifier_only_unregister_stops_matching` (:732). Gate: 80 unit + 6 doc.
- Step 3 — `core/src/shortcut/voxix_keys.rs`: RC5 refusal lifted.
  `do_register` no longer rejects key-less hotkeys on Linux; registers
  them with an info log (:256-266). Delta vs plan snippet: the info log is
  guarded by `hotkey.key.is_none()` inside the existing
  `#[cfg(target_os = "linux")]` block — an unconditional log would have
  mislabeled every keyed hotkey AND changed non-Linux logging, which §2/§5
  promise stays byte-for-byte identical. Gate: check clean, 18 warnings.
- Step 4 — `core/src/shortcut/rdev_backend.rs`: RC2. `binding_to_modifier`
  → `pub(crate)`, tokenized, chord errors name voxix-keys (fail closed),
  unknown single token keeps the original message shape (:184-211). Tests
  `single_alt`/`alias_option`/`alias_super_family`/`chord_ctrl_super_err`/
  `unknown_token_err` (:213-252). Delta vs plan: `super+foo` tokenizes to
  two tokens so it hits the chord arm, not `[_single]`; the test asserts
  both arms with `"foo"` as the single-token case. Lib: 277→282.
- Step 5 — `core/src/shortcut/mod.rs`: (a) Linux modifier-only routing to
  voxix-keys first with rdev fallback in `register_shortcut_unchecked`
  (:218-235); (b) `init_shortcuts` startup loop via
  `register_shortcut_checked` (:120-141); (c) RC3 corrective listener swap
  in the sink-path `Complete` arm (:393-417) + `needs_listener_swap` pure
  helper (:514-527); (d) `validate_shortcut_for_implementation` takes
  `&AppHandle`, loud rejection of unservable modifier-only chords, both
  call sites updated (:605-636, :373, :461); (e) RC6 `debug!` → `warn!`
  in suspend/resume (:565-568, :599), `debug` import removed from mod.rs
  (the promotion left it unused — otherwise a new warning); (f) tests
  `is_modifier_only_*` + `needs_listener_swap_cases` (:1362-1400).
- Step 6 — `core/src/shortcut/linux_hotkey_sink.rs` (approved deviation):
  Change 1 RC9 time-based health check in `monitor_loop` (`last_health`
  :2735, `Ok(Some(_))` arm check :2759-2765, resets on reconnect :2745 and
  in `Ok(None)` :2772; doc comment updated :2719-2723). Change 2 comment
  above `same_effective_key` (:2067-2068). Change 3 status_note string
  (:2922-2925). Gate: full suite green, sink tests (FakeRegistrar) green.
- Step 9: GNOME fail-closed NOT implemented — recorded follow-up only.

**Gates (final).** voxix-keys: **80 unit + 6 doc, 0 failed**. `cargo test
-p voxix`: **285 lib** (277 + 5 rdev + 3 mod.rs = 285; net +3 because the
rdev module is Linux-cfg'd) + 1/13/11/16/5 integration, **0 failed**.
`cargo check -p voxix`: **18 lib warnings = baseline exactly**, zero new,
none in touched files. `cargo build` OK. `cargo fmt --check`:
voxix-keys crate exit 0; my four core files clean via `rustfmt --check
--edition 2021` (exit 0); whole-core `cargo fmt --check` still flags
pre-existing non-plan files (`clipboard.rs`, `managers/transcription.rs`,
`service/batch.rs` — other agents' work, not reformatted per the no-
reformat rule). `bunx tsc --noEmit` exit 0; `bun run lint` exit 0.

**Delta vs plan §5 table:** `("alt+space","option+space")` in the
`needs_listener_swap` plan test was labeled "same canonical sink → false",
but `space` is non-printable (`is_printable_key` covers single
alphanumeric/punct tokens only), so both sides are `Ok(None)` and the
verbatim helper yields **true** — semantically required (the old `alt`
listener must stop and the `alt+space` listener must start). Test encodes
`true` with a comment; helper code is exactly the plan's.

**Unit-tested vs needs-live-keypress:** tested — parse/route semantics
(`binding_to_modifier` arms, `is_modifier_only`, `needs_listener_swap`),
manager matching (modifier-only fire/no-refire/unregister, extra-group
rejection), sink manager 14 tests unchanged green. Needs live (user,
§7 checklist): real evdev delivery under native Wayland focus; whether
Hyprland actually consumes `super+/` (no `/` leak); RC9 starvation fix
proved only by live monitor logs (unbind → ≤60 s re-apply → Healthy);
keyd-induced mismatch visibility via the new diagnostic; the
`change_binding` end-to-end transaction (AppHandle/settings store only
exercised by pure helpers).

**Live checklist for after the user restarts the app** (plan §7, NOT
executed here): (1) startup log shows `Registered modifier-only hotkey
...` and the duplicate `rdev: registered binding ... as modifier` pair is
gone; (2) change Transcribe to `ctrl+super` → fires on exactly
Ctrl+Super, Alt does not; (3) change to `super+/` → sink `adopted as
external` still logged, Super+/ fires and `/` does NOT reach the focused
app; (4) user runs `hyprctl keyword unbind SUPER,slash` → ≤60 s health
check re-applies the sink → `Healthy`, `/` stops leaking (user executes
the compositor command, not the agent); (5) with keyd active, a
non-firing press must show the new `voxix-keys: '...' pressed with held
modifiers [...]` line; (6) garbage via reset/config must toast "Could not
set shortcut", never save a dead binding.

**Not done / out of scope:** GNOME Wayland fail-closed gating (§3.0.3,
§6 step 9) — next task; `settings.rs`/`clipboard.rs`/`input.rs`/`ui/**`/
`Cargo.toml`/`Cargo.lock` untouched; app not restarted; no settings
written.

## Cross-platform Batch A agent log — 2026-12-01

Plan: `_PLAN_crossplatform_hotkeys.md` §4 (Batch A), executed §7 step 2 order.
Commits (branch `dev`): `14052a2` (probe+bindcode+keysym fallback), `239e4c2`
(cross-representation conflict detection), `2ab3451` (fail-closed gate +
generators + gate wiring), `28df98c` (UI union + bindings regen), `c0a010e`
(rustfmt-only follow-up).

**Changes (file:line anchors in HEAD):**
- `core/crates/voxix-keys/src/platform/linux/keycode.rs:172` — `key_to_key_code`
  reverse map (letters/digits/F1–F24/sink punctuation only; media/jis/mouse/
  navigation → None). Tests: round-trip over every stable key, anchors
  Slash→53/A→30/F13→183/F24→194, unstable-keys rejection. `lib.rs:151`
  exposes `platform_key_to_key_code`.
- `core/src/shortcut/linux_hotkey_sink.rs` — `parse_hyprland_version` (:771,
  both `Hyprland 0.51.1 built…` and `Hyprland, version 0.57.2` shapes),
  `SinkBindMode` + `sink_bind_mode` matrix (:806): <0.56.0 → Code (verified
  live 0.51.1), 0.56.x → Keysym (regression window), ≥0.57 → **Keysym
  for now** per plan §9 (Code flip needs the §8 VM binds-JSON evidence;
  TODO comment in place), unparsable → Keysym + one warn.
  `HyprlandControl::version` (:1470) with `OnceLock` cache in
  `HyprctlControl` (parse failures cached, spawn failures retried);
  `FakeControl` gains `version` (defaults `(0,51,1)`) + `fail_version` +
  `drop_next_binds` (scripts the 0.56.x never-store behavior). `HyprBind`
  gains `#[serde(default)] keycode` (:996). `SinkKey.keycode` = wire-form
  identity (0 = keysym form); `xkb_code` (:1193), `hyprland_code_bind_arg`/
  `hyprland_keysym_bind_arg` fixtures; `sink_spec_with_mode` (:1298) keeps
  `sink_spec(raw)` signature + no-op semantics (`needs_listener_swap_cases`
  green unmodified). `ensure_spec` probes → mode → spec; `verify_applied_locked`
  asserts the exact Code form via `code_bind_observed` (:1004); ONE bounded
  Keysym retry on Code VerificationFailed records the applied spec in
  `DesiredSink` (unbind/remove use the applied form; `unbind_arg_for`
  :1004 area picks the observed wire form). Dual-form desired-map lookups in
  `tracked_ownership`/`diagnostic_apply`/`diagnostic_remove` (both wire
  forms, applied form wins). `classify_binds` resolves cross-representation
  same-key binds via `keysym_resolves_to_keycode` (:1067) both directions.
  Gate: `SinkSupport`/`classify_sink_support` (:876 area, exhaustive table),
  `blocked_hint_line`/`blocked_no_sink_message` (§4.3 message texts incl.
  GNOME/KDE/gamescope variants), `emit_gate_blocked` (SAFETY_EVENT wire
  name, `HotkeySafetyCode::UnsupportedSession`, compositor populated).
  Generators `river_line`/`labwc_line`/`wayfire_line` (verified against
  riverctl(1), labwc-config(5), wayfire config conventions) +
  `xkb_canonical_keysym`; `detect_compositor` gains
  river/labwc(LABWC_PID)/wayfire(WAYFIRE_SOCKET)/cosmic/gamescope
  (GAMESCOPE_WAYLAND_DISPLAY)/cinnamon (primary-source env facts);
  `build_linux_sink_info` Wayland branch is a per-compositor match.
  25 sink tests total (14 pre-existing UNMODIFIED-green + 11 new).
- `core/src/shortcut/mod.rs` — `gate_unsupported_session` (:176) wired into
  `register_shortcut_checked`'s manager-absent branch (:213): Linux +
  Wayland + printable → classify → Blocked event + `Err(message)`;
  Hyprland-without-manager passes through (pre-setup race, not unsupported);
  `resume_all_shortcuts` manager-absent branch (:659) and `change_binding`'s
  register call (:535) route through the gate. Env-mutation test under
  ENV_TEST_LOCK (+ manual HYPRLAND_INSTANCE_SIGNATURE/DESKTOP_SESSION
  save/restore — the utils helpers don't cover compositor vars).
- `ui/voxix/useHotkeySafety.ts` — union member `"unsupported_session"`.
- `ui/bindings.ts` — regen via the project's Specta flow (headless debug run
  with CARGO_MANIFEST_DIR set); diff purely additive (new variant + the
  previously pending sink types, byte-identical to the shipped
  declarations; 0 deletions).

**Deltas from the plan (4, all justified):**
1. **≥0.57 defaults to Keysym, not Code** — plan §9 explicitly authorizes
   this pending VM binds-JSON evidence; TODO comment cites it.
2. **`bind_matches` tolerant-key clause + classify-level cross-form
   resolution instead of identity-level physical keys** — an earlier
   physical-identity design made the 14 pre-existing tests fail (their
   fixtures are keysym-form; assertions are forbidden to edit). Plan-exact
   semantics (§4.2: same-key match = modmask+mouse AND bind_matches OR
   resolver OR mirror) keep all 14 green unmodified.
3. **Probe placement**: `ensure_spec` calls `control.version()` per ensure
   (prod `HyprctlControl` caches in OnceLock, so one spawn per session;
   tests get deterministic per-harness behavior). The plan's "logged once"
   warn is per failed ensure attempt, deduplicated in prod by the cache.
4. **Commit split by separable content** — the plan's titles 1/2 couldn't
   split intra-file without breaking "each step green": the mirror
   direction of the resolver is load-bearing for the pre-existing tests'
   keysym fixtures on the Code path. Commit 1 carries the classification
   resolution (needed for greenness), commit 2 the tolerant bind_matches
   hardening + dedicated conflict test; commits 3/4 map 1:1.

**Verbatim gate counts (final tree):** `cargo test -p voxix` = **301 lib**
(+1/13/11/16/5 integration, 0 failed; baseline 285 + 16 new);
`voxix-keys` = **83 unit + 6 doc, 0 failed** (baseline 80+6);
`cargo check -p voxix` = **18 lib warnings** (baseline 18, none in touched
files); `cargo build -p voxix` success; `rustfmt --check --edition 2021`
clean on all 4 touched Rust files; `bun run lint` 0, `bunx tsc --noEmit` 0,
`bun test ui/voxix/useHotkeySafety.test.ts` 8/8; bindings regen compiles
(and is what produced the committed bindings.ts).

**Unit-tested vs needs-simulation (§8 Batch A rows = the simulation
contract, all OWED to the harness agent):**
1. code-mode sink on nested Hyprland 0.51.1 (binds -j shows keycode:61;
   uinput SUPER+slash consumed; unbind removes exactly our bind);
2. layout independence (headless sway xkb_layout fr: bindcode Mod4+61
   consumes slash position while bindsym control does not);
3. 0.56.x fallback (VM 0.56.2: probe logs Keysym fallback, keysym binds);
4. fail-closed gate (headless sway: unsupported_session banner, hint line
   logged, key types normally, no dictation);
5. gate passes X11 (Xvfb: printable registers, no banner).

**Out-of-scope / encountered:** pre-existing uncommitted work in
`core/src/lib.rs`, `core/src/shortcut/tauri_impl.rs`,
`core/crates/voxix-keys/src/listener.rs`, most of `ui/bindings.ts`, and
~60 other files (another workstream) — left untouched except bindings.ts's
pure-additive regen. Pids 1887656/1887731 untouched; no hyprctl commands
run in the live session; no settings writes; no git history operations.
`useHotkeySafety.test.ts` (8/8) exercises the union via classify
behavior; a dedicated unsupported_session fixture there is owed-sim
surface only if the harness asserts it.

## Cross-platform Batch B agent log (2026-12-02)

Batch B landed as 3 commits on `dev` (planned series per §7 step 3):
`bfc4913` refactor(sink): extract CompositorSinkDriver trait, Hyprland
behavior unchanged · `4da424a` feat(sink): sway i3-IPC sink driver with
bindcode primary and keysym retry · `939fcd5` feat(shortcut): select sway
sink driver and flip sway gate branch to managed.

**What changed:**
1. `core/src/shortcut/compositor_sink.rs` (NEW): `CompositorSinkDriver`
   trait (compositor/ensure/remove/health_check/next_event/reconcile +
   `hyprland_control()` default-None seam), `EnsureReceiptKind`,
   `DriverEvent::ConfigReloaded`. `HyprlandDriver` (in linux_hotkey_sink.rs)
   wraps the existing `HyprlandControl`; classification-driven
   ensure/reconcile stay manager-side over the seam (behavior-identical).
2. `core/src/shortcut/linux_hotkey_sink.rs`: manager stores
   `driver: Arc<dyn CompositorSinkDriver>`; `monitor_loop` matches
   `DriverEvent` and preserves the RC9 time-based health interval
   (`last_health` + `Ok(Some)/Ok(None)/Err` arms); `PlatformProbe::
   SwayWayland`; driver selection in `new()` (sway+Wayland+SWAYSOCK →
   SwayDriver else HyprlandDriver) mirrored in `applies()`; sway arms in
   ensure/diagnostic/remove/reconcile/check_health/shutdown route through
   the driver contract (Hyprland flows untouched behind `is_hyprland()`);
   `build_linux_sink_info` sway branch flips to managed (`sway-ipc`,
   runtime_bind shown, honest no-query status_note; no-SWAYSOCK keeps the
   config-line hint); diagnostic apply/remove accept sway sessions;
   `HEALTH_CHECK_INTERVAL` widened to pub(crate).
3. `core/src/shortcut/sway_hotkey_sink.rs` (NEW): `SwayControl` trait,
   `SwayctlControl` (raw i3-IPC over `$SWAYSOCK`), `SwayDriver`, pure
   `sway_bind_arg`/`sway_unbind_arg` (+8 xkb convention, Mod1/Mod4 names),
   11 unit tests (fixtures, reply parsing incl. per-command success flags,
   ensure/retry/bounded-block, manager register/unregister roundtrip,
   reload reconcile + Healthy, rejection-block + recovery).
4. `core/src/shortcut/mod.rs`: module wiring + gate `SwaySink` branch flips
   to managed (it now only fires when the manager is absent, i.e. SWAYSOCK
   unusable → Blocked-with-hint as before).

**Plan deltas — sway-version-driven decisions (all primary-source + harness
verified BEFORE the driver commit, §7 step 3d):**
- **GET_VERSION = 7, not 4** as the plan drafted (4 is GET_TREE). sway
  `include/ipc.h` (1.10.1) + sway-ipc(7) agree; corrected in code.
- **`SUBSCRIBE ["reload","exit"]` is invalid** — sway's subscribe handler
  accepts only workspace/output/barconfig_update/bar_state_update/mode/
  shutdown/window/binding/tick/input (`ipc-server.c:745-777`). Live proof:
  `swaymsg -m -t subscribe '["reload","exit"]'` → `{"success": false}`
  rc=2. The driver subscribes `["workspace","shutdown"]`: reload arrives as
  a WORKSPACE event `change:"reload"` (sway `commands/reload.c:34`
  `ipc_event_workspace(NULL, NULL, "reload")`); exit arrives as SHUTDOWN
  `change:"exit"` (`main.c:41`). Both proven live (workspace::reload
  delivered on `swaymsg reload`).
- **`unbindcode` semantics**: success-reply on a bound key, and a SECOND
  unbindcode fails with "Could not find binding `Mod4+61` for the given
  flags" — the negative control proves removal is real. Effectiveness also
  proven via BINDING-event before/after re-inject (bindcode 9 wtype-0.4
  probe). `unbindsym` same. Removal is NOT restricted to config reload
  (confirms harness Finding #1).
- **`--no-warn` applies and is idempotent** on 1.10.1 (re-apply over an
  existing bind → `success:true`, no swaynag): the health-check re-apply
  model is the only verification option (no get_binds), so `--no-warn` is
  part of every applied bind argument.
- **Bindcode accepted verbatim**: `bindcode --no-warn Mod4+61 exec
  /bin/true` → `success:true`; `bindsym --no-warn Mod4+slash …` too.
- Ownership divergence (plan §5.2, documented in the module doc): sway has
  no AdoptedExternal — always Owned, remove always allowed, `--no-warn`
  overwrite documented (no provenance query exists to distinguish a
  pre-existing identical bind).

**Verbatim gate counts (final tree):** `cargo test -p voxix` = **330 lib**
(+13/11/16/5 and 1/… integration — full set 1/13/11/16/5, 0 failed; delta
vs pre-Batch-B working tree = +3: 1 `hyprland_behavior_unchanged` replay +
2 manager-level sway tests beyond the 8 sway unit tests counted in the 8
earlier; precise per-file: linux_hotkey_sink 30 tests, sway_hotkey_sink 11
tests); `voxix-keys` = **83 + 6 doc, 0 failed**; `cargo check -p voxix` =
**18 lib warnings (0 new)**; `cargo build` success; `rustfmt --check
--edition 2021` clean on all 4 touched files; `bun run lint` 0,
`bunx tsc --noEmit` 0 (B touches no UI). Hyprland containment: all 29
pre-existing sink tests pass with ZERO assertion edits (construction flows
through `with_deps`, which wraps FakeControl in HyprlandDriver internally).

**Live harness verification (§7 step 3d, BEFORE the driver-selection
commit; headless sway 1.10.1 in docker, run of `_TESTENV`-based probe +
substrate smoke):**
- `GET_VERSION` (type 7) parses: `{"human_readable":"1.10.1","variant":
  "sway","major":1,"minor":10,"patch":1,…}`.
- `bindcode --no-warn Mod4+61 exec /bin/true` → `[{"success": true}]`;
  `bindsym --no-warn Mod4+slash exec /bin/true` → `[{"success": true}]`;
  idempotent re-apply → `[{"success": true}]`.
- `SUBSCRIBE ["reload","exit"]` → `{"success": false}` (invalid names —
  plan §5.2 corrected); `SUBSCRIBE ["workspace","shutdown"]` +
  `swaymsg reload` → `{"change": "reload", "old": null, "current": null}`
  delivered.
- `unbindcode Mod4+61` → `[{"success": true}]`; second `unbindcode` →
  `[{"success": false, "error": "Could not find binding \`Mod4+61\` for the
  given flags"}]` (removal real); `unbindsym Mod4+slash` → success.
- Effectiveness: BINDING event fired with `bindcode 9 nop` bound, zero new
  events after `unbindcode 9` on re-inject.
Probe script: /tmp/opencode/sway_ipc_probe.sh (transient, not committed);
substrate smoke via `tests/env/sway_headless.sh` (all 5 assertions ok).
If `unbindcode`/`--no-warn` had misbehaved on 1.10.1 the driver would have
degraded gracefully (skip removal + log) — not needed; evidence recorded.

**Unit-tested vs owed-simulation (§8 Batch-B rows = OWED to the harness/
sim agent, not run by this implementer):**
1. sway sink E2E (row "B: sway sink E2E"): app with printable binding
   against headless sway — registration → `bindcode` applied (marker
   proves exec /bin/true consumed); uinput `SUPER+slash` → foot gets
   nothing + marker fires; `swaymsg reload` → ≤60 s reload-event/health
   path re-applies (marker fires again). The harness pieces exist
   (`sway_bind_verify.sh`, `sway_leak_probe.sh`); the app-level E2E case
   is the follow-up executor's work (uinput marker into the headless
   session + voxix app with SWAYSOCK exported).
2. Owed unit-adjacent: 0.57.x binds-JSON shape unaffected here (sway has
   no binds query), but the §8 layout-independence row (fr layout bindcode
   consumption) remains the harness's proof for the same code path shape.
Unit-tested here: sway arg fixtures (code+keysym+mods+alt+bare),
reply parsing (multi-command partial failure, parse_error, flag-less),
ensure success/retry/bounded-block, reload+disconnect events, health
re-apply reporting, applied-form unbind, manager register/unregister/
reconcile/block-recover.

**Out-of-scope / encountered:** pre-existing uncommitted Batch-C work by
another session in `core/src/shortcut/tauri_impl.rs`,
`core/src/shortcut/voxix_keys.rs`, and untracked
`core/src/shortcut/portal_backend.rs` / `sequoia_chord.rs` — left
untouched and excluded from all three commits. `lib.sh`'s protected-pid
list (1887656/1887731) needed no update for the runs; the voxix processes
were NOT running at the time of the final harness re-run (environment
restart between sessions) — no voxix process was started, stopped, or
signaled. No hyprctl commands in the live session; no settings writes; no
git history operations; no EVIOCGRAB/uinput anywhere (harness-only input
injection inside disposable docker containers). One harness-side hiccup:
`tests/env/lib.sh` sets `set -euo pipefail`, so bare failing command
substitutions abort probe scripts — worked around in the probe only
(guards), no harness file edits needed.

## Cross-platform Batch C-lite agent log — 2026-12-02

Implementer session for the three disjoint Batch-C-lite slices of
`_PLAN_crossplatform_hotkeys.md` (portal state machine, paste messaging,
macOS hardening). The gate integration (Portal branch upgrade,
`HotkeySafetyCode::PortalPending/Unavailable/Failed` variants, consent
timers, UI union) is explicitly NOT in this batch — it lands with
C-integration after Batch B. Branch `dev`.

### Commits (3, staging by explicit path / index-level content)

- `83ad813` feat(portal): GlobalShortcuts consent state machine and ashpd backend
- `b96ef28` feat(paste): uinput probe and actionable GNOME/KDE paste guidance
- `356d49b` feat(macos): separate permission surfaces, F5 dual-code resolution, Sequoia chord guard

### Slice 1 — `core/src/shortcut/portal_backend.rs` (new file only)

Pure consent state machine (no zbus in unit tests): `PortalConsent`
{Granted, Pending, Unavailable}, `ConsentEvent`
{BindOk, BindErr, ListEmpty, ListNonEmpty, StreamDeath, ProbeUnavailable},
`next_state(state, event)` + 8 transition tests and a lifecycle replay.
Pending vs denied is not distinguishable through the portal API
(electron#52218 / portal spec); both surface as Pending with the honest
"waiting for approval … System Settings" text, bounded re-poll constants
(15 s interval × 10 min budget) recorded for the gate's timer. Message
fixtures: `portal_pending_message` (GNOME/KDE System Settings pointer),
`portal_failed_message` (retryable post-grant failure),
`portal_unavailable_message` (GNOME 48+/KDE Plasma 6 floor).
`PortalShortcut {binding_id, raw}` → `NewShortcut` WITHOUT
`preferred_trigger` (portal trigger spec is keysym-based; PR #172 omits
it for the same reason — the evdev trigger remains the only firing path).

Async layer behind the state machine (ashpd):
`PortalBackend::{connect, probe_and_bind, poll_consent, rebind_all,
spawn_liveness_logger}` modeled on global-hotkey PR #172: bind response
deliberately ignored (GNOME 48 xdp-gnome#177; fixed in 49 — evidence comes
from `poll_consent`'s `list_shortcuts` after a grace delay; non-empty ⇒
Granted via the permission store), portal-restart recovery =
error-tolerant session close → recreate → rebind. `Activated`/
`Deactivated`/session-closed streams are LOG-ONLY (double-fire guard,
plan §2.3 — never dispatched). `PORTAL_APP_ID = "dev.xix3r.voxix"`.

**Dependency decision (plan §6.5 risk, verified):** the plan pinned ashpd
0.14.3, but 0.14.3's `zbus = "^6"` would pull a SECOND registry zbus 6.x
alongside the vendored `[patch.crates-io]` zbus 5.13.2 (verified against
crates.io metadata: ashpd 0.14.0–0.14.3 all require zbus ^6; 0.13.0–
0.13.13 require zbus ^5.13). Pinned **ashpd 0.13.13** instead — the
GlobalShortcuts API surface is identical between 0.13.13 and 0.14.3
(verified against both sources: `new/version/create_session/
bind_shortcuts/list_shortcuts/receive_activated/receive_deactivated/
receive_shortcuts_changed`, `NewShortcut::{new,preferred_trigger}`,
`Session::{close,receive_closed}`, `BindShortcutsOptions`,
`ListShortcutsOptions`, `CreateSessionOptions`, `Error::PortalNotFound`,
`ResponseError::{Cancelled,Other}`). `cargo tree` proof: ashpd →
zbus 5.13.2 (path, the vendored fork) — exactly one D-Bus stack; NO
gtk4/glib deps (its `tokio` feature flips the vendored zbus to the tokio
runtime; lock delta is exactly the ashpd package + the `tokio` line in
zbus + the `tracing` line in tokio). getrandom 0.4.1 / enumflags2 0.7.12
already in the lock; rust-version 1.87 ≤ toolchain 1.100.

The mod.rs module declaration rode into Batch B's `939fcd5` commit (the
file was concurrently rewritten by that agent; its commit swept the
already-staged decl). Functionally identical placement — recorded here
for the audit trail.

### Slice 2 — `core/src/clipboard.rs` (§6.2)

Current WARN strings verified first (they changed in d93b4da). Changes:
GNOME chord-tool WARN → the plan fixture (dotool uinput rule + `input`
group / ydotoold systemd unit + `input` group, switch to Direct for
typing, XWayland still works); KDE WARN mentions kwtype (KWin fake-input)
for Direct + dotool/ydotool for chords. New `uinput_writable()` probe
(`/dev/uinput` OpenOptions write check, same shape as
`check_dotool_ready`) gates the permission-hint suffix ("grant the
`input` group / udev rule, then re-login"). Message assembly is the pure
`chord_tool_warn_text(desktop, tool_present, uinput_ok)` with 4 fixture
tests (GNOME/KDE × uinput-ok/denied + tool-present variant). NO chain
reordering (wtype → dotool → ydotool untouched), NO default change
(Direct stays), NO settings.rs touch; Batch A's honest WARN +
`PasteOutcome` machinery unchanged.

### Slice 3 — macOS hardening (§6.3, compile-gated)

- `core/src/macos_permissions.rs` (new): `MacosGrant`,
  `MacosPermissionStatus {accessibility, input_monitoring, event_posting,
  degraded_mode}`, `#[tauri::command] #[specta::specta]
  macos_permission_status_command`. Direct FFI, no new dependency:
  `AXIsProcessTrustedWithOptions` (ApplicationServices;
  kAXTrustedCheckOptionPrompt=false, CFDictionary built/released by hand)
  + `IOHIDCheckAccess` (IOKit). **FFI values verified against Apple
  headers via the objc2-io-kit bindings** (not guessed):
  kIOHIDRequestTypeListenEvent=1 / PostEvent=0; Granted=0 / Denied=1 /
  Unknown=2. The FFI shape follows tauri-plugin-macos-input-monitor [S8]
  (cross-checked its live repo, now `tauri-plugin-key-intercept`).
  `degraded_mode_text()` covers the VoiceInk #735 silent-failure class
  (Accessibility granted + Input Monitoring missing ⇒ tap delivers only
  FlagsChanged) and the enigo paste case (Accessibility missing ⇒
  CGEventPost fails silently [S6]); `log_startup_permissions()` is the
  warn-once hook beside `secure_input::init`.
- voxix-keys F5 duality: `map_function_row_keycode(keycode,
  secondary_fn)` — 0x60 → F5 always; 0xB0 + fn-flag → Dictation; 0xB0
  without → F5 (media-mode F5 was missed entirely [S8]). Wired into
  `event_tap_callback` KeyDown/KeyUp via `flags_have_fn(flags)`; 4
  macos-cfg'd tests. `Key::Dictation` semantics unchanged.
- Sequoia chord guard: `core/src/shortcut/sequoia_chord.rs` (new) — pure
  `sequoia_option_chord_degraded(raw, OsVersion)` (15.0–15.1 window;
  option/shift-only chord classification; revert shipped in 15.2; 7
  tests, runnable on any OS via a standalone harness) + compile-gated
  `NSProcessInfo.operatingSystemVersion` probe (objc_msgSend on
  Foundation, injectable `OsVersion` for tests). Wired warn-only into
  `tauri_impl::validate_shortcut` and `voxix_keys::validate_shortcut`
  (registration proceeds — never hard-fail on the reverted OS bug).

macOS compile evidence: `cargo check --target aarch64-apple-darwin
--all-targets` = 0 errors for voxix-keys locally; the core module was
verified with a standalone crate harness on the same target (0 errors
including its test module; the full-core mac cross-check dies earlier in
objc2-exception-helper's ObjC build, which needs a real mac toolchain —
**the repo's macos-26 release CI job is the authoritative compile gate**;
not run here, plainly owed).

### Gates (verbatim, final tree at 356d49b)

- `cd core && cargo test -p voxix`: **330 lib passed, 0 failed** +
  integration 1 / 13 / 11 / 16 / 5, 0 failed (Batch B's landed tests
  included; Batch A baseline was 301 lib).
- `cargo test -p voxix-keys` (in crates/voxix-keys): **83 unit + 6 doc,
  0 failed**.
- `cargo check -p voxix`: **18 lib warnings** (exactly the Batch A
  baseline; ashpd/portal adds zero — the file carries the same
  `#![allow(dead_code)]` checkpoint posture as linux_hotkey_sink).
- `cargo build -p voxix`: success.
- `rustfmt --check` on every touched file: clean (the only fmt drift in
  the tree is in `managers/transcription.rs` / `service/batch.rs` —
  another session's in-flight files, not touched here).
- `bun run lint` clean; `bunx tsc --noEmit` clean (C-lite touches no UI).

### Unit-tested vs owed-simulation split

Unit-tested here: portal transitions + message fixtures, paste-message
fixtures (pure), Sequoia classification + version window, macOS
degradation classifier + IOHID trichotomy + serde round-trip, F5 dual-code
matrix (macos-cfg'd, compile-gated on Linux).

Owed to C-integration / manual (plan §8 C rows, NOT run here):
portal-granted path (nested KWin + xdp-kde with permission-store
pre-grant, `flatpak permission-*` for `dev.xix3r.voxix`); portal dialog UX
(GNOME 48/49 VM, dismiss ⇒ Pending banner, grant ⇒ Healthy,
`flatpak permission-reset`); portal-absent path on headless sway; paste
tooling probes (dotool/ydotoold into headless sway, kwtype into nested
KWin, message text matches §6.2 fixtures); macOS runtime checklist
(separate Accessibility/Input Monitoring toggles, F5 in both function-key
modes, Sequoia 15.0/15.1 chord behavior, degraded-mode warning text);
CI mac compile gate observation.

### Integration lines owed to C-integration (exact list)

1. `core/src/lib.rs`: `app_handle.manage(...)` for the portal backend
   state (one line, beside the existing HotkeySinkManager manage at the
   top of `initialize_core_logic`), and the
   `macos_permission_status_command` registration in the
   `collect_commands![...]` list (+ `MacosPermissionStatus` in the specta
   type export list) + the `macos_permissions::log_startup_permissions()`
   call beside `secure_input::init`.
2. `core/src/shortcut/mod.rs`: the `SinkSupport::Portal` branch in
   `gate_unsupported_session` upgrades from the Blocked-with-hint message
   to `probe_and_bind` + consent polling (Pending/Granted/Unavailable →
   `HotkeySafetyCode::PortalPending/PortalFailed/BlockedNoSink` emission,
   15 s × 10 min re-poll timer then settles Blocked).
3. `core/src/shortcut/linux_hotkey_sink.rs`: new `HotkeySafetyCode`
   variants `PortalPending`, `PortalUnavailable`, `PortalFailed`
   (Specta enum; the file is Batch-B-owned right now — do not touch
   concurrently).
4. `ui/voxix/useHotkeySafety.ts`: extend the `code` union with
   `portal_pending` / `portal_unavailable` / `portal_failed`; regenerate
   `ui/bindings.ts` via the Specta flow.

### Coordination notes

- Batch B committed concurrently (bfc4913, 4da424a, 939fcd5, bbca8d6);
  `linux_hotkey_sink.rs` / `mod.rs` / `sway_hotkey_sink.rs` /
  `compositor_sink.rs` were treated as foreign at all times. One transient
  conflict: their mid-write `linux_hotkey_sink.rs` briefly broke the lib
  build (unresolved import, then non-exhaustive match while adding
  `PlatformProbe::SwayWayland`) — resolved itself when their commits
  landed; re-ran gates on the merged tree. Their `bbca8d6` accidentally
  carried one line of my staged Cargo.lock (the ashpd package block);
  this session's portal commit carries the matching Cargo.toml line and
  the two feature-forced lock lines, so the dependency as a whole is
  coherent as of `83ad813`.
- Protected pids 1887656/1887731: gone from the process table before any
  work started (environment restart, confirmed via /proc) — nothing was
  started, stopped, or signaled. No settings writes; no synthetic input;
  no compositor commands in the live session; no git history operations
  beyond commit/stage of my own files (never reset/checkout/stash-restore
  user content; two Cargo.lock stash push/pops were self-contained
  lockfile-only probes that ended clean).
- Two aborted early commit attempts (5ec280d/53a5bb9) had swept Batch B's
  in-flight dev-deps into the Cargo.toml/lock via `git commit <paths>`
  (which commits working-tree content, not the index); both were
  discarded before final landing — the landed portal commit stages
  index-level content only. `git commit --amend` (61330ff) and the final
  `83ad813` both verified committed content byte-for-byte against the
  intended ashpd-only manifest.

## Session log — 2026-12-01/02 night (orchestrator): hotkey/paste/cross-platform effort

**User-reported bugs that started this work:**
1. `super+/` and `ctrl+super` hotkeys saved in UI but dead when pressed.
2. Auto-paste silently failing on Linux (logs claimed success, nothing landed).
3. The hotkey's `/` key leaking into focused inputs (a ~150-slash row pasted into a terminal chat).
4. Paste working in web inputs but not terminals (user saved `ctrl_v`/`shift_insert` chord paths).

**Root causes found (all verified in source + logs):**
- rdev Linux backend = X11 XRecord via XWayland → blind under native Wayland focus.
- `binding_to_modifier` rejected multi-modifier chords; errors swallowed at `debug!`.
- `change_binding_transaction` treated sink-less→sink-less as "same key" → listener never swapped (RC3).
- `resume_all_shortcuts` re-read stale disk settings during binding changes (RC4).
- voxix-keys refused modifier-only hotkeys on Linux (RC5).
- Sink health check starved: only ran on 60s socket-silence, so any event traffic
  starved it → vanished suppression bind = sustained silent `/` leak (RC9).
- Linux paste default changed to ShiftInsert + v2 migration rewrote saved `ctrl_v`
  (uncommitted regression); wtype chord exit-0 reported as success with DEBUG-only log.
- Clipboard restore failures swallowed via `let _ =` → orphan `xclip` holders.

**Fixes shipped (this session, all committed):**
- `d93b4da` paste: Linux default → Direct; migration never rewrites saved choices;
  PasteOutcome{Delivered,Unverified,Failed} honest reporting; restore errors logged.
- `b5e5c8e` UI: paste-method fallback aligned with Direct default.
- `329350d` hotkey: modifier-only → evdev backend; corrective listener swap; time-based
  sink health check (RC9 leak closed); mismatch diagnostics (keyd visibility).
- Batch A `14052a2..28df98c`: keycode sinks (layout-independent) + Hyprland version
  probe (0.56.x keysym fallback) + fail-closed gate for compositors without a sink
  path + river/labwc/wayfire config-line generators + `unsupported_session` banner.
- Batch B `bfc4913..939fcd5`: CompositorSinkDriver trait (Hyprland byte-stable, all
  pre-existing tests green unmodified) + sway i3-IPC sink (live-verified semantics:
  GET_VERSION=7, workspace/shutdown events, unbindcode, no get_binds → re-apply health).
- Batch C-lite `83ad813..356d49b`: GlobalShortcuts portal backend (ashpd 0.13.13 to
  avoid zbus-6 fork; consent state machine, pending-vs-denied honesty) + paste
  messaging (uinput_writable probe, GNOME/KDE guidance) + macOS permissions
  (Accessibility vs Input Monitoring FFI, F5 dual-code, Sequoia guard).
- C-integration: IN FLIGHT at this log entry (gate Portal branch wiring, codes, UI).

**Research produced (committed with this entry):**
- `_RESEARCH_hotkey_compat_matrix.md` — full platform compatibility matrix (~175 sources):
  every Wayland compositor/X11/VM/macOS row; non-US-layout trigger-vs-sink bug
  (keysym binds break on AZERTY/QWERTZ — fixed by Batch A's keycode sinks);
  competitor practices (SuperWhisper/Handy/VoiceInk/Wispr/Willow).
- `_TESTENV_harness.md` + `tests/env/` — headless simulation harness (docker substrate:
  sway 1.10.1 / KWin 6.3.6 / Xvfb / GNOME mutter 48). 31/31 assertions. Proved:
  sway unbindcode exists; no get_binds; i3 has no runtime bind; KWin/GNOME lack
  virtual-keyboard (wtype fails exactly as predicted); wtype 0.4 keycode-9 quirk.
- `_RESEARCH_hex_paste_comparison.md` — hex (anomalyco/hex) paste deep-dive: hex uses
  clipboard+chord always (vs our Direct default), RemoteDesktop portal for KDE/GNOME
  (our roadmap), wtype keymap padding #444 (our chord args are the pre-fix pattern),
  modifier-release wait, transcript-preserving failure, external-change restore guard.

**User decisions on record:**
- Fail-closed banners everywhere (leaky hotkeys become visibly Blocked).
- GNOME portal included; shipping bar = gates green + simulation harness evidence.
- Adopt hex paste practices for Linux/macOS/Windows, UI changes if required,
  git history must reflect hex lineage (attribution "hex" only — never "anomalyco").
- Not asked questions while AFK: orchestrator has full autonomy overnight
  (2026-12-02 ~02:00), decisions documented here.

**Environment facts (durable):**
- Dev launch: `LD_LIBRARY_PATH=$PWD/core/transcribe-libs ./core/target/debug/voxix --debug`
  from repo root (debug binary RUNPATH targets the installed .deb layout, not the tree).
- Webview loads Vite dev server `localhost:1420` in --debug (tauri devUrl); if Vite
  dies, the window shows a WebKit connection error while the daemon stays healthy —
  restart Vite first, then the GUI.
- Shortcuts are FRONTEND-initialized (`VoxixApp.tsx:303` → initialize_shortcuts after
  focus/onboarding); a fresh GUI shows no shortcut-init logs until interacted with.
- App log `~/.local/share/dev.xix3r.voxix/logs/voxix.log` is a ~1200-line ring; rdev
  key-spam rotates it in ~5 min. serve log: voxix-serve.log (different format/timestamps).
- keyd was deployed earlier (leftalt=leftcontrol) but not running as of this entry.
- Live pids at this entry: GUI 254879, daemon 196993, Vite 254034.

## Hex paste adoption agent log (2026-12-02, resumed session)

Completed the work the aborted implementer session began (it died from an
internal error after ~73 messages with nothing committed; its step-0
discovery — Shift+Insert typing uppercase V because `Key::Other(0x76)` was
keysym 'v', not XK_Insert — landed separately as `805e397`, which this
session acknowledges as step 0 and builds on).

Executed `_PLAN_hex_paste_adoption.md` §4 steps 1–9 verbatim (9 commits,
exact titles):

1. `051304e` wtype keymap padding — `wtype_chord_args` (U2460.. placeholders
   per evdev code below the key, VoidSymbol tail; CtrlV/CtrlShiftV pad to 47,
   ShiftInsert to 110 as a voxix extension of hex's fix).
2. `56cba00` modifier-release wait — X11 query_pointer poll (Shift|Ctrl|Mod1|
   Mod4, 20ms interval, 2s cap warn-and-proceed), Wayland skip-with-debug
   (voxix-keys has no held-state API; documented coordinated follow-up).
   x11rb 0.13 added as a direct Linux dep (version enigo already pulls).
3. `c2ddc04` copied_only semantics — every chord Err returns before restore;
   `chord_failure_message` ("Copied to clipboard — press {shortcut}…");
   ENIGO_UNAVAILABLE sentinel kept verbatim for actions.rs's accessibility
   mapping. `should_restore_clipboard` re-purposed (signature change to the
   read-back guard form, per plan §2.1).
4. `5363a3e` external-change restore guard — read-back (xclip/xsel on X11,
   arboard data-control on Wayland) after the unchanged after-delay floors;
   stand-down + debug log on external copy; untrusted read falls back to
   unconditional restore (silent-safe).
5. `9c485b6` macOS pre-flight — `keystroke_preflight_refusal` refuses only on
   explicit Denied BEFORE any clipboard touch; NotDetermined passes (hex
   :517-523 rule). Backend emit tagging ("refused:"/"kept:") in actions.rs.
6. `9b215d4` Windows foreground targeting — pure `windows_classify.rs`
   (Shell/RemoteDesktop/JavaApp/Normal, tables from hex) wired into BOTH
   paste paths: reliable path (shell no-chord + kept toast, RDP 400ms,
   java CtrlShiftV→CtrlV, sequence re-check before injection, rejection flips
   the transaction to keep-transcript via Mutex<bool> preserve flag), legacy
   path (adjust_legacy_paste). Harness caught a real API drift
   (QueryFullProcessImageNameW needs PROCESS_NAME_WIN32 + PWSTR in windows
   0.61.3) — fixed before commit.
7. `8c9b505` Windows history exclusion — `write_text_excluding_history`
   (ExcludeClipboardContentFromMonitorProcessing=1 + CanIncludeInClipboard-
   History=0 + CanUploadToCloudClipboard=0, hex #851 chain); legacy transcript
   write replaced (arboard fallback), publish step sources the shared table.
   Restore/snapshot writes stay unmarked.
8. `e78e3e5` macOS paced typing — pure `macos_classify.rs` (RDP bundles →
   Paced; Burst stubbed off pending a Chromium-race probe); NSWorkspace
   frontmost read + per-char enigo typing with focus watch, multi-line and
   Secure-Input refusals before any typing; clipboard untouched for RDP.
9. `81fe9f4` UI semantics — paste-error listener classifies the backend tag:
   refused → sticky toast, kept → warning-grade, plain → historical shape;
   voxix.paste.* i18n keys in all 24 locales. VoxixApp.tsx + en locale are
   shared-edit surfaces with the parallel UI agent: staged surgically via
   git update-index against HEAD-derived blobs so the commit carries only
   the paste hunks.

Compile gates: full-core `--target aarch64-apple-darwin` still dies in
objc2-exception-helper's ObjC build on this Linux host (pre-existing, needs
a mac toolchain); the mac slices (steps 5, 8) were compile-checked 0-errors
via standalone crate harnesses on that target (/tmp/opencode/macos-gate-step5,
macos-gate-step8) — CI's macos-26 build remains the authoritative mac gate.
Full-core `--target x86_64-pc-windows-msvc` dies in ring/ort-sys/
transcribe-cpp-sys native builds (no MSVC/CMake on Linux; pre-existing);
step 6/7 slices compile-checked 0-errors via a standalone harness on that
target (/tmp/opencode/windows-gate-step6, exact windows-crate feature set
from core/Cargo.toml). Zero Windows-side and zero macOS-side runtime
verification — the live checks in plan §7 are owed to the user.

Final gates (verbatim, tree at 81fe9f4): cargo test -p voxix = 352 lib +
1/13/11/16/5 integration, 0 failed; voxix-keys 83+6, 0 failed; cargo check
18 lib warnings (0 new), 0 errors; cargo build success; rustfmt --check
clean on touched files; macOS harnesses 0 errors; Windows harness 0 errors;
eslint/tsc/bun test (57 pass) + check:translations (23 languages) clean.
Running voxix processes untouched (GUI 577509, daemon 577610 at session
start; never signalled, never pasted into).

## BUG2 fix agent log (2026-12-02)

Fix spec: `_BUG2_model_not_downloaded_trace.md` §6, executed as fixes
#1–#4 + the row-H invariant. Root cause: `ModelInfo.is_downloaded` is a
per-process cache of a filesystem fact; the GUI's download task writes the
GUI registry only, the daemon's registry is built once at startup and was
never refreshed, so `ensure_model_loaded` → `load_model` refused a model
that was on disk ("model load failed: Model not downloaded").

Commits (branch `dev`, on top of 5d67804):
- c5d37f8 `fix(models): re-derive download status at the daemon load funnel (BUG2)`
- 2afe041 `fix(actions): skip GUI model load for non-streaming dictations (BUG2 hardening)`

Changes (file:line, committed tree):
- `core/src/service/engine.rs:419` fix #1 — `self.refresh_model_status();`
  in `ManagersEngine::ensure_model_loaded`, before the `needs_load`
  computation, with the trace's comment (:415-418). Single funnel for
  batch / WS start / prepare / select.
- `core/src/service/models.rs:259` fix #2 — refresh at the top of
  `download_model`, before the `is_downloaded`/`is_downloading` branches
  (row D). `:376` — refresh at the top of `put_selected` (row C).
- `core/src/managers/model.rs:1113-1125` — row-H invariant documented on
  `refresh_download_status_and_reconcile_selection`. Call sites verified:
  `with_context` (:688→:692) and `rescan_models` (:792→:793) each run
  `update_download_status()` on the line before the reconcile;
  `model_readiness.rs:48` goes through the ordered wrapper. All compliant,
  no code change needed.
- `core/src/actions.rs:634-636` fix #4 — `initiate_model_load()` gated on
  `model_supports_streaming`; `selected_model_info` lookup moved above it
  (:620-626); VAD preload kept unconditional (:637-642).
- Tests: `model.rs:2384`
  `update_download_status_recovers_model_installed_after_startup`,
  `model.rs:2421` `reconcile_keeps_selection_once_artifact_appears`
  (also proves the hazard: reconciling on the stale registry clears the
  selection, then the ordered pair preserves it), shared layout helper
  `seed_hf_cache_artifact` (:2362). Funnel test `engine.rs:1170`
  `ensure_model_loaded_sees_artifact_installed_after_startup` — new
  `#[cfg(test)] mod tests` in engine.rs (none existed); builds a real
  `ModelManager::with_context` + `TranscriptionManager::with_context` +
  `ManagersEngine` over a temp `RuntimeContext`, exactly as
  `service/mod.rs:114-132` does, using the real Cohere catalog id. The M-suite
  runs entirely on `TestEngine`, so engine.rs was the only harness that
  exercises `ManagersEngine`.

Red/green (funnel test, run before fix #1 was applied):
  RED   : `assertion left != right failed` left/right both
          "model load failed: Model not downloaded" → `test result: FAILED.
          2 passed; 1 failed`
  GREEN : with fix #1 → `test result: ok. 3 passed; 0 failed`. The gate is
          provably passed: stderr shows `gguf_init_from_reader: invalid magic
          characters: 'gguf'` — the stub blob reaches the native decoder, i.e.
          the `is_downloaded` gate at transcription.rs:511 was cleared.

Final gates (verbatim, on the exact committed tree = HEAD + staged patch,
built against the warm target/): `cargo test -p voxix --no-fail-fast` =
355 passed lib (352 baseline + 3 additions), 0 failed; integration
1/13/11/16/5, 0 failed. `cargo check -p voxix --lib` → "generated 18
warnings" (0 new; the only warning located in a touched file is the
pre-existing `unused import: Ordering` at actions.rs:22, byte-identical at
5d67804). `cargo build` → Finished. `rustfmt --check` on the 4 touched
files → clean. `voxix-keys` → 83 + 6, 0 failed, unchanged. No UI touched:
tsc/lint unchanged by construction.

Shared-tree notes for the orchestrator: BUG1 (`shortcut/*`) and BUG3
(`actions.rs`/`batch.rs`/`history.rs`/`inproc.rs`/`state.rs`/`api.rs`/
`tests/service_m3.rs`) were editing concurrently. `actions.rs` ended up a
shared dirty file (my fix #4 hunks @@-612/@@-628 + BUG3's four hunks
@@-849/-862/-934/-1029); I staged only my two hunks via
`git apply --cached` of a filtered patch, so BUG3's work is untouched and
still unstaged in the working tree. Transient test failures seen in
`shortcut::linux_hotkey_sink` and `shortcut::voxix_keys` mid-run were
BUG1's in-flight edits, not BUG2's — they passed on re-run. The full shared
tree at one point read 384 lib / 1/13/11/18/5 (the +29 lib and +2 m3 are
BUG1/BUG3's additions).

Process rules kept: voxix never killed/restarted (GUI 2437579, daemon
2437668 alive at start and end); no synthetic input, no compositor
commands, no settings writes; no reset/checkout/stash/restore/clean on the
repo (one `git checkout -- .` I reached for inside my own scratch worktree
was correctly denied by the permission layer and not retried).

Unit-tested vs live-check split — proven by unit tests: the flag re-derives
from disk at the funnel; the stale-registry reconcile hazard; the HF-cache
layout is what the resolver needs. NOT live-verified (the installed `.deb`
is the pre-fix binary and must not be restarted by this agent) — the
trace §6 live checklist, owed to the user after a rebuilt `.deb`:
1. Fresh install, start app (daemon autostarts with an empty `hf_cache`),
   download the Cohere Q5_K_M model, select it.
2. `journal`/`voxix.log`: confirm `auto-start: daemon ready` precedes
   `HF model … downloaded` (reproduces the ordering).
3. Dictate (non-streaming model). Expect `Transcription completed` and a
   row in `state/service_history.db` (`sqlite3 … 'select count(*) from
   service_history'` ≥ 1). Before the fix this count is 0 and the toast
   reads `model load failed: Model not downloaded`.
4. Hit Retry from History on a deliberately-failed entry → same path →
   succeeds.
5. Raise the log level and confirm the daemon line `service::batch …
   engine failure` is absent.

Caveats carried forward (not fixed, flagged by the trace as optional /
separable): `model_select` (engine.rs ~:692) still reads `is_downloaded`
*before* it reaches `ensure_model_loaded`, so `PUT /v1/models/selected`
covers it only because fix #2 now refreshes at the handler top; a direct
`model_select` caller on a stale registry would still hit `model_not_ready`.
`model_ready` (row F) and `get_model_path` ordering (row L) left as-is per
the spec's "optional". Fix #4 is a behaviour change worth a live glance:
non-streaming dictations no longer log `Loaded whisper model` from the GUI
process — that line now appears only from the daemon.

## BUG3 fix agent log (2026-12-02)

Fix spec: `_BUG3_history_duplicates_trace.md` §5 (F1–F5), executed as
written except where noted under "Deltas from the trace" below. Root cause:
two independent writers into the same `history.db` `transcription_history`
table for every GUI dictation — the GUI (`actions.rs`) and the daemon
(`batch.rs` settle hook → `audio_record.rs`) — with no shared identity, so
a failed dictation produced 2 rows and *every* Retry click appended another
row + WAV copy. Target model enforced: one row per recording; the GUI is
the only writer for GUI requests; the daemon never writes a row for them;
retry mutates the existing row and never inserts.

Commits (branch `dev`, on top of 2afe041):
- `fix(history): one row per recording — GUI-only writer, daemon idempotency (BUG3)`
- (RC4 daemon logger — see "RC4 collision": landed in the BUG2 agent's
  working tree, not in a BUG3 commit.)

Changes (file:line, committed tree):
- `core/src/service/api.rs:400` — `BatchJobStatus.history_entry_id:
  Option<i64>` (`skip_serializing_if`, additive — SDK clients see no change).
- `core/src/service/state.rs:88` — same field on `BatchJob`.
- `core/src/service/batch.rs:31-60` — `HistoryMode {Gui, Service}`,
  `history_mode_from()` (`X-History-Mode`, default `Service`), and
  `safe_wav_name()` (bare `voxix-*.wav` basename only: no separators, no
  `..`, ≤128 bytes). Pure, unit-tested.
- `core/src/service/batch.rs:373-384` — read `X-History-Mode` +
  `X-Recording-Name` (name accepted only if `safe_wav_name`).
- `core/src/service/batch.rs:408` (F1 / RC5) — WAV persist skipped when the
  caller names its recording; the GUI already wrote the identical bytes.
- `core/src/service/batch.rs:515-558` (F1) — history row written only when
  `history_mode == Service` and the job is still processing (cancel keeps
  its skip). Terminal state + `history_entry_id` are published in ONE lock
  acquisition so a poller that sees a terminal state always sees the id.
- `core/src/service/batch.rs:616` — `get_transcription` reports the id.
- `core/src/service/audio_record.rs:95,165` — `save_gui_history_entry`
  returns the new row id (`Result<i64, String>`).
- `core/src/service/inproc.rs:76-101,176,185` (F2) — `HistoryOwner`;
  `transcribe_batch(app, samples, recording_name)` (dictation) and
  `retranscribe_entry(app, samples)` (retry) both send `X-History-Mode:
  gui`; only dictation sends `X-Recording-Name`.
- `core/src/actions.rs:864,939,1034` (RC3) — batch fallback passes the
  GUI's `file_name`; `from_daemon` removed entirely (decl :847, set :857,
  read :931 at HEAD) so the success and failure branches are symmetric: the
  GUI writes the single row for both outcomes.
- `core/src/commands/history.rs:100` (F2) — retry calls
  `retranscribe_entry`; the daemon writes no row and no WAV for it.
- `core/src/managers/history.rs:52-62` (F3) — migration 9:
  `CREATE UNIQUE INDEX transcription_history_file_name_uq ON
  transcription_history(file_name)`.
- `core/src/managers/history.rs:66-160` (§5.4) — pure dedupe:
  `FailedRow`, `WavFingerprint {len, sha256(first 4 KiB)}`,
  `has_nano_suffix`, `fingerprint_wav`, `duplicate_failed_rows`.
- `core/src/managers/history.rs:261,303` (§5.4) — one-time
  `dedupe_failed_duplicates` runs in `init_database` BEFORE `to_latest`
  whenever `user_version < 9`; deletes duplicate failed rows + their orphan
  WAVs, emits `HistoryUpdatePayload::Deleted` per row. No-op (one indexed
  read) once no nano-suffixed rows remain; no-op when the table is absent.
- `core/src/managers/history.rs:469,517-542` (F3) — `save_entry` goes
  through `insert_or_get_id`: `INSERT … ON CONFLICT(file_name) DO NOTHING`
  then resolve the existing id when `changes()==0`.

Tests (in-memory sqlite / tempdir; the invariant is named in each):
- lib `service::batch` (3): `safe_wav_name_accepts_bare_voxix_wav`,
  `safe_wav_name_rejects_traversal_and_garbage`,
  `history_mode_defaults_to_service_and_parses_gui`.
- lib `service::audio_record` (2): `…_returns_row_id` (ids 1,2),
  `…_refuses_legacy_schema` (`missing column`, DB untouched).
- lib `managers::history` (+11): `has_nano_suffix_…`,
  `duplicate_failed_rows_keeps_plain_name_over_nano_suffix` (the user's
  exact 8-row shape → delete [1,3,4,5,6,8], keep {2,7}),
  `…_leaves_unique_rows_untouched`, `…_keeps_unreadable_rows`,
  `…_keeps_lowest_id_when_every_name_is_suffixed`,
  `unique_file_name_index_rejects_second_insert`,
  `insert_or_get_id_is_idempotent`,
  `two_failure_paths_for_one_recording_yield_one_row` (red on HEAD, green
  after F3 — the schema-level regression guard),
  `dedupe_failed_duplicates_collapses_the_user_db_and_removes_orphan_wavs`
  (8 rows/8 WAVs → 2 rows/2 WAVs, survivors = GUI rows; second pass no-op),
  `dedupe_failed_duplicates_is_noop_without_the_table_or_without_service_rows`,
  `migrations_reach_unique_index_version`.
- integration `tests/service_m3.rs` (2, real Axum router + TestEngine):
  `batch_gui_mode_writes_no_history_row_and_no_wav` (X-History-Mode: gui →
  no history.db is even created, no recordings/*.wav, no history_entry_id),
  `batch_service_mode_writes_exactly_one_row_and_returns_its_id` (default →
  exactly 1 row, id reported in the status, 1 WAV).

Deltas from the trace (and why):
1. `REQUIRED_COLUMNS` in `audio_record.rs` was 9 entries at HEAD — it did
   NOT contain `client_label`/`client_icon` (trace §5.1 says it did), so the
   `ALTER TABLE ADD COLUMN` loop at :129-137 was the only thing that added
   them for a legacy DB and was not dead code. I added both to
   `REQUIRED_COLUMNS` (→ 11) and then deleted the loop: a legacy DB is now
   refused cleanly (`missing column`, trace test #10 requires exactly that)
   instead of being migrated by the daemon (trace S3's deterministic fix).
2. The trace's SQL migration (§5.3 "too clever — do not ship it") was not
   shipped; all legacy dedupe is the Rust §5.4 rule, as instructed.
3. Daemon-level "failed job writes no row under gui mode" is not driven
   end-to-end: `TestEngine::batch_transcribe` cannot be made to fail. The
   failure branch is covered at the schema level
   (`two_failure_paths_for_one_recording_yield_one_row`).
4. F5 (frontend secondary sort) not done — trace marks it optional and moot
   after F3. No UI file touched, so tsc/lint do not apply.
5. The brief said "X-Entry-Id header or DTO field"; the trace specifies
   X-History-Mode + X-Recording-Name and deliberately sends no id on retry
   (§5.2). Followed the trace.

Migration / cleanup behaviour (verified against a COPY of the live DB):
The user's DB had grown to 10 rows / 10 WAVs / 3 recordings (rows 9+10
appeared at 16:08 from the still-running old binary, same signature).
Running the real `dedupe_failed_duplicates` + `MIGRATIONS` against that copy:
user_version 8 → 9 (unique index created cleanly), removed rows
[1,3,4,5,6,8,9] + their WAVs, kept [2,7,10] (the GUI-named rows), 10 WAVs →
3, second pass no-op. The real DB was never written to.

RC4 collision: the BUG2 agent independently implemented the daemon logger in
`core/src/service/mod.rs` (their `StderrLogger` + `build_daemon_filter` +
`init_daemon_logger`, reading the GUI's Log Level setting) while I had a
`ServeLogger` + `voxix-serve.log` in the same file. To leave one owner, I
withdrew my implementation in full; RC4 is theirs. BUG2's `main.rs` edit
carries a duplicated comment line (2 identical `// The daemon's log backend
writes to stderr…` lines) — not touched, flagged for them.

Gates (verbatim): `cargo test -p voxix` — lib 388 passed (355 baseline + 33:
26 BUG3 + 7 from the other agents' overlaid files), integration
service_inproc 1 / service_m1 13 / service_m2 11 / service_m3 18 (16 + 2) /
service_m5 5, doctests 0, 0 failed. `cargo test -p voxix-keys` 83 + 6, 0
failed. `cargo check -p voxix`: 18 lib warnings at pristine HEAD, 18 with my
tree (verified by full rebuild of both in the same isolated target; the one
extra in the shared working tree is BUG1's new `voxix_keys.rs` code).
`cargo build -p voxix` success. `rustfmt --check` clean on every touched
file. Pre-existing: `service::engine::tests::ensure_model_loaded_sees_
artifact_installed_after_startup` (BUG2's file) flaked once in the baseline
run (order-dependent), passed on every rerun.

Unit-tested vs live-check: everything above is unit/integration-tested on
in-memory SQLite, tempdirs, and a copy of the live DB. NOT live-checked: the
running voxix (pids 2437579 / 2437668, `/usr/bin/voxix` from the deb) is the
OLD binary and was never restarted or signalled, per the rules — the user's
next launch of the rebuilt binary is what runs migration 9 and the cleanup
on the real DB. Owed live check: start the rebuilt GUI → History shows 3
rows (was 10), `recordings/` holds 3 WAVs, one failed dictation → 1 row,
Retry → still 1 row, no new WAV.

Environment notes: `/tmp` is a 16 GB tmpfs at 100 % (14 GB is BUG2's
worktree); tests were run with `TMPDIR` on the home filesystem. Scratch
under `~/.cache/opencode-bug3/` (gate tree, rehearsal DB copy) — safe to
delete.

## BUG1 fix agent log (2026-12-02)

Spec: `_BUG1_hotkey_reset_trace.md` §6, executed as written except where
noted under Deltas. Trace baseline `d6fa968`; `shortcut/` and `ui/` are
byte-identical from there through `2afe041`, so every trace line number
held.

### Root cause fixed
`change_binding_transaction` (`linux_hotkey_sink.rs`) registered the new
listener and then unregistered by binding id. Both Linux backends are
id-keyed (`voxix_keys.rs:299 do_unregister`, `rdev_backend.rs:163`), so
step 4 deleted the listener step 3 had just added — the user's "first set
does nothing". Fix: unregister old (step 3) BEFORE register new (step 4),
rollback arms rewritten per the spec. Regression: `329350d` introduced the
transaction; the pre-`329350d` `change_binding` used the correct order.

### Second, pre-existing defect found by T2 (not in the trace)
The trace's §2f table says the net `bindings_by_id` after change #1 is
`{transcribe → SUPER+slash}`. It is not: step 5 inserts the new mapping,
then its "old binding needed no sink" `else` arm removes `bindings_by_id
[old.id]` — the same id — leaving it EMPTY. Independent of listener order;
present in HEAD. Consequence: `release_locked` (keyed on `bindings_by_id`)
could never release the `super+/` sink reference after the user's exact
flow, and reconcile/health/shutdown could not see the binding (a Hyprland
`configreloaded` would not re-create the sink). Fix: that `else` arm now
only runs when `new_spec.is_none()` (`else if new_spec.is_none()`). T2
asserts it via the production path (`unregister_checked` must find and
clear the mapping and drop the id's reference).

### Changes (file:line, final tree — post-rustfmt, verified)
`core/src/shortcut/linux_hotkey_sink.rs`
- :3168-3194 doc-comment: order 3↔4 swapped, failure text updated, BUG1 note.
- :3235-3244 `old_key` capture moved ABOVE the listener steps (spec note).
- :3246-3308 step 3 = unregister OLD, rollback: release new sink ref,
  re-verify + re-register old, restore maps, `ApplyFailed` (recoverable).
- :3310-3353 step 4 = register NEW, rollback: release new, re-register
  old unconditionally, restore maps, return `RegistrationFailed`.
- :3373-3382 step 5 `else if new_spec.is_none()` (second defect above).
- :4754-4759 FakeRegistrar doc: id-keyed, like the Linux backends.
- :4835-4851 `FakeRegistrar::unregister` drops by id (T0).
- :4784 `has_raw` helper; :4807 `fail_register_once` (T5b).
- :5128-5147 test helpers `sink_key`, `assert_manager_maps_to`.
- :5164 `let mut new` → `let new` (pre-existing test-only warning; T1 file).
- :5209 T1 exact-listener assertion.
- :5221-5295 T2 `first_set_keeps_listener` (+ release-by-id check);
  :5297 / :5302 the two ids (S1 coverage).
- :5307-5341 T3 reverse direction. :5344-5382 T4 printable→printable.
- :5385-5433 T5a old-unregister failure. :5436-5482 T5b new-register failure.

`core/src/shortcut/voxix_keys.rs`
- :61-147 `HotkeyMaps` (T6): owns both maps; `take_stale` (:90), `insert`
  (:101, self-consistent: evicts the superseded reverse entry), `remove`
  (:117, id-keyed, returns `(HotkeyId, raw)`), `lookup` (:124);
  `len/is_empty/raw_of` are `#[cfg(test)]` accessors.
- :264-305 manager thread uses `maps`; call sites switched.
- :325-368 `do_register` via `maps.take_stale`/`insert`; :365 `info!`
  "voxix-keys: registered '{raw}' for '{id}'".
- :370-386 `do_unregister` via `maps.remove`; :385 `info!` "voxix-keys:
  unregistered '{raw}' for '{id}'" (raw = what the backend HELD under the
  id, captured before removal — this is the line that makes a future
  id-keyed slip a one-line log read).
- :776-786 `stop_voxix_keys_recording` comment corrected (frontend stops
  BEFORE `change_binding`; resume re-registers the old raw).
- :788-994 T6 unit tests (8): the documented invariant
  "unregister(id) after register(id,new) removes new", double-register,
  take_stale, per-id lookup, and both orders over 4 (old,new) pairs.

### Deltas from the trace spec (+why)
1. Spec §6 step-4 rollback block does not compile as written: it mixes
   `Result<_, SinkError>` (`ensure_key_locked`) with `Result<(), String>`
   (`registrar.register`) in the `and_then`/match arms. Applied the same
   `.map_err(|msg| self.backend_error(...))` the spec's own step-3 block
   uses. No semantic change.
2. Step-5 `else if new_spec.is_none()` — not in the spec; required for
   T2's own `bindings_by_id` assertion and for I3 (see above).
3. Spec says the stale comment is at `mod.rs:699-701`; it is at
   `voxix_keys.rs:699-701` (`stop_voxix_keys_recording` lives there;
   `mod.rs:699-701` is unrelated code in the Complete arm). Fixed the
   right one.
4. `do_unregister` log: the spec's `'unregistered {raw}'` needs the raw,
   which `do_unregister` was not handed; sourced from `hotkey_to_binding`
   before removal. Also made the map removal precede the backend call so
   a failed backend unregister still leaves the maps consistent with the
   backend (the hotkey may be gone) — previously a failed unregister left
   `binding_to_hotkey` pointing at a possibly-dead id.
5. `HotkeyMaps::insert` evicts a superseded reverse entry even when the
   caller skips `take_stale` (defensive; the manager thread always calls
   `take_stale` first).
6. T6 lives in the app crate (`voxix_keys.rs`), not `voxix-keys`: the
   helper wraps the manager thread's maps, and `HotkeyId` is not
   constructible outside the crate — tests mint ids via its
   `#[serde(transparent)]` Deserialize, so they stay pure (no evdev).
   `cargo test -p voxix-keys` is therefore unchanged (83+6).
7. Baseline: true clean-HEAD lib count is 355, not 352 (the trace measured
   before later commits landed). 355 + 13 mine = 368.

### Gates (verbatim)
Red→green (T0 first, transaction unfixed, then fixed):
- RED, T0+T1 only: `test result: FAILED. 30 passed; 1 failed` —
  `same_id_transaction_keeps_new_sink_bound ... FAILED`, `panicked at
  linux_hotkey_sink.rs:5126:9: assertion failed: h.registrar.has(...)`.
- RED, final tests against the buggy order (isolated tree, only the two
  step blocks swapped back): `test result: FAILED. 31 passed; 5 failed` —
  T2 ×2, T3, T4, T1 all `left: []` ("exactly one listener, for the NEW
  raw, must survive the first set").
- GREEN, final code: `test result: ok. 36 passed; 0 failed`.
`cargo test -p voxix` (isolated worktree = `2afe041` + my 2 files): lib
**368 passed; 0 failed** (355 + 13), integration service_inproc 1 /
service_m1 13 / service_m2 11 / service_m3 16 / service_m5 5, doctests 0.
Shared working tree with the other agents' uncommitted work overlaid:
lib 391 passed, integration 1/13/11/18/5, 0 failed (the extras are
BUG2/BUG3's `service/*` tests, not mine). `cargo test -p voxix-keys` 83
+ 6, 0 failed (unchanged). `cargo check -p voxix --lib`: **18 warnings**
at HEAD, **18** with my tree, 0 in my files (an interim 19th —
`len/is_empty/raw_of never used` — was fixed with `#[cfg(test)]`; the
BUG3 log's "one extra is BUG1's" note refers to it). `cargo build`:
Finished. `rustfmt --check --edition 2021` clean on both touched files
(both were clean at HEAD, so no untouched-line churn). `bunx tsc
--noEmit` and `bun run lint`: clean, unchanged (no UI touch).

### Unit-tested vs owed live check
Unit-tested: transaction order in all 4 directions × both user-facing ids,
exact-listener state, manager maps (`raw_by_id`/`bindings_by_id`/`active`),
sink release via the production path, both rollback arms, and the
id-keyed maps contract (pure). Owed to the user (trace §6 live checklist,
verbatim):
```
# fresh settings (transcribe = alt), start Voxix, then in Settings:
1. Record Transcribe → press Super+/  → release.
2. Immediately (no re-set) press Super+/ in any app.
   EXPECT: recording starts on the FIRST press.
3. tail -n 40 ~/.local/share/dev.xix3r.voxix/logs/voxix.log | grep -E "shortcut|hotkey"
   EXPECT (with the info! promotion): "unregistered 'transcribe' for 'alt'" then
         "registered 'transcribe' for 'super+/'", in THAT order, and no second
         unregister after the register.
4. Repeat with Transcribe → Alt (reverse direction) and with Ctrl+Shift+Space → Super+,
   (post-process binding) — first press must work each time.
```
Negative check (old build): step 2 does nothing; step 3 shows only the
sink "adopted as external" line and `changed to 'super+/'`. Note the
installed app (pids 2437579 / 2437668) is the OLD binary — never
restarted or signalled, per the rules.

### Coordination notes
Two other agents were editing `core/src/service/*`, `actions.rs`,
`commands/history.rs`, `managers/history.rs`, `tests/service_m3.rs` in the
same tree throughout; their tree was transiently uncompilable several
times (never in `shortcut/`). To gate deterministically I used a detached
worktree at `2afe041` + only my two files (now removed). `/tmp` is a 16 GB
tmpfs — my isolated target briefly filled it; cleaned (13.8 GB via `cargo
clean`), then re-used the shared `core/target`. Not done, by scope: the
optional resume-skip optimisation; the hex-shaped `rebind` backend command
(trace §7 follow-up); a listener-level health probe (S7).

## A2 fix agent log (2026-12-02)

Spec: `_REVIEW_crawler_lifecycle.md` A2 ("X11: modifier-only hotkeys leak into
voxix-keys and can never be unregistered"), the crawler's 5-line minimal fix
plus its suggested regression test. Tree `36ebcf0`; both touched files were
byte-clean there (`git diff -- <file>` empty) and rustfmt-clean.

### Root cause fixed
Register and unregister routed a modifier-only Linux binding on different
predicates. `register_shortcut_unchecked` routes on **state presence**
(`try_state::<VoxixKeysState>` ⇒ voxix-keys, else rdev) on every
implementation; `unregister_shortcut_unchecked` routed on **`effective`**,
which `effective_keyboard_implementation` pins to `Tauri` on every non-Wayland
session, and the `Tauri` arm skipped voxix-keys. The comment there stated the
assumption ("the Tauri plugin never holds modifier-only shortcuts; registration
diverts them to rdev") — broken by `start_voxix_keys_recording`, which
lazily `app.manage`s a `VoxixKeysState` on ANY backend. So on X11, after the
first hotkey-capture session, `resume_all_shortcuts` registers `alt` into
voxix-keys and no later `suspend_all_shortcuts` can ever remove it: the hotkey
fires mid-capture forever. Fix: unregister now routes through the SAME
predicate as register (state presence), with the Tauri arm kept as the
fallback for anything registered there.

### Changes (file:line, final tree — post-rustfmt, verified)
`core/src/shortcut/mod.rs`
- :80-116 `BackendOwner` + `modifier_backend(modifier_only, has_state,
  effective)` — the routing decision extracted into a pure fn (the task's
  "extract into a pure helper" option). Its modifier-only rule is a
  transcription of register's own branch, in the same order.
- :544-547 register: doc-comment only ("this is the reference route; change
  them together"). Logic untouched — it was never the buggy side.
- :599-632 unregister, Linux arm: `match modifier_backend(...)` replaces the
  `match effective` + `Tauri => Ok(())` skip. `VoxixKeys` ⇒
  `voxix_keys::unregister_shortcut`; `Rdev` ⇒ `Ok(())` (rdev already cleared
  by-id above, unchanged). Promoted `info!` "shortcut routing: unregister
  '<id>' (<raw>) from <owner>" so the now-reachable X11 path is a one-line
  log read (BUG1's convention).
- :634-653 unregister, non-Linux arm: the ORIGINAL block **byte-identical**
  (verified by `diff` against HEAD), only gated
  `#[cfg(not(target_os = "linux"))]`.

`core/src/shortcut/voxix_keys.rs`
- :81 `HotkeyMaps` → `pub(super)` (was private); :118 `remove` → `pub(super)`
  (production op, so the parent test exercises the real id-keyed unregister).
- :134/:140 `len`/`is_empty` test accessors → `pub(super)`.
- :153-172 `record_for_test` (`#[cfg(test)]`, fn at :160): mints the next
  sequential `HotkeyId` via the type's serde `Deserialize` (its `u32` is
  crate-private to `voxix-keys`), like the module's own `id(n)` helper.
- :175-178 `dispatches` (`#[cfg(test)]`).
- :1895-2042 tests (4, all `#[cfg(target_os = "linux")]`):
  `a2_modifier_only_routes_to_voxix_keys_symmetrically_on_x11` (the A2
  scenario on the decision; derives `modifier_only` from the real `"alt"`),
  `a2_modifier_only_without_state_routes_to_rdev_symmetrically` (rdev
  fallback preserved for both `effective` values),
  `a2_printable_binding_keeps_effective_implementation_routing` (printable +
  Tauri impl ⇒ Tauri even with a capture state; all 4 combos),
  `a2_unregister_leaves_no_live_modifier_listener_in_any_backend` (the
  consequence on the real `HotkeyMaps`: the old decision leaves `alt` live
  and dispatchable in voxix-keys; the fix empties every backend).

### Deltas from the task spec (+why)
1. Register is NOT routed through `modifier_backend`. Tried it: it forced a
   dummy `effective` argument, an `expect()` panic path and a nested match to
   fit a 3-way helper onto register's 2-way body — a clarity/safety
   regression on correct code for zero gain. Register stays the reference
   route; symmetry is enforced by the helper being its transcription PLUS the
   test asserting the decision is identical for both sides.
2. `HotkeyMaps` needed a `pub(super)` seam (struct + `remove`) for the
   "assert the backend map is empty" test the task suggested. Crate-internal,
   parent-only visibility; the two new fns are `#[cfg(test)]`.
3. Cross-target check of the non-Linux arm could NOT be compiled: both
   installed non-Linux targets abort in dependency build scripts
   (`objc2-exception-helper` needs Apple headers; `ring` needs MSVC) before
   `voxix` is reached. Fell back to a mechanical proof instead: the cfg-gated
   block `diff`s byte-identical to HEAD's original (output in the report).

### Gates (verbatim)
Red→green: with the pre-A2 decision temporarily restored in
`modifier_backend`, `a2_` filter → `test result: FAILED. 1 passed; 3 failed`
(all `left: Tauri`, incl. the `HotkeyMaps` consequence test — "must not stay
live"); with the fix → `test result: ok. 4 passed; 0 failed`.
Isolated worktree (`36ebcf0` + only my 2 files, `CARGO_TARGET_DIR` = shared
`core/target`, no second 22 GB build): lib **395 passed; 0 failed**
(391 baseline, re-measured, + 4), main 0, integration service_inproc 1 /
service_m1 13 / service_m2 11 / service_m3 18 / service_m5 5, doctests 0.
`cargo check -p voxix --lib`: **18 warnings** = baseline, 0 in my files.
`cargo build`: Finished. `rustfmt --check --edition 2021` clean on both files
(all reflow confined to my new lines). `bunx tsc --noEmit` exit 0, `bun run
lint` exit 0 (no UI touched). Shared tree (another agent's live churn
overlaid, see Coordination): lib 412 passed / 0 failed, integration
1/13/11/18/5 green — the +17 over 395 is their uncommitted `settings.rs` /
`commands/*` work, not mine.

### Unit-tested vs owed live check
Unit-tested: the routing decision for all 6 (modifier_only, state,
effective) combinations that matter, and the user-visible consequence on the
real `HotkeyMaps` (live + dispatchable listener ⇒ removed). Owed to the user
(X11, fresh settings with `transcribe = alt`, the new build):
```
1. Open Settings → Hotkeys → click the Transcribe field → press Escape.
   (creates the lazy VoxixKeysState; log: "shortcut capture: re-register
    'transcribe' (alt)" then "voxix-keys: registered 'alt' for 'transcribe'")
2. Click the Transcribe field AGAIN → EXPECT: pressing Alt does NOT start a
   recording while the field is in capture mode.
3. grep voxix.log for "shortcut routing: unregister 'transcribe' (alt) from
    VoxixKeys" followed by "voxix-keys: unregistered 'alt' for 'transcribe'".
    On the old build the second line never appears after the first capture.
```
Note: the installed app (pids 2437579 / 2437668) is the OLD binary — never
restarted or signalled, per the rules.

### Coordination notes
Another agent was editing 11 files in `core/src` (`settings.rs` +230,
`lib.rs` +194, `commands/*`, `service/*`, `runtime_context.rs`,
`managers/history.rs`) in the same tree throughout — it was transiently
uncompilable (`E0433 marker` in `settings.rs`) and made one shared-tree run
flake (401/1, harness-reported; a flaky-run re-check across 6 runs showed no
test failure, the cause was their mid-edit compile break, never in
`shortcut/`). Gated deterministically in the isolated worktree above. Their
`_PROGRESS.md` edit (109 lines at ~:1618) is disjoint from this block; this
commit stages only this block via a partial (`--cached`) apply so their text
stays in the working tree. Worktree `/tmp/opencode/a2-gate` removed after
gating.

## C1+D2 fix agent log

Scope: the two release-blocking silent-failure bugs from
`_REVIEW_crawler_silent_failures.md` — C1 (daemon has no logger) and D2
(corrupt `clients.json` silently revokes every SDK/phone token). Files:
`core/src/service/mod.rs`, `core/src/main.rs`, `core/src/service/auth.rs`.
Nothing else touched; `batch.rs` left to BUG3.

### C1 — `voxix serve` now installs a logger (mod.rs, main.rs)

`init_daemon_logger(&cfg.data_dir)` is called in `run_serve_cli` right after
`from_options` and before `build_engine`. Nothing between `portable::init()`
and that point emits a `log::` record (verified: `config.rs`, `notify.rs`,
`portable.rs` have zero `log::` sites), so this is strictly before the first
runtime `log::` call — the managers log from construction. Covers both
daemon modes (Standalone + Embedded) since `run_serve_cli` is their single
funnel; `--check-process-policy` exits earlier and needs nothing.

Backend: `env_filter::FilteredLog<StderrLogger>` — the exact composition the
`env_filter` crate documents for "use in your own logger". No new dependency
(`log` 0.4 + `env_filter` 0.1 were already direct deps; `Cargo.toml` is
untouched). There is no standalone logger crate in the tree to reuse
(`env_logger`/`fern`/`simplelog`/`tracing-subscriber` all absent; the GUI's
`tauri-plugin-log` needs an `AppHandle`), so the sink is ~30 lines.

- Sink = **stderr**, one line per record, shaped like the GUI's own records
  (`[YYYY-MM-DD][HH:MM:SS][target][LEVEL] msg`) so forwarded lines read
  natively in `voxix.log` and land in the journal under systemd. Embedded
  newlines are folded to `\n  ` because the GUI pump re-logs stderr *per
  line* — an unfolded record would split into an unlevelled second line. The
  level lives inside the text because the pump re-tags every line DEBUG.
- Level = same contract as the GUI's `build_console_filter()` (lib.rs:85):
  `RUST_LOG` wins when set (same `try_parse`, same invalid-spec → Info
  fallback, same warn text); otherwise the user's Log Level **setting**, via
  the identical `LogLevel → tauri_plugin_log::LogLevel → log::Level →
  to_level_filter()` chain the GUI uses for `FILE_LOG_LEVEL`. Rationale: the
  GUI applies that setting to its file target, and the daemon's stderr lines
  end up in that file via the pump. Settings are read from
  `<cfg.data_dir>/settings_store.json` — the same file the engine's
  `RuntimeContext::file` reads — not `portable::store_path()` (which is a
  relative plugin-store handle in non-portable mode, not a real path).
- `log::set_max_level` is set from the filter so `log_enabled!` agrees.
- Idempotent: a second `set_boxed_logger` (integration tests call
  `run_serve_cli` per-process) is a no-op, never an abort.
- `main.rs`: `log::logger().flush()` before `process::exit` (no destructors
  run). The sink already flushes per record; this is belt-and-braces.

Collision, resolved: the BUG3 agent had a parallel `ServeLogger` +
`voxix-serve.log` in the same file and the same function; we were editing
`mod.rs` within seconds of each other. They withdrew theirs in full (their
log, "RC4 collision") and flagged a duplicated comment my second `main.rs`
edit had left behind — correct, fixed here. One owner (this agent).

Code-read of the three named sites (all use explicit `target:`, so they are
reachable regardless of module path): `batch.rs:484` `job {jid} engine
failure: …` (ERROR, `service::batch`); `batch.rs:497` `batch worker
panicked` (ERROR); `engine.rs:646/661/665` managed-download failures (ERROR,
`service::engine`). Line numbers shifted from the review (BUG3's concurrent
edits); the sites are intact.

Runtime confirmation without touching the app: the sink + filter were
extracted byte-for-byte into a throwaway binary under `/tmp/opencode` (no
voxix process started). Observed on stderr: at the **Error floor** all three
ERROR sites still emit (the BUG2 line can never be filtered out); at Info,
WARN passes and DEBUG/TRACE do not; at Debug (the user's live setting)
DEBUG passes; `RUST_LOG=warn,service::engine=debug` honors per-target
directives; `RUST_LOG=off` is a clean opt-out; multi-line records fold.

### D2 — corrupt client sidecar is quarantined, not overwritten (auth.rs)

`read_client_list` (returned `vec![]` on ANY error) is replaced by
`load_client_list -> Result`: `NotFound` → `Ok(vec![])` (normal first run);
any other io error or a parse error → `Err` naming the path and the failure
kind — never the body (verifier hashes).

Two readers, two contracts:
- `verify_against_clients` (daemon request path, `state.rs:553`) is
  **read-only**: on `Err` it `log::warn!`s and denies. It never quarantines
  or rewrites — it runs on every auth miss.
- `ensure_gui_client_token` (GUI launch) step 2 goes through
  `load_client_list_for_rewrite`: on `Err` → `log::warn!` (error + path) →
  quarantine the file as `clients.json.corrupt-<YYYYMMDD-HHMMSS>` (same
  stamp + rename + warn style as `quarantine_history_db`, lib.rs:213) →
  proceed with an empty list and regenerate (GUI client re-added). **If the
  quarantine rename fails, the rewrite is refused** (`Err` propagates; GUI
  shows "service client registration failed"). Nothing is ever destroyed.

Tests (4, in `auth.rs`'s existing `tests` module, `TempDir` pattern from
`managers/model.rs`): the brief's (a) quarantined copy exists with the
original bytes, (b) fresh valid file results, (c) GUI token verifies and is
idempotent on re-read; plus verify-path-is-read-only and
quarantine-failure-refuses-the-rewrite (dir made `0o500` so the rename
fails; original bytes intact afterwards).

Sibling audit (`service-auth.json`): **not** the same shape — no fix needed.
`TokenStore::load_record` already returns `Result` without swallowing, and
its only caller (`serve_standalone`) exits on `Err` instead of writing;
`ensure_record` only writes when the file is *absent*, so a corrupt
`service-auth.json` is never overwritten. It already refuses rather than
destroys. Diagnostic-only improvement applied: its two `map_err`s now
include the file path (`<path>: invalid JSON: …`) so the startup refusal
points at the cause. `gui-client.json` (step 1 of `ensure_gui_client_token`)
still swallows read/parse errors deliberately: a bad GUI plaintext only
causes the GUI's own token to be re-minted — no other client is affected.

### Gates (verbatim)

Baseline measured at start (concurrent agents had already landed):
`cargo test -p voxix --lib` → **384 passed; 0 failed**. After:
`cargo test -p voxix --lib` → **391 passed; 0 failed** (+7 = 4 auth + 3
logger; delta 0 failures). Integration, all green, 0 failed:
`service_inproc` 1 (exercises `ensure_gui_client_token` +
`verify_against_clients`), `service_m1` 13, `service_m2` 11, `service_m3` 18,
`service_m5` 5; `main.rs` unittests 0. `cargo check -p voxix`: 19 lib
warnings at baseline → 18 after; **0 in `auth.rs` / `service/mod.rs` /
`main.rs`** (the −1 is another agent's `len/is_empty/raw_of` becoming used).
`cargo build -p voxix` success. `rustfmt --check` clean on all three touched
files. No UI touch → tsc/lint unchanged. Running pids 2437579 / 2437668
never restarted or signalled; no settings writes, no synthetic input.

### Unit-tested vs live-check

Unit/integration-tested: quarantine + regenerate, read-only verify path,
refuse-on-quarantine-failure, logger gating/format/fold (unit), full
`cargo test`/`build`. NOT live-checked (the running daemon is the old
`/usr/bin/voxix` binary): owed live check after the user restarts the app —
(1) trigger a daemon-side failure (e.g. select a not-downloaded model and
dictate) and confirm an `auto-start serve: […][service::batch][ERROR] job …`
line appears in `~/.local/share/dev.xix3r.voxix/logs/voxix.log` for the
first time; (2) corrupt `state/clients.json`, relaunch the GUI → the phone
still authenticates, `clients.json.corrupt-<ts>` sits beside a fresh
`clients.json`, and a warn line names both paths.

### Owed / out of scope (recorded, not done)

- **C4** (log rotation): `KeepOne` @ 500 KB under the DEBUG `rdev` firehose
  gives `voxix.log` ~15 min of memory; forwarded daemon ERRORs will be
  rotated away too. Needs `KeepSome(n)` or a per-target cap on
  `rdev_backend`. NOT this agent's.
- **Pump level footgun (C3-adjacent, pre-existing, left alone):** the GUI
  pump is `log::debug!`. The user's live `log_level = "debug"`, so lines pass
  today — but if Log Level is ever set to Info, forwarded daemon ERRORs are
  filtered out of `voxix.log`. The crawler's "do not change the pump level"
  was scoped to the *wrong-hypothesis* fix; raising this one line to `warn`
  (or parsing the embedded `[ERROR]` tag) is a one-line follow-up worth
  considering. Prefix unification (`auto-start serve:` vs `voxix serve:`)
  also still open — `grep "service::"` finds both today.
- **`RUST_LOG` footgun (parity, documented not changed):** a bare non-level
  token (`RUST_LOG=not a level!!`) is accepted by `env_filter` as a *module
  directive*, so nothing matches and the daemon goes fully silent with no
  warning. This is identical to the GUI's `build_console_filter` (its warn
  only fires on `Err`, e.g. `bogus=level`), and the brief requires `RUST_LOG`
  to work identically — so it was left as parity rather than diverge.
- D1, D3, D4–D13: not assigned to this agent.
- Pre-existing flake noted by another agent
  (`service::engine::tests::ensure_model_loaded_sees_artifact_installed_after_startup`,
  BUG2's file, order-dependent): did not reproduce in 2 full runs here.

## Wave-2 fix agent log (F1/F2/B1/D1/D3)

**Agent:** fix-wave-2 implementer (hex). **Base:** `36ebcf0` (all wave-1 in;
A2 `0f43da2` landed mid-run). **Commits (branch `dev`):** F2 `952b601` ·
B1 `f5f60d4` · F1+D1 `6ef29f0` · D3 `369542c`. Forbidden file
`shortcut/mod.rs` untouched by me (verified: not in any of my commits).
Live pids 2437579 / 2437668 untouched; no synthetic input; no settings writes
to the real store (`~/.local/share/dev.xix3r.voxix/settings_store.json` mtime
15:07 unchanged throughout).

### (1) Changes, file:line (at HEAD `369542c`)

**F1 — GUI settings cache re-derives from disk** — `core/src/settings.rs`
- `:988-1010` `FileStamp { inode, modified, len }` + `stamp()`.
- `:1032` `SettingsCache<R>` { plugin store, resolved path, last stamp }.
- `:1046` `SettingsCacheCell<R>` (Tauri managed state, per-`R`); `:1064`
  `shared()` (lazy install via `Manager::manage` → bool, no panic);
  `:1085/:1090` `store_location()` (prod = plugin path; `cfg(test)`
  MockRuntime → `/tmp/voxix-settings-test-<pid>/`); `:1117` `with()`
  (build once, serialise readers/writers); `:1145` `refresh()` (stat-gated
  `reload()`; deleted file → `delete("settings")`); `:1164` `get`;
  `:1176` `set` (explicit `save()`).
- `:1189` `get_settings` reads through the cache. `core/src/lib.rs:1259`
  installs `SettingsCacheCell::<Wry>` in the builder chain.

**F2 — `prepare_model` refreshes download status** —
`core/src/service/models.rs:482` (after the prepare-slot CAS at `:464`,
before `model_info` at `:477`).

**B1 — history quarantine is corruption-only; daemon refuses foreign schema**
- (a) `core/src/service/audio_record.rs:104-146`: pure `sqlite_master` probe
  (`:107`) runs **before** the WAL pragma (`:148`); brand-new DB → `CREATE`
  (`:130`); table absent + other tables → refuse naming path + tables
  (`:124`); present table → column check unchanged. Row-decode errors now
  propagate (D9) instead of `.filter_map(ok)`.
- (b) `core/src/lib.rs:187` `initialize_history_manager`: non-corruption →
  `fatal_history_error` (`:229`, dialog states the file was NOT quarantined,
  exit 1, DB intact); corruption → quarantine + retry as before.
  `:252` `is_history_corruption(&anyhow::Error)` walks the
  anyhow → `rusqlite_migration::Error` → `rusqlite::Error` chain for
  `DatabaseCorrupt | NotADatabase` only.
- `core/src/managers/history.rs:20` `MIGRATIONS` → `pub(crate)` (tests run
  the real migration set).

**D1 — settings writes persist and propagate**
- `settings.rs:1444` `write_settings_checked -> Result<(), String>` (does the
  explicit `save()`); `:1457` `write_settings` keeps `()` and `error!`s with
  the path (45 callers in `shortcut/mod.rs` are another agent's file).
- Propagating callers: `commands/mod.rs:47,63`; `commands/models.rs:86,134,164`;
  `commands/audio.rs:137,181,221,247`; `commands/history.rs:131,162`;
  `runtime_context.rs:99` (`TauriRuntimeContext::store` no longer lies `Ok`).

**D3 — daemon errors on unreadable settings**
- `settings.rs` `file_settings::load`: reads first, matches
  `io::ErrorKind::NotFound` → defaults; other I/O / parse → `Err` naming the
  path (no `exists()`/read race). `read_container` removed.
- `runtime_context.rs:334` `try_settings()`: log WITH path, retry once, then
  `Err`. `:359` `settings_path()`. `settings()` unchanged.
- `service/engine.rs:412` `ensure_model_loaded` (the single funnel for
  batch/WS/prepare/select); `:705` `model_select` read-modify-write; `:728`
  its revert (a failed revert read is logged, load error still returned).

### (2) Deltas + why
- **F1 stamp is `(inode, mtime, len)`, not `(mtime, len)`.** Measured on this
  host (tmpfs; ext4 same coarse-cache behaviour): a `rename` over an
  **equal-size** file leaves `mtime_ns` unchanged — exactly the daemon's
  write (`file_settings::store` temp+rename) for a model-id swap of equal
  length. Without the inode a same-tick `selectModel` is invisible. Pinned by
  `rename_over_same_size_is_detected`.
- **F1 cache is process-lifetime in managed state, not per-call.** A
  per-call `SettingsStore` meant the stat gate never paid off (every hotkey
  press = read + parse). Managed state is the plugin's own pattern.
- **F1 deleted-file behaviour found by my own test:** first implementation
  kept serving a stale struct after the store was deleted (reload fails →
  "leave cache"). Now clears the key. A latent bug the test caught.
- **F1 test-runtime redirect.** My spike + the pre-existing
  `linux_hotkey_sink` tests (which call `get_settings` on `mock_app()`)
  write to `<data_dir>/settings_store.json` = `~/.local/share/` (empty mock
  identifier). Before D1 those writes were only a 100 ms debounce the short-
  lived test never saw; D1 made them land. `cfg(test)` MockRuntime now
  resolves to a per-process scratch dir. **Verified:** full suite run leaves
  the user-level path's `(mtime,size)` identical.
- **B1(a) probe before WAL.** My first cut ran `PRAGMA journal_mode=WAL`
  before the probe, which rewrites the file header — a "refused" DB was
  mutated. Caught by the byte-for-byte assertion in
  `refuses_to_create_table_in_foreign_db`.
- **D1 `write_settings` signature kept.** Changing it to `Result` would emit
  45 `unused_must_use` warnings from a file I may not edit (gate: 0 new).
  Split into `_checked` + logging wrapper instead.
- **D3 funnel, not all 8 sites.** `settings()` has 25 callers across GUI +
  daemon; only the daemon-reachable load/selection paths need the error.
  Projections (`status`, `model_ready`) keep `settings()` — "no model" is
  honest there and the request path reports the real error.
- **D3 retry-once is in `try_settings`, NotFound in `load`.** Keeps first-run
  correct (missing file ≠ error) while making a torn read self-heal.

### (3) Gates (verbatim, committed HEAD `369542c`, `core/` clean vs HEAD)
```
$ cargo check -p voxix --lib
warning: `voxix` (lib) generated 17 warnings        (baseline 18; 0 new — all pre-existing)
$ cargo test -p voxix
test result: ok. 413 passed; 0 failed   (lib)      (baseline 391 → +18 mine + 4 A2's)
test result: ok.   0 passed  (main)
test result: ok.   1 passed  (service_inproc)
test result: ok.  13 passed  (service_m1)
test result: ok.  11 passed  (service_m2)
test result: ok.  18 passed  (service_m3)
test result: ok.   5 passed  (service_m5)
$ cargo build
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 11.48s
$ rustfmt --check <11 touched files>   → CLEAN   (all 11 were clean at HEAD; only my hunks changed — verified every removed line is mine)
```
My 18 tests: `settings::settings_cache_tests` ×7 (daemon write visible in
one call; no silent revert; on-disk immediately; write failure is `Err`;
stat gate short-circuits; equal-size rename detected; deleted store
re-derived), `settings::file_settings_d3_tests` ×5 (missing → defaults;
GUI-written file read; garbage → Err+path; chmod 000 → Err not first-run;
round-trip), `history_init_tests` ×5 (daemon-first schema NOT corruption +
message names `duplicate column`; garbage IS corruption; empty file
migrates; code→verdict map pinned; io error not corruption),
`service::audio_record::tests` +2 (foreign DB refused, file byte-identical;
legacy schema not migrated). tsc/lint: no UI files touched.

### (4) Tested vs live-check
**Tested (real plugin store, real SQLite, real migrations):** every F1/B1/D3
invariant above. F2 is a one-line placement identical to BUG2's two
refreshes; covered by the existing funnel tests, no new test added.
**NOT live-checked (owed):** (1) F1 end-to-end with a running GUI — SDK
`client.selectModel(B)` → tray label + Settings page show B, then a GUI
settings change keeps B. Needs a GUI restart on the new build (pids were
installed-app; not restarted per rules). (2) B1 dialog text on a real
daemon-first `history.db` — the classifier is unit-pinned on the exact
error the migration produces (verified: `code: Unknown, extended_code: 1,
"duplicate column name: post_processed_text"`, `user_version` stays 0), but
the dialog render is not. (3) D1 failure path in the field (full disk).
**Owed cleanup (rm was permission-denied):** `~/.local/share/settings_store.json`
(6399 B) — a stray file at the *mock* path written by the pre-existing sink
tests once before the redirect; not the real store. Safe to delete.

### Owed / out of scope (recorded, not done)
- **F3** (accelerator change never reaches a warm daemon engine) and
  **F4** (`GuiClientState` frozen at launch; no re-resolution on connect
  failure) — degraded, open, not assigned.
- **B1(c) optional hardening:** M2–M5 are still non-idempotent, so a
  daemon-first DB still makes the GUI exit with the new visible error (data
  preserved, not silent loss). A `PRAGMA table_info`-guarded M2–M5 would
  let it migrate cleanly; ~15 lines in `managers/history.rs`.
- **D1 remaining:** the 45 `shortcut/mod.rs` sites still log-only; upgrade to
  `_checked` once that file is free. Daemon `RuntimeContext::write_settings`
  still `warn!`s on failure (callers at `engine.rs` proceed).
- **D3-adjacent:** `model_select` revert can leave the persisted selection
  ahead if both the load and the revert-read fail; logged, not surfaced.

## Wave-3 fix agent log (BUG1 F1/F2/F3 · BUG3 B1/B2 + H1/H2 · C1D2 F1/F2) — 2026-12-02

Commits (attribution hex): `a4051d9` fix(shortcut) · `be1ab16` fix(service) ·
`957f766` fix(history). Specs: `_REVIEW_bug1_a2.md`, `_REVIEW_bug3.md`,
`_REVIEW_crawler_dedupe_data.md`, `_REVIEW_c1d2.md`. Files owned and touched:
`linux_hotkey_sink.rs`, `managers/history.rs`, `lib.rs`, `audio_record.rs`,
`batch.rs`, `service/mod.rs`, `commands/service.rs`, `tests/service_m3.rs`.
NOT touched: `shortcut/mod.rs`, `settings.rs` (verified via `git status`).
Live pids 2437579/2437668 never signalled; no synthetic input; no settings writes.

### (1) Changes (file:line at the post-fix HEAD)
**Fix 1 — `core/src/shortcut/linux_hotkey_sink.rs`**
- F3 `:3208-3209` → `old_spec`/`new_spec` ← `self.ensure_spec(raw)` (probed
  Code mode) instead of `sink_spec(raw)` (Keysym). `ensure_spec` already
  returns `Ok(None)` when `!applies()`, so the dropped `.filter` is preserved.
- F2 step-3 arm `:3256-3264`: `release_locked(&new.id)` removed (resolved via
  `bindings_by_id[new.id]` = OLD key → unbound+rebound the old sink, R1). Only
  `drop_sink_reference(new_spec.key, new.id)` remains (by key).
- F2 step-3 `Err(e3)` arm `:3296-3318`: was `error!` only. Now `active.remove`,
  `blocked.insert`, bookkeeping re-inserted, and the error no longer claims
  "the previous shortcut was restored" (R6).
- F1 step-4 arm `:3317-3385`: `release_locked(&new.id)` removed; `let _ =` →
  bound `restore_err`; `Ok` → bookkeeping as before; `Err(e3)` → `error!`,
  `active.remove`, `blocked.insert`, recompute, safety error with
  `RegistrationFailed` that names both failures and never claims a restore.
  Old sink still re-ensured via `ensure_key_locked` (not unbind).
- Doc comment `:3190-3199` rewritten (the old "only newly created ownership
  is released" was false for both arms — review §"what the deltas got wrong").
- Fake: `FakeRegs.fail_register_after: Option<usize>` +
  `fail_register_after(n)`/`restore_register()`. `Some(0)` fails next register,
  `Some(n>0)` succeeds + decrements, `None` unaffected.

**Fix 2 — `core/src/managers/history.rs`, `core/src/service/audio_record.rs`, `core/src/service/batch.rs`, `core/src/lib.rs`**
- `history.rs:66-85` `DedupeRow` + `DedupeOutcome {removed, orphan_wavs}`.
- `history.rs:184-211` `same_name_duplicate_rows(rows) -> Vec<i64>` — pure
  keeper rule: per `file_name` group >1, keep lowest-id row with non-empty
  `transcription_text`, else lowest id.
- `history.rs:359-486` `dedupe_failed_duplicates` rewritten: (a) same-name
  sweep over EVERY row first, no WAV dependency, never deletes a file;
  (b) nano-GLOB guard removed — fingerprint pass runs iff any failed row
  survives pass 1; (c) all DELETEs in one `unchecked_transaction`, orphan
  WAVs returned not unlinked; (d) `kept_files` now spans ALL rows (review M2).
- `history.rs:314-347` `init_database`: emits events, `to_latest`, THEN
  unlinks `orphan_wavs` — only after migration 9 commits (B1(c)).
- `history.rs:60-64` `UNIQUE_FILE_NAME_VERSION` → `pub(crate)`.
- `audio_record.rs:120-152` daemon stamps `PRAGMA user_version = 8` in the
  same `execute_batch` as its `CREATE TABLE` (a table can never exist unstamped).
- `audio_record.rs:235-290` H2: INSERT gains `ON CONFLICT(file_name) DO NOTHING`
  + explicit `SELECT id` resolve. Appended only when `has_file_name_index()`
  (pre-v9 DBs reject the conflict target at prepare time — crawler P4).
- `batch.rs:379-394` H1: `X-Recording-Name` honoured only when
  `history_mode == Gui`; `Service` → `None` → `persist_wav` runs.

**Fix 3 — `core/src/service/mod.rs`, `core/src/lib.rs`, `core/src/commands/service.rs`**
- `mod.rs:362-418` `forwarded_level(line) -> Level` (parses `[ts][ts][target][LEVEL]`,
  requires bracket-structured head, else `Debug`), `rust_log_has_no_level_directive(spec)`,
  `log_forwarded_daemon_line(prefix, line)` (shared by both pumps).
- `mod.rs:497-507` F1: after a successful `try_parse`, `eprintln!` a warning
  when the spec has no level directive.
- `lib.rs:587-596` + `commands/service.rs:456-467` F2: both pumps call
  `log_forwarded_daemon_line` instead of `log::debug!`.

### (2) Deltas + why
- **Chose `ensure_spec` over a dual-lookup read-site patch (F3).** The review
  offered either; the write site is the one that was wrong, and every read site
  already dual-looks-up. One line ×2 at the source beats three readers.
- **Kept `bindings_by_id[T]=K_old` on a failed restore (F1).** The review's R3
  lists it as part of the bad state, but the harm was `active={T}` with
  `registrar=[]`. The sink IS still tracked and exact; only the listener is
  gone. Keeping the mapping lets `resume_binding → ensure_locked` take the
  fast path. Healing is asserted in R3/R6 (resume → exactly one listener).
- **Step-3 `Err(e3)` returns `RegistrationFailed`, not `ApplyFailed`.** The
  success arm keeps `ApplyFailed` (the unregister error). The failure arm's
  defining event is "could not re-register", so the code matches the message.
- **Transaction for DELETEs, not dedupe+migration in one txn (B1(c)).**
  `rusqlite_migration::to_latest` owns its own transaction; nesting is not
  possible. The review's stated minimum — "do not delete WAVs until migration 9
  commits" — is implemented exactly: rows in one txn, files after `to_latest`.
- **Stamp = 8 (`UNIQUE_FILE_NAME_VERSION - 1`), not column-guarded M2–M5.**
  Read both D2 sections; the daemon stamp is 2 lines and the constant already
  existed. Wave-2's log listed the column-guard as "owed"; this closes D2 by
  the smaller change. Coupling is documented at the constant.
- **H2 probes for the index instead of always upserting.** Crawler P4 proved
  `ON CONFLICT(file_name)` is a prepare-time error on a v8 DB; the daemon
  writes to v8 DBs by construction (its own stamp). `has_file_name_index()`
  picks the valid statement.
- **`target=level` filters do NOT trigger the RUST_LOG warning.** `RUST_LOG=
  service::batch=debug` is a deliberate scope, not the typo-trap; only a spec
  with no level anywhere (`eror`, `service`) warns. Test pins both.
- **T1–T5 asserted the keysym-shaped `sink_key()` against `bindings_by_id`.**
  That was the F3 defect baked into the tests. They now use `code_sink_key()`.
  `sink_key()` is still used where the *compositor* is classified (cross-form
  resolution makes that shape-correct).
- **Existing `daemon_first_schema_is_not_treated_as_corruption` was asserting
  the failure.** Split into (a) `…migrates_to_latest_and_keeps_rows` (P5, the
  fix) and (b) `…at_version_zero_is_not_treated_as_corruption` (an unstamped
  table is still never corruption — the B1 classifier guard is preserved).
- **Fake limitation recorded (review checklist 6).** The fake's `fail_unregister`
  returns `Err` without mutating, unlike production `do_unregister`. R6
  therefore cannot assert "no listener survives" mid-test; it asserts the
  post-fix bookkeeping and the heal, which is what the review specifies.

### (3) Gates (verbatim, post-fix HEAD `957f766`)
```
cargo test -p voxix
  unittests src/lib.rs       test result: ok. 434 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  unittests src/main.rs      test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/service_inproc.rs    test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/service_m1.rs        test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/service_m2.rs        test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/service_m3.rs        test result: ok. 19 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out   (18 + 1 H1)
  tests/service_m5.rs        test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  Doc-tests voxix_app_lib    test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  → 434 lib = 413 baseline + 21 (Fix1 6, Fix2 13, Fix3 2); integration 49 = 48 + 1
cargo check -p voxix --lib   warning: `voxix` (lib) generated 17 warnings   (baseline 17, 0 new)
cargo build                    Finished `dev` profile [unoptimized + debuginfo] target(s) in 11.88s
rustfmt --check (8 touched files)   all exit 0
```
Warning audit: the 17 map to the same pre-existing sites as the review's run.
The one in `history.rs` is `toggle_saved_status` never-used (untouched). The
pre-existing "unused mut" at old `history.rs:1340` is gone (my test rewrite).

**Red before fix (verbatim, production code untouched, tests only added):**
```
Fix 1  test result: FAILED. 1 passed; 5 failed   (the 1 = R15 shutdown test, see note)
  R1   left: ["SUPER, code:61", "SUPER, period"]   right: ["SUPER, code:60"]
  R6   the message must not claim a restore that failed: …the previous shortcut was restored.
  R3   an id with no listener must not be active (I3)
  R1b  left: ["SUPER, code:61", "SUPER, period"]   right: ["SUPER, code:60"]   (step-4 arm)
  R13  left: SinkKey { key:"slash", keycode: 0 }    right: SinkKey { key:"slash", keycode: 61 }
Fix 2  test result: FAILED. 0 passed; 7 failed
  all 7: Error code 2067: A UNIQUE constraint failed / UNIQUE constraint failed: transcription_history.file_name
  P5   left: 0  right: 8   "the daemon must stamp user_version on the table it creates"
  H2   (plain INSERT → ConstraintViolation, logged, id lost — covered by the green assertion below)
Fix 3  error[E0425]: cannot find function `forwarded_level` / `rust_log_has_no_level_directive`
  H1   assertion failed: the WAV must be persisted: []
```
**Green after fix:**
```
shortcut::            test result: ok. 92 passed; 0 failed   (86 baseline + 6)
history + lib init + audio_record   test result: ok. 38 passed; 0 failed
service::stderr_logger_tests        test result: ok. 5 passed; 0 failed   (3 + 2)
tests/service_m3.rs                 test result: ok. 19 passed; 0 failed  (18 + 1)
```
Note on R15: `transaction_sink_is_removed_at_shutdown` was green pre-fix too.
A scratch probe confirmed the review's R13 state exactly (`desired={slash/0:
Owned, slash/61: External}`, post-unregister `unbinds=[]`, orphan entry, bind
still live). Shutdown *does* later sweep the orphan as Owned in the fake; the
practical leak is the orphan-after-unregister window, which R13 asserts. The
shutdown test is kept as a forward guard with an honest doc comment.

### (4) Tested vs owed-live-check
**Tested:** every invariant above through production code paths
(`change_binding_transaction`, `resume_binding`, `unregister_checked`,
`shutdown`, `dedupe_failed_duplicates` → real `MIGRATIONS` chain, real SQLite,
real `save_gui_history_entry`, real axum router for H1).
**Owed live checks (not run — pids are the installed app; never restarted):**
1. **BUG1 (stands, extended per F3):** rebuilt GUI → set `super+/` → first
   press works; log order `unregistered 'alt'` → `registered 'super+/'`. Then
   open the recorder a **second** time, quit Voxix, confirm
   `hyprctl binds | grep -i -e slash -e 'code:61'` is empty.
2. **BUG3:** rebuilt GUI → History shows 3 rows (was 13), `recordings/` holds
   3 WAVs; one failed dictation → 1 row; Retry → still 1 row, no new WAV.
   Log should show `Collapsed N duplicate history rows`.
3. **S3 daemon-first:** on a fresh data dir, one SDK request before the GUI
   ever starts → GUI starts and History shows that row (unit-pinned via P5;
   the dialog-free startup is not live-verified).
4. **C1D2:** restart on the new build → `grep -c "\[ERROR\]" voxix.log` after
   a daemon engine failure shows the forwarded line tagged ERROR (not DEBUG)
   at Log Level Info. Negative: `RUST_LOG=eror voxix serve …` prints the
   warning on stderr.

### Owed / out of scope (recorded, not done)
- **F4–F7 (BUG1 review, LOW):** `modifier_backend` half-wired; `?` on rdev
  unregister; A2 test asserts helper against itself; F7 untracked-bind-on-
  verify-failure in `ensure_key_locked` (`:2401-2460`). None touch this wave.
- **Sway transaction coverage:** zero sway tests of the transaction (review
  gap 5). F3's fix is driver-agnostic (`ensure_spec` handles sway → Code).
- **D3** (successful old-binary retries not collapsed), **D6** (hf_cache
  cross-process download), **D7** (GUI `busy_timeout=0` — 1 line in
  `get_connection`/`init_database`), **H3** (same-second GUI naming), **M1**
  (cancel/history TOCTOU), D8/D9 — per both crawlers' priority lists.
- **Fake mutation fidelity (review gap 7):** a fake whose `fail_unregister`
  clears the maps before returning `Err` would let R6 assert the mid-test
  "no listener" state. Left as-is; the post-fix assertions cover the spec.
- **`_REVIEW_bug2.md`** appeared untracked during this run — not read (not in
  my brief); wave-3 scope was the three reports named in the prompt.
