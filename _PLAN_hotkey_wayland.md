# PLAN — Modifier-only hotkeys + key-leak suppression on Linux/Wayland (`super+/`, `ctrl+super`, `alt`)

Branch `dev`. Read-only investigation complete; this file is the implementer's spec.
**Do NOT implement anything in this file without the orchestrator's go.**
Hard constraints honored throughout: no synthetic input (wtype/ydotool/xdotool/hyprctl dispatch), no hyprland.conf/keyd edits, no restart of running pids 3448619/3448700, no git history operations, `settings.rs`/`clipboard.rs`/`input.rs`/`ui/**` untouched. The paste-in-terminals issue is NOT part of this plan (fixed upstream in commit `d93b4da`, Linux default `PasteMethod::Direct`).

User-reported live evidence folded in (§3): after re-registering at 07:49:05 UTC, `super+/` triggers dictation **and the `/` key still leaks into the focused input** (~150 slashes pasted into a terminal chat). Both bugs reproduced live.

---

## 1. Scope + root-cause table

User changed the Transcribe hotkey to `super+/` and `ctrl+super`; UI accepted both, pressing them does nothing. Settings on disk (`~/.local/share/dev.xix3r.voxix/settings_store.json`): `transcribe = super+/`, `cancel = escape`, `transcribe_with_post_process = ctrl+shift+space`, `keyboard_implementation = voxix_keys`.

| # | Root cause | Evidence | Location |
|---|---|---|---|
| RC1 | **rdev's Linux `listen()` is X11 XRecord via XWayland, not evdev.** It only sees key events delivered to X11 clients. With focus on a native Wayland window (Hyprland), no key events enter X11 at all → rdev sees nothing. This **confirms** the brief's root cause #1; verified from the pinned fork's source, not from memory. | `Cargo.lock` pins `rdev 0.5.0-2, git+https://github.com/rustdesk-org/rdev#a90dbe1`. Its `src/linux/listen.rs` opens `XOpenDisplay(null)`, inits the `RECORD` extension and blocks in `XRecordEnableContext`. The `epoll`/`inotify` deps in its Cargo.toml belong to the never-enabled `unstable_grab` feature (commented out). | `core/src/shortcut/rdev_backend.rs:130` calls `rdev::listen`; upstream `src/linux/listen.rs` |
| RC2 | **`binding_to_modifier` parses exactly one token.** `"ctrl+super"` → `Err("'ctrl+super' is not a recognized modifier")`. In `resume_all_shortcuts` this is swallowed by `debug!` (invisible at INFO) — UI shows the binding saved, backend dead. In the sink transaction it becomes `backend_error` → rollback → `success:false`… but see RC3: for modifier-only→modifier-only changes that error path is never even reached. | rdev_backend.rs:178-187; swallow at mod.rs:528-530; suspend swallow at mod.rs:495-500 | `core/src/shortcut/rdev_backend.rs:178-187`, `core/src/shortcut/mod.rs:495-500,528-530` |
| RC3 | **NEW — not in the brief. `change_binding_transaction` treats a sink-less → sink-less change as "same effective key" and never touches the listener.** `same_effective_key` is `(None, None) => true` when neither binding needs a Hyprland sink (all modifier-only bindings are non-printable → `sink_spec == Ok(None)`). With `same_effective_key == true`, steps 2–4 (ensure new sink / register new listener / unregister old listener) are **skipped entirely**, and `active.remove(&old.id)` runs without re-insert (`if !same_effective_key \|\| state.active.contains(&new.id)`). Result for `alt → ctrl+super`: the old `alt` listener keeps running in both backends (stale), the new `ctrl+super` is never registered anywhere, `transcribe` is dropped from the manager's active set. Exactly the reported symptom. | Traced line-by-line through the transaction; matches the live log sequence exactly (below). Also affects key-only → key-only (`f9 → f10`, both non-printable). | `core/src/shortcut/linux_hotkey_sink.rs:2067-2071` (same_effective_key), `:2073-2105` (skipped steps), `:2205-2208` (active handling). **File is comment-only in scope — the fix lives in `mod.rs`, see Step 4.** |
| RC4 | **`resume_all_shortcuts` re-reads settings from disk**, so during a capture commit it re-registers the OLD binding before `change_binding` runs. Log proof: `re-register 'transcribe' (alt)` at 04:36:19 while the user had recorded `ctrl+super`; `re-register 'transcribe' (ctrl+super)` at 04:36:29 while recording `super+/`. Call order: UI `commit()` → `stopCapture()` (backend `stop_voxix_keys_recording` → `resume_all_shortcuts`) → `updateBinding` → `change_binding`. The backend cannot know the new value at resume time (only the frontend has the recorded chord), so this is made harmless by RC3's fix rather than "fixed"; see Step 4 notes and §7 Risks. | `/tmp/opencode/hotkey-ctx/stdout-ar4-snapshot.log` lines 22381/22389 vs 22383/22391; UI order verified in `ui/voxix/HotKeyView.tsx:76-107` | `core/src/shortcut/mod.rs:509-532`, `core/src/shortcut/voxix_keys.rs:679-693` |
| RC5 | **`do_register` refuses modifier-only hotkeys on Linux** (`if hotkey.key.is_none() { warn!; return Ok(()) }`). The crate already fully supports `key: None`: `Hotkey::new(Modifiers, None)` is valid, `FromStr` parses `"Cmd+Shift"` to modifiers-only, and `ManagerState::process_event` fires on `modifiers.matches(event.modifiers) && hotkey.key == event.key` (a modifier event has `key == None`, so a modifier-only hotkey matches when exactly its modifiers go held), with release handled by the `event.key.is_none() && !modifiers.matches` branch. Existing tests `modifier_only_hotkey`, `modifier_only_hotkey_not_released_by_unrelated_modifier`, `compound_modifier_only_hotkey_releases_on_partial_release` already pin this behavior. The stale-Super hazard the refusal guarded against is closed by id-keyed cleanup (`do_register` self-heal + `do_unregister`) once RC3 stops leaving orphans. | voxix_keys.rs:259-266; crate support verified in hotkey.rs:49-55,216-249 and manager.rs:30-81 | `core/src/shortcut/voxix_keys.rs:259-266`, `core/crates/voxix-keys/src/manager.rs:30-81` |
| RC6 | **Registration errors swallowed at `debug!`** in `suspend_all_shortcuts` (mod.rs:496-499) and `resume_all_shortcuts` (mod.rs:528-530) must become `warn!`. | brief B | `core/src/shortcut/mod.rs:496-499,528-530` |
| RC7 | **Modifier-mismatch is invisible.** With keyd running (`leftalt = leftcontrol`), the app's evdev listener sits downstream of keyd's uinput virtual device (keyd EVIOCGRABs every matching physical keyboard and re-emits the remapped stream on "keyd virtual device"; passive readers of the physical nodes get nothing). A remap can make held modifiers differ from the physical press; exact matching then silently rejects. Needs a rate-limited diagnostic naming held vs required. | keyd README ("while keyd is running, the output of this command will correspond to keyd's output"); keyd internals (EVIOCGRAB + uinput vkbd) — sources §10 | `core/crates/voxix-keys/src/manager.rs:30-81` (diagnostic insertion point) |
| RC8 | **Sink suppression is exact-modmask+keysym only.** A Hyprland bind without the `n` flag consumes the key only when mods+keysym match exactly; extra held modifiers (e.g. Shift while typing) or a shifted keysym (slash → question) break the match and the key passes to the focused app. Live state verified read-only: the sink bind is `SUPER, slash, exec, /bin/true`, `non_consuming: false`, `modmask: 64` (SUPER only). Two independent observers: the app's evdev listener always sees the physical key (07:49:05 log: `Registered voxix-keys shortcut: transcribe -> Hotkey { modifiers: CMD_LEFT | CMD_RIGHT, key: Slash }`), while only the compositor can suppress it — when suppression fails, dictation fires AND `/` leaks, exactly what the user saw. | Hyprland wiki bind flags (`n` = "non-consuming … passed to the active window in addition"; `i` = "ignore mods"); `hyprctl binds -j` snapshot taken this session | §3 Suppression design; `core/src/shortcut/linux_hotkey_sink.rs:644-650` (`bind_matches`/`is_sink_bind`) |
| RC9 | **Adopted external sinks have no independent liveness guarantee; the health check can be starved.** Adopted externals ARE tracked (`state.desired` + `bindings_by_id`, linux_hotkey_sink.rs:1414-1438), and `reconcile_locked`'s `Missing` branch already re-applies vanished sinks as `Owned` (:2456-2494) — so a vanished external is re-created on the next reconcile. BUT `check_health()` only runs from `monitor_loop`'s `Ok(None)` arm (linux_hotkey_sink.rs:2751-2758), and `Ok(None)` only fires when the 60 s socket read **times out with zero events** (`next_event`, :1053-1059, `set_read_timeout(HEALTH_CHECK_INTERVAL)`). On a session that produces ANY Hyprland event at least once per 60 s (focus changes, window titles — typical), the health check never runs, so an externally-deleted `/bin/true` bind leaves dictation live and leaking indefinitely with zero log output. This is the sustained silent leak window the user hit. | monitor_loop:2724-2777; next_event timeout:1019-1059; check_health:2522-2554 | `core/src/shortcut/linux_hotkey_sink.rs:2751-2758` (starvation) — fix is time-based in mod.rs scope? No: the fix is one function in `linux_hotkey_sink.rs`; see §5 Step 6 and the explicit scope note below |
| RC10 | **`unregister_checked` clears `active` but not the sink reference/release** (linux_hotkey_sink.rs:1702-1708 releases via `release_locked`, which is correct); not a bug — noted during the RC9 audit so the implementer does not "fix" it. | — | — |

### Live-log trace (ground truth)

From `/tmp/opencode/hotkey-ctx/stdout-ar4-snapshot.log` (UTC; log tz confirmed UTC by startup line 17:41:41 UTC = `ps` lstart 23:11:41 +0530):

```
04:36:12 start_voxix_keys_recording 'transcribe'        ← capture begins
04:36:12 shortcut capture: unregister 'transcribe' (alt)         ← suspend_all (disk value 'alt')
04:36:13 capture listener created / recording active
04:36:19 shortcut capture: re-register 'transcribe' (alt)        ← RC4: resume re-registers OLD disk value
04:36:19 rdev: registered binding 'transcribe' as modifier 'alt' ← resume routed old 'alt' to rdev (RC1 routing)
04:36:19 shortcut binding 'transcribe' changed to 'ctrl+super'   ← Complete: RC3 metadata-only swap, listener never moved
04:36:25 start_voxix_keys_recording ...
04:36:29 shortcut capture: re-register 'transcribe' (ctrl+super) ← resume: rdev Err swallowed by debug! (RC2), silent
04:36:29 hotkey sink for transcribe (SUPER+slash) adopted as external ← transaction for 'super+/' (printable): full swap, worked
04:36:29 shortcut binding 'transcribe' changed to 'super+/'
```

The `ctrl+super` change showing the `Complete` INFO (not an error) is the RC3 smoking gun: had the transaction attempted a listener registration, current source would have errored loudly (rdev `Err` → `backend_error` → rollback). It didn't — because `same_effective_key == true` skipped registration entirely.

Post-fix re-registration (orchestrator-verified log, 07:49:05 UTC): `Registered voxix-keys shortcut: transcribe -> Hotkey { modifiers: CMD_LEFT | CMD_RIGHT, key: Slash }` — the voxix-keys manager now handles `super+/`, dictation fires under native Wayland focus. The remaining user complaint after that point is the `/` leak (RC8/RC9), not trigger delivery.

Honesty note: the binary that produced the 04:36 snapshot log predates the current tree (the running process started Nov 30 17:41 UTC; `target/debug/voxix` was rebuilt later by the aborted agents). The current-source trace above reproduces the observed sequence exactly, so the analysis holds, but the implementer must re-verify on a fresh build.

---

## 2. Design decision (Step A/B answer)

**Route Linux modifier-only bindings to the voxix-keys backend (primary), keep rdev as an in-process fallback only.**

- voxix-keys reads every real keyboard via evdev (keyd's virtual device included), so it works under native Wayland focus — the exact place rdev/XRecord is blind (RC1).
- The crate already implements modifier-only matching correctly and exactly (RC5 evidence); we lift the Linux refusal instead of duplicating that logic in rdev.
- **rdev does NOT get multi-modifier support.** Its callback would need held-set chord semantics for marginal value: it is only reachable when no `VoxixKeysState` exists (X11 sessions with the Tauri impl, or a dead voxix-keys manager thread). Multi-modifier chords reaching rdev fail **loudly** (RC2 fix), which is the fail-closed behavior the sink design mandates.
- Non-Linux behavior is preserved byte-for-byte: every change is inside `#[cfg(target_os = "linux")]` blocks that already exist (removing the cfg(linux) refusal block in `do_register` does not touch the non-linux path).

---

## 3. Suppression design for the `/` leak (RC8 + RC9) — REQUIRED additions

The trigger path is fixed (voxix-keys fires everywhere). What remains is the **leak**: the evdev listener and the compositor are two independent observers, and only the compositor can consume. Two concrete defects remain, with different fixes.

### 3.0.1 RC9 — external-sink health check is starved by event traffic (leak window)

**Problem.** The user's `/bin/true` bind was ADOPTED as external (log 04:36:29). External binds are never removed by design (the adoption exists so Voxix never deletes a bind a user placed manually as protection — `_PROGRESS.md` sink design). Adoption is bookkeeping, not a guarantee the bind still exists. When the external bind was later deleted externally (e.g. `hyprctl keyword unbind SUPER,slash` or a config change), nothing re-created it:

- `reconcile_locked` WOULD restore it: its `Missing` branch (linux_hotkey_sink.rs:2456-2494) re-applies the sink and marks it `Owned`. Triggers are `ConfigReloaded`, `Reconnect`, `HealthMismatch`, `Degraded`.
- `configreloaded` only fires if the user reloads Hyprland; `Reconnect` only if the event socket drops.
- `HealthMismatch` comes from `check_health()`, which runs ONLY in the `Ok(None)` arm of `monitor_loop` (:2751-2758) — and `Ok(None)` means the 60 s socket read timed out with **zero** events (`next_event` sets `set_read_timeout(HEALTH_CHECK_INTERVAL)`; any event resets the wait). A busy Hyprland session emits events (focus, window titles) far more often than every 60 s → the health check is starved indefinitely → sustained leak with zero logs. Exactly the user's report.

**Fix (in `linux_hotkey_sink.rs` — see scope note in §4.6):** make the health check **time-based**, not starvation-based. Minimal change inside `monitor_loop`:

```rust
let mut last_health = std::time::Instant::now();
loop {
    // ... existing match on control.next_event()
    match control.next_event() {
        Ok(Some(line)) => {
            // ... existing handling ...
            // NEW: the event socket is alive; run the health check when its
            // interval elapsed regardless of event traffic, so a vanished
            // sink (including an adopted external) is re-ensured and a
            // failed re-ensure lands in the Blocked banner state instead of
            // leaking silently.
            if last_health.elapsed() >= HEALTH_CHECK_INTERVAL {
                last_health = std::time::Instant::now();
                manager.check_health();
            }
        }
        Ok(None) => { /* existing: reset last_health + check_health() */ }
        Err(()) => { /* existing disconnect handling; also reset last_health on reconnect */ }
    }
}
```

`Ok(None)` keeps its current behavior (it already ran at most once per 60 s of silence); the `Ok(Some(_))` arm now also enforces the interval. `check_health()` already does the right thing afterward: any non-Exact desired key (adopted external included — it lives in `state.desired`) triggers `reconcile_locked(HealthMismatch)`, which fails listeners closed, re-applies the missing sink as `Owned`, re-registers, and emits `Healthy` or `Blocked` (blocked bindings are visibly disabled via the `hotkey-safety-changed` banner). This satisfies B: if the sink for an active binding cannot be observed at any health check, the hotkey ends up Blocked/Recovering — never silently dead, never silently leaky.

Keep the adoption feature unchanged (option (i) "health-checked like owned ones and re-ensured when they vanish"): a vanished external is simply re-applied as `Owned` by the existing `Missing` branch — the user's manual protection bind is restored from Voxix's own runtime bind, never deleted user config. No ownership semantics change needed.

### 3.0.2 RC8 — mismatch leak between the exact sink and the evdev trigger (what the plan recommends)

The sink binds `SUPER, slash` exactly. voxix-keys fires on `Hotkey { modifiers: CMD, key: Slash }` (compound = either side). The compositor consumes only the exact `modmask 64 + slash` press. Mismatch cases:

- **Shift held (typing a question mark)**: keysym becomes `question`, modmask becomes `SUPER|SHIFT` → bind does not match → `/`-as-question leaks; dictation DOES fire (evdev saw `CMD_LEFT|SHIFT_LEFT + Slash` → `matches()` rejects extra SHIFT group → actually dictation does NOT fire; only the leak happens). So this case is: no trigger, key leaks — the pre-existing `shift+super+/` behavior, unchanged by this plan.
- **keyd remap changes the modifier bit** (e.g. `leftalt = leftcontrol` swaps alt/ctrl): the evdev listener sees different held modifiers than the physical press → trigger misses (RC7 diagnostic now logs this) while the compositor may or may not consume.
- **The inverse mismatch is the dangerous one**: compositor consumes (exact match) but voxix-keys rejects (e.g. keyd makes held look like `CMD_LEFT|CMD_RIGHT` while physically only left super was pressed — actually compound matches both, fine; but a keyd remap of the slash key itself would make evdev see a different key) → hotkey swallowed, no dictation. Rare; the RC7 diagnostic is the observability tool.

**Options evaluated (decision required before implementation of this subsection):**

| Option | Mechanism | Consequence | Verdict |
|---|---|---|---|
| A. `bindi = SUPER, slash` (ignore-mods consuming sink) | Sink consumes super+slash with ANY modifiers held | Also consumes `super+shift+slash` = user typing `?` with super held: the `?` never reaches the app. Fragments user intent; shift+super+/ is a common accidental chord | Rejected — it trades a narrow leak for a deterministic input-eating bug. Wiki facts: `i` = "Will ignore modifiers", so the bind fires regardless of what else is held |
| B. Runtime re-bind on modifier-state change | Re-apply sink only while exactly SUPER is held (watch modifier state, bind/unbind dynamically) | Needs a compositor round-trip per modifier edge; races with fast typing; hyprctl spawns on every modifier press/release; fragile and heavy | Rejected — too fragile, violates the "no synthetic compositor churn" spirit of the sink design |
| C. **Accept the exact-match gap; log loudly; guarantee sink liveness (RC9 fix)** | Keep the exact consuming bind; RC7's rate-limited mismatch diagnostic makes any trigger-side mismatch visible; RC9's time-based health check guarantees the sink exists | The narrow `shift+super+slash` keysym-shift leak remains (compositor behavior, cannot be closed without option A/B); a *missing* sink can no longer leak silently | **RECOMMENDED** — matches the fail-closed principle: everything controllable is guaranteed and visible; the residual gap is a documented compositor-matching semantic, not a silent dead/leaky hotkey |

**Recommendation: Option C.** Rationale: the wiki facts show consumption is exact-modmask+keysym by design; any "tolerant" consumption (A) must swallow chords the user typed intentionally, and dynamic re-binds (B) are fragile. C keeps the guarantee that matters ("the sink for an active binding exists and is verified, or the binding is visibly Blocked") and keeps the diagnosability that matters (mismatch logs). The user-visible behavior under C: `super+/` fires dictation and is consumed by the compositor whenever pressed exactly; with extra modifiers held, it is neither fired nor consumed (visible in logs via RC7 diagnostics on the trigger side). If the user's priority changes to "never leak `/` even with shift held", that is option A's trade — an explicit product decision, not a bug fix, and must go back to the user.

**Optional hardening within C (no behavior change):** the sink currently binds `SUPER, slash`. Keep as-is. Do NOT pair `bindi` with a voxix-keys modifier-group carve-out: a sink that ignores mods plus a listener that matches modifier-groups would make dictation fire on `ctrl+super+/` etc. while the user's terminal receives nothing — the worst of both worlds.

### 3.0.3 Cross-platform suppression matrix (fail-closed rule)

Rule (fail-closed, per `_PROGRESS.md`): **where the key-consumption guarantee cannot be made, the binding must end up visibly disabled (existing HotkeySafety banner / Blocked state), never silently leaky.** Current matrix and what the plan changes (this plan implements the Hyprland row and the GNOME flag; other rows are recorded for the orchestrator's roadmap):

| Platform / WM | Consumption mechanism | Consumes? | Where Voxix stands today | Plan action |
|---|---|---|---|---|
| **Hyprland (Wayland)** | Runtime `bind` (non-`n`) consumes exact modmask+keysym | Yes, exact only | Sink manager applies/verifies `exec /bin/true` binds | This plan (RC9 starvation fix; RC8 decision = Option C) |
| **X11 (any WM)** | `XGrabKey` establishes a passive grab; matching key events go to the grabbing client only | Yes | Tauri global-hotkey plugin uses XGrabKey on X11 | None needed (consumed). Note: XRecord-based listeners see grabbed keys too (kglobalaccel bug 489113) — irrelevant here since the app's trigger is XGrabKey |
| **KDE Plasma Wayland** | KWin integrates KGlobalAccel: the compositor dispatches registered shortcuts to the app | Yes (for apps registering via KGlobalAccel) | Voxix registers via the Tauri plugin → on KDE the plugin uses the KDE global-shortcut portal integration (KWin dispatches to the requesting window) | None (consumed). Verify at runtime that the portal path returns a real handle; if it silently no-ops, that platform needs the banner too |
| **GNOME Wayland** | **No per-app global shortcut API.** Mutter refuses key-grabbing by clients; the only path is the xdg-desktop-portal `GlobalShortcuts` interface, which requires a user consent dialog (`CreateSession` → `BindShortcuts` "presenting a dialog") and portal support (xdg-desktop-portal-gnome) | **No** (for silent, promptless registration) | Tauri plugin cannot consume on GNOME Wayland → a printable-key hotkey WILL leak while dictation fires (same two-observers situation as RC8) | **Fail closed: detect GNOME Wayland (or any Wayland compositor without a sink path) at registration time for printable-key bindings; refuse the registration and surface the HotkeySafety Blocked banner with an actionable message. Never register a leaky hotkey.** Implement as a compositor check in the same place the sink manager gates (`applies()` returns false today on GNOME → `register_shortcut_checked` falls to unchecked → leaky). Extend `applies()`-adjacent logic so printable bindings on Wayland-without-sink are BLOCKED, not registered |
| **sway / river / niri (Wayland)** | sway has `swaymsg` runtime binds; river/niri have their own IPC | Out of scope per brief | `build_linux_sink_info` already reports these as "cannot manage runtime binds; add the bind to its configuration" | Banner-only (matches the existing status_note); no runtime bind in this plan |
| **macOS** | `CGEventTap` with `kCGEventTapOptionDefault` is an active filter that may pass, modify, or **discard** events (Apple docs: "An active filter may pass an event through unmodified, modify an event, or discard an event") | Yes (voxix-keys uses the active-filter tap on macOS — `HotkeyManager::new_with_blocking`) | Already consuming | None. Note for tests: `new_with_blocking()` on macOS keeps native suppression; Linux refuses blocking mode by design |
| **Windows** | `RegisterHotKey` + `WM_HOTKEY`: the system dispatches the hotkey to the registering thread and it does not reach other apps as a normal keystroke | Yes | voxix-keys uses low-level keyboard hooks + blocking; the Tauri plugin uses RegisterHotKey | None |

The GNOME row is the one current **silent-leak** platform; it must become a visible Blocked state. Everything else already consumes.

---

## 4. Exact file list + changes

### 4.1 `core/crates/voxix-keys/src/manager.rs` (Step 1 — RC7 diagnostics)

No public API change. Add to `ManagerState`:

```rust
/// Rate-limit state for the modifier-mismatch diagnostic: (hotkey id, held
/// modifier bits) -> last logged instant.
mismatch_logged: HashMap<(HotkeyId, u32), std::time::Instant>,
```

In `process_event`, in the `is_key_down` branch, after the press scan produces no results, add: if `event.key.is_some()`, and any registered hotkey has `hotkey.key == event.key` but `!hotkey.modifiers.matches(event.modifiers)`, log once per `(hotkey id, event.modifiers.bits())` per 5 s:

```rust
eprintln!(
    "voxix-keys: '{}' pressed with held modifiers [{}] while hotkey requires [{}] — \
     modifier mismatch, hotkey suppressed (keyd remap? different layout?)",
    event.key.unwrap(), event.modifiers, hotkey.modifiers
);
```

`eprintln!` matches this crate's existing operational-warning style (`platform/linux/listener.rs:672-675` uses it; the crate has no `log` dependency and **Cargo.toml must not change**). Iterating `self.hotkeys` for the scan is fine (same map the press filter iterates). Rate-limit key uses `u32` bits, not `Modifiers`, to keep `HotkeyId` hashable — `Modifiers` is already `Hash`, either works; pick `(HotkeyId, u32)` and store `event.modifiers.bits()`.

Tests (append to the `manager_state` test module):

- `modifier_only_hotkey_ignores_extra_modifier` — register `{CMD}`-only; event `CMD_LEFT | SHIFT_LEFT` down → 0 events.
- `modifier_only_hotkey_no_refire_while_held` — register `{CMD}`-only; `CMD_LEFT` down → 1 event; same event again (repeat) → 0 events.
- `modifier_only_unregister_stops_matching` — register, fire, `manager.unregister`… at `ManagerState` level: remove from `state.hotkeys`, event again → 0 events. (Existing `modifier_only_hotkey*` tests already cover fire/release semantics; keep the new ones minimal and adjacent.)

### 4.2 `core/src/shortcut/voxix_keys.rs` (Step 2 — RC5)

`do_register`, lines 253-266: delete the `#[cfg(target_os = "linux")] if hotkey.key.is_none() { warn!(...); return Ok(()); }` block and replace with a comment + info log keeping the story straight:

```rust
// Modifier-only hotkeys are registered here on Linux: the manager matches
// them exactly (fires when exactly those modifiers go held, releases when
// the match breaks), and the evdev listener sees every real keyboard —
// including keyd's virtual device — regardless of Wayland/X11 focus. A
// key-less hotkey left behind by a binding change is removed by id in
// `do_unregister`/`do_register`'s self-heal, so it cannot keep matching
// every press of that modifier (the old stale-Super bug).
info!(
    "Registered modifier-only hotkey '{}' for '{}' (no key: fires while exactly these modifiers are held)",
    hotkey_string, binding_id
);
```

Place it right before the self-heal block (after parse, where the refusal used to be). Everything else in the file unchanged. The existing `debug!("Registered voxix-keys shortcut: ...")` stays.

### 4.3 `core/src/shortcut/rdev_backend.rs` (Step 3 — RC2)

`binding_to_modifier` (lines 178-187) → make `pub(crate)` and return loud, specific errors:

```rust
/// Extract the modifier name from a single-modifier binding.
///
/// Multi-modifier chords are NOT supported here: the rdev fallback only
/// tracks one modifier per binding. Chords are served by the voxix-keys
/// backend; reaching this function with a chord means voxix-keys was
/// unavailable, and the error must surface to the user (fail closed) —
/// never a silently dead binding.
pub(crate) fn binding_to_modifier(raw: &str) -> Result<String, String> {
    let part = raw.trim().to_lowercase();
    let tokens: Vec<&str> = part.split('+').map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
    match tokens.as_slice() {
        ["alt"] | ["option"] => Ok("alt".to_string()),
        ["ctrl"] | ["control"] => Ok("ctrl".to_string()),
        ["shift"] => Ok("shift".to_string()),
        ["super"] | ["meta"] | ["cmd"] | ["command"] | ["win"] | ["windows"] => {
            Ok("super".to_string())
        }
        [] => Err(format!("'{}' is not a recognized modifier", raw)),
        [_single] => Err(format!(
            "'{}' is not a recognized modifier (valid: alt, ctrl, shift, super)",
            raw
        )),
        _ => Err(format!(
            "'{}' needs the voxix-keys keyboard backend; the rdev fallback supports single modifiers only",
            raw
        )),
    }
}
```

(`[_single]` keeps the original message shape for unknown single tokens such as `"super+foo"` hitting rdev directly — that string is normally rejected earlier by `validate_shortcut`, so this is defense in depth.)

`register` (143-154) keeps its `?` propagation — the `Err` now reaches `backend_error` (sink path) / the legacy `register_shortcut` error path (mod.rs:423-431) / `resume_all` (after Step 4 promotes the swallow to `warn!`). Callback, `MODIFIER_NAMES`, held/fired logic (74-127) unchanged.

Tests (`#[cfg(all(test, target_os = "linux"))]` module at the bottom): `single_alt`, `alias_option`, `alias_super_family` (`meta`, `cmd`, `win`), `chord_ctrl_super_err` (assert the error mentions voxix-keys), `unknown_token_err`.

### 4.4 `core/src/shortcut/mod.rs` (Step 4 — RC-A routing, RC3, RC6, validation)

**(a) Routing in `register_shortcut_unchecked` (lines 209-213).** Replace the rdev return with:

```rust
// On Linux, modifier-only bindings are served by the voxix-keys manager
// when it is running: its evdev listener sees every real keyboard under
// native Wayland focus, where the rdev fallback (X11 XRecord via XWayland)
// is blind. rdev stays as the fallback for sessions without a voxix-keys
// state (X11 + Tauri implementation) or a dead manager thread.
#[cfg(target_os = "linux")]
if is_modifier_only(&binding.current_binding) {
    if let Some(state) = app.try_state::<voxix_keys::VoxixKeysState>() {
        if let Err(e) = state.register(binding) {
            warn!("voxix-keys registration of '{}' failed, falling back to rdev: {}", binding.current_binding, e);
            return rdev().register(binding);
        }
        return Ok(());
    }
    return rdev().register(binding);
}
```

**(b) Startup loop in `init_shortcuts` (lines 123-133).** Change `rdev().register(binding)` to `register_shortcut_checked(app, binding)` so modifier-only bindings go through the same routing + manager bookkeeping (for modifier-only, `ensure_locked` is a noop — `sink_spec == Ok(None)` — so no hyprctl traffic). This also removes the duplicate `rdev: registered binding ... as modifier 'alt'` INFO pair seen at startup (log lines 71-72): `register_checked` → `do_register` is idempotent by binding id (self-heal drop + re-register). Keep the `warn!` on error.

**(c) RC3 fix — corrective listener swap in `change_binding`'s sink path.** In the `Ok(ChangeOutcome::Complete) =>` arm (mod.rs:361-375), after the INFO log and **before** `settings.bindings.insert(...)`:

```rust
Ok(ChangeOutcome::Complete) => {
    log::info!(
        "shortcut binding '{}' changed to '{}'",
        id,
        updated.current_binding
    );
    // A sink-less -> sink-less change (modifier-only → modifier-only, or
    // key-only → key-only) is metadata-only inside the transaction: the
    // listener under the OLD binding keeps running and the new one is never
    // started. Swap the listener here so the new binding is actually live.
    if needs_listener_swap(&binding_to_modify.current_binding, &updated.current_binding) {
        if let Err(e) = unregister_shortcut(&app, binding_to_modify.clone()) {
            warn!(
                "change_binding: could not stop the previous listener for '{}': {}",
                id, e
            );
        }
        if let Err(e) = register_shortcut_checked(&app, &updated) {
            error!("change_binding: could not register the new listener for '{}': {}", id, e);
            restore_registration(&app, &binding_to_modify);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(format!("Failed to register shortcut: {}", e)),
            });
        }
    }
    settings.bindings.insert(id, updated.clone());
    // ... existing write_settings / reconcile_fallback / return success:true
```

New pure helper near `restore_registration`:

```rust
/// True when neither binding requires a Hyprland key sink but the raw
/// strings differ, so the transaction's "same effective key" fast path left
/// the old listener registered and never started the new one. The manager
/// already handles sink-backed keys; this covers exactly the no-sink pair.
fn needs_listener_swap(old_raw: &str, new_raw: &str) -> bool {
    if old_raw == new_raw {
        return false;
    }
    let old_no_sink = linux_hotkey_sink::sink_spec(old_raw)
        .map(|s| s.is_none())
        .unwrap_or(false);
    let new_no_sink = linux_hotkey_sink::sink_spec(new_raw)
        .map(|s| s.is_none())
        .unwrap_or(false);
    old_no_sink && new_no_sink
}
```

`unregister_shortcut` → `unregister_shortcut_unchecked` clears modifier-only leftovers by **binding id** in both backends (rdev `retain(|(id,_)| id != ...)` at rdev_backend.rs:157-166; voxix-keys `do_unregister` by id at voxix_keys.rs:293-307), so the stale `alt` listener dies with this call. `register_shortcut_checked` re-marks the id `active` and refreshes `raw_by_id` in the manager (linux_hotkey_sink.rs:1670-1698), which the `Complete` branch's `active.remove` had dropped — bookkeeping stays consistent without touching `linux_hotkey_sink.rs`.

**(d) Validation (lines 539-553).** Pass the app handle in and fail loudly when a modifier-only chord cannot be served on this session:

```rust
fn validate_shortcut_for_implementation(
    app: &AppHandle,
    raw: &str,
    implementation: KeyboardImplementation,
) -> Result<(), String> {
    // On Linux, modifier-only shortcuts are handled by the voxix-keys
    // manager when it is running, and by the rdev fallback otherwise. The
    // fallback supports single modifiers only: a chord without a running
    // voxix-keys state would be silently dead, so reject it visibly.
    #[cfg(target_os = "linux")]
    if is_modifier_only(raw) {
        if app.try_state::<voxix_keys::VoxixKeysState>().is_some() {
            return Ok(());
        }
        let tokens: Vec<&str> =
            raw.split('+').map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
        if tokens.len() > 1 {
            return Err(format!(
                "'{}' needs the voxix-keys keyboard backend; switch the keyboard \
                 implementation (or restart the app) to use multi-modifier shortcuts",
                raw
            ));
        }
        return Ok(());
    }
    match implementation { ... } // unchanged
}
```

Update both call sites (mod.rs:352 and mod.rs:410-411) to pass `&app`. Both call sites already run inside `change_binding`, which owns `app: AppHandle`. This function is private, not a `#[tauri::command]` — no Specta/UI contract change.

**(e) RC6 — promote swallowed errors.** mod.rs:496-499 (`suspend_all_shortcuts`) and mod.rs:528-530 (`resume_all_shortcuts`): `debug!` → `warn!`, keeping message text ("could not unregister/register '{}'").

**(f) Tests** — new `#[cfg(test)] mod tests` at the bottom of mod.rs:
- `is_modifier_only_chord_true` (`"ctrl+super"`, `"alt+shift"`), `is_modifier_only_key_false` (`"super+/"`, `"escape"`).
- `needs_listener_swap_cases`: `("alt","ctrl+super") → true`, `("ctrl+super","super+/") → false` (new needs a sink), `("f9","f10") → true`, `("alt+space","option+space") → false` (same canonical sink), `("alt","alt") → false`, `("super+/","ctrl+shift+space") → false`.

### 4.5 `core/src/shortcut/linux_hotkey_sink.rs` (Step 5 = RC9 monitor fix — REQUIRES orchestrator sign-off: the brief's file scope said "only for a one-line comment", but RC9 is a root cause that lives only here; the orchestrator's steer explicitly directs the plan to resolve RC9, so this plan requests scope for exactly this change and nothing else in the file)

**Change 1 (RC9, required for the leak fix):** time-based health check in `monitor_loop` (§3.0.1). One added `last_health: Instant` local, one `elapsed()` check + `check_health()` call in the `Ok(Some(_))` arm, reset `last_health` in `Ok(None)` and after reconnect handling. Comment style matches the file (sentence-case, explanatory). No signature changes; `HEALTH_CHECK_INTERVAL` (linux_hotkey_sink.rs:916) reused.

**Change 2 (optional one-liner):** above `same_effective_key` (~line 2067):

```rust
// (None, None) is metadata-only here; mod.rs `change_binding` performs the
// listener swap for differing raw strings via `needs_listener_swap`.
```

**Change 3 (optional, string fix):** `build_linux_sink_info`'s status_note at lines 2907-2910 still says "Modifier-only hotkeys are handled by rdev" — now inaccurate (voxix-keys handles them; rdev is fallback). Update the string to "Modifier-only hotkeys are handled by the keyboard listener backend; no key sink is needed." Flagged for orchestrator approval since it exceeds a one-line comment.

No other changes in this file: RC9's restore path already exists (`reconcile_locked` Missing branch → re-apply as `Owned` + re-register + Healthy/Blocked emission), and the fail-closed behavior after a failed re-ensure already exists (`blocked` set → Blocked payload).

---

## 5. Before/after behavior table

Semantics: "fires" = triggers transcribe when exactly the listed modifiers/keys are held (press), dispatches release on match break. Fire-on-exact-match is preserved everywhere; nothing is loosened.

| Binding | Linux-Wayland (Hyprland) + voxix_keys — BEFORE | Linux-Wayland + voxix_keys — AFTER | Linux-Wayland + tauri impl — AFTER | Linux X11 — AFTER | non-Linux — AFTER |
|---|---|---|---|---|---|
| `alt` (default) | Registered in rdev only; **dead under native Wayland focus** (XRecord sees no events), worked only when an X11/XWayland window had focus | Registered in voxix-keys manager; **fires everywhere** (evdev sees keyd virtual device + real keyboards). Transport change is intentional (this IS fix A); press/release semantics identical | No voxix state → rdev (unchanged from today) | No voxix state → rdev, works (X11 focus) — unchanged | Unchanged byte-for-byte (cfg(linux)-scoped edits only) |
| `super+/` | Registers in voxix-keys (has a key); sink adopted external; should fire — live non-firing needs the mismatch diagnostic (RC7) to see keyd-induced held-vs-required differences | Same registration path; + mismatch diagnostics make keyd interference visible; sink unchanged (external `/bin/true` adopted, never removed) | Tauri plugin handles it (unchanged) | Tauri plugin (unchanged) | Unchanged |
| `super+ctrl` / `ctrl+super` | **Dead**: transaction treats it as same-effective-key, listener never registered (RC3); old `alt` keeps firing (stale) | Registered in voxix-keys as `{CTRL\|CMD}`-only; fires when exactly ctrl+super held; stale old listener stopped by the corrective swap | Validation rejects **loudly** (no voxix state, chord) → toast; no silent dead binding | Same loud rejection → toast | Unchanged (Tauri impl rejects modifier-only with "Add a non-modifier key" hint in UI, unchanged) |
| `alt` → change to another modifier-only | New value dead, old value still fires (RC3), resume re-registers old disk value (RC4) | New value live, old value stopped (corrective swap); resume still re-registers old disk value transiently (ms-scale) until `change_binding` lands — accepted, see Risks | rdev single-modifier changes work; chord changes rejected loudly | Same | Unchanged |
| `super+/` (exact press: only Super held) | Registered in rdev (modifier-only routing gone wrong in old build) → dead under native Wayland focus | **Fires via voxix-keys AND is consumed by the sink** (exact modmask+keysym match, `non_consuming: false`, verified live). After the 07:49:05 re-registration this is the live behavior | Tauri plugin handles it (unchanged) | Tauri plugin (unchanged) | Unchanged |
| `super+/` with Shift held (typing `?`) | — | Compositor: bind does NOT match (modmask+keysym become `SUPER\|SHIFT` + `question`) → **`?` reaches the app as typed** (correct — user intent); voxix-keys: `matches()` rejects extra SHIFT group → dictation does NOT fire. No leak of `/` itself; the shifted keysym is deliberate typing. RC7 diagnostics log any trigger-side mismatch | Unchanged | Unchanged | Unchanged |
| `super+/` while the sink bind has been externally deleted | **Silent leak**: dictation fires (evdev) and `/` reaches the app; no logs (RC9 starvation) | Health check (now time-based, §3.0.1) detects Missing ≤60 s → fail-closed reconcile: listeners disabled → sink re-applied as `Owned` → re-registered → `Healthy` emitted. If re-ensure fails → `Blocked` banner (visibly disabled), never leaky | Tauri impl consumes via X11 grabs on X11; on Wayland+GNOME see §3.0.3 GNOME row → Blocked | N/A | N/A |
| `super+foo` (unknown token) | Rejected by `validate_shortcut` (`UnknownKey`) → `Err` → toast; never saved | Same (unchanged path; rdev-side defense in depth also errors loudly) | Same | Same | Same |

---

## 6. Implementation order (verbatim for the implementer)

1. **Baseline gates** (record outputs): `cd /home/xix3r/voxix/core/crates/voxix-keys && cargo test` (expect 77 + 6 doc, 0 fail); `cd /home/xix3r/voxix/core && cargo test -p voxix` (expect 277 lib + integration suites: 1, 13, 11, 16, 5 — 0 fail); `cargo check -p voxix` (18 lib warnings baseline — none new allowed); `cargo build -p voxix` success.
2. **`core/crates/voxix-keys/src/manager.rs`**: mismatch diagnostic + rate-limit state + 3 new tests (§4.1). Gate: `cd core/crates/voxix-keys && cargo test` → 80 unit + 6 doc, 0 fail.
3. **`core/src/shortcut/voxix_keys.rs`**: lift the refusal, add the info! log + comment (§4.2). Gate: `cd core && cargo check -p voxix` (no new warnings).
4. **`core/src/shortcut/rdev_backend.rs`**: `binding_to_modifier` rewrite + `pub(crate)` + tests (§4.3). Gate: `cargo test -p voxix` lib (new tests included).
5. **`core/src/shortcut/mod.rs`**: (a) routing, (b) startup loop, (c) RC3 corrective swap + `needs_listener_swap`, (d) validation signature + call sites, (e) debug!→warn!, (f) tests (§4.4). Do (c) and (d) in the same step — they share the loud-failure contract.
6. **`core/src/shortcut/linux_hotkey_sink.rs`** (only with explicit orchestrator sign-off — see §4.5 scope note): RC9 time-based health check in `monitor_loop` + optional one-liner + optional status_note string fix. Gate: `cargo test -p voxix` full suite; the sink manager's existing tests (FakeRegistrar harness, ~line 3030+) must stay green unchanged.
7. **Full gates**: `cargo test -p voxix-keys` (in crate dir) and `cd core && cargo test -p voxix` (≥277 lib, 0 fail), `cargo check -p voxix` (≤18 lib warnings, none new), `cargo build`. Run `cargo fmt --check` in both crate dirs (rustfmt gate per `_PROGRESS.md` Phase F).
8. **Do NOT** restart the running app (pids 3448619/3448700), do not write settings, do not touch `settings.rs`, `clipboard.rs`, `input.rs`, `ui/**`, `Cargo.toml`, `Cargo.lock`.
9. **GNOME fail-closed (§3.0.3 last row)** is a flagged follow-up, NOT in this implementer's scope: it requires extending the `applies()`/registration gating for printable bindings on Wayland compositors without a sink path. Record it as the next task; do not implement it here.

---

## 7. Verification

### Unit/integration gates (exact)

| Command (cwd) | Expected |
|---|---|
| `cd core/crates/voxix-keys && cargo test` | 77+3=**80** unit, 0 failed; 6 doc-tests |
| `cd core && cargo test -p voxix` | **277** lib (≥ baseline, 0 failed) + suites 1/13/11/16/5, 0 failed |
| `cd core && cargo check -p voxix` | 18 lib warnings (baseline), **0 new**; 0 errors |
| `cd core && cargo build -p voxix` | success |

Existing tests that must keep passing unchanged: `matches_rejects_extra_groups`, `modifier_only_hotkey`, `modifier_only_hotkey_not_released_by_unrelated_modifier`, `compound_modifier_only_hotkey_releases_on_partial_release`, `wrong_modifiers_dont_trigger`, all `parse_*` tests.

### Manual/live (deferred to the user or orchestrator — NO synthetic input permitted)

After the orchestrator rebuilds and restarts the app:

1. Log in as `RUST_LOG=info` shows: on startup, `Registered modifier-only hotkey ...` for the transcribe binding when it is modifier-only; the duplicate `rdev: registered binding ... as modifier 'alt'` pair is gone.
2. Settings → change Transcribe to `ctrl+super`: UI accepts, log shows `changed to 'ctrl+super'`, then pressing exactly Ctrl+Super starts transcription; pressing Alt does NOT (stale listener gone).
3. Change to `super+/`: sink log line `adopted as external` still appears; pressing exactly Super+/ fires **and the `/` does NOT reach the focused app** (the user's original complaint).
4. Leak-window regression check (RC9): `hyprctl keyword unbind SUPER,slash` (user-executed — the implementer must NOT run compositor commands), then wait ≤60 s: log must show the health-check mismatch → sink re-applied → `Healthy`; `/` must stop leaking. Then the reverse: while the app is running normally, confirm at least one `check_health` runs per 60 s even during active session use (monitor for the `hotkey sink monitor` logs) — the starvation fix is proven by this.
5. With keyd active, if a press doesn't fire, the log now contains the `voxix-keys: '...' pressed with held modifiers [...] while hotkey requires [...]` line — paste it into the follow-up.
6. Change to an unknown token via the capture UI is not reachable (UI filters), but `reset_binding`/config-edited garbage must produce the "Could not set shortcut" toast, not a saved dead binding.

### Not unit-testable (honest list)

- **Real key delivery**: whether evdev actually observes the user's keyd virtual device and modifier state on this machine; XRecord behavior under XWayland focus; Hyprland bind adoption live. These need the manual checklist above.
- **Actual suppression**: whether Hyprland consumed the `/` (manual checklist step 3/4) — compositor-side, no unit test possible.
- The rdev XRecord fallback's end-to-end behavior (needs a real X11/XWayland focus session).
- `change_binding`'s transaction + corrective swap end-to-end (needs `AppHandle`/settings store; covered only by the pure `needs_listener_swap` tests + code review).
- keyd remap interactions (e.g. whether Super arrives as `CMD_LEFT` or gets re-expressed) — that is exactly what the RC7 diagnostic exists to reveal at runtime.
- The RC9 fix's monitor behavior is testable only through the existing `FakeHyprctlControl`/timer harness if tests inject `next_event` sequences; a pure-unit test of "health check runs despite event traffic" would require refactoring `monitor_loop` for injectable time — NOT required by this plan; the existing sink-manager tests must simply stay green.

---

## 8. Risks

- **Global modifier-only firing**: a `super`-only or `ctrl+super`-only transcribe hotkey fires whenever exactly those modifiers are held — including when the user reaches for Hyprland's own Super binds (which then also consume the event before the app sees it on some paths). This is inherent to the user's chosen binding, not a defect; noted so nobody "fixes" it later.
- **RC4 transient**: between `stop_voxix_keys_recording`'s resume and `change_binding`'s commit (millisecond scale), the OLD binding is live. Fully closing the window requires the frontend to pass the recorded value to `stop` — a UI contract change, explicitly out of scope here. RC3's fix removes the *persistent* staleness, which is the actual bug.
- **keyd-induced mismatches remain suppressed by design** (exact matching is preserved; `super+x` must not fire on `ctrl+super+x`). The diagnostic makes them visible instead of loosening matching. **No `matches_rejects_extra_groups` carve-out is made** (§3.0.2 Option C rationale).
- **Residual exact-match leak (RC8, accepted)**: with extra modifiers held, Hyprland's bind does not match and the key passes through — this is compositor-matching semantics, not fixable without option A/B's worse trade-offs. The RC9 fix closes the only *sustained silent* leak (missing sink); the RC7 diagnostics make every trigger-side mismatch observable.
- **Scope deviation requested**: RC9 requires editing `linux_hotkey_sink.rs` beyond the original one-line-comment allowance. The orchestrator's steer directs the plan to resolve RC9 (external-adoption lifecycle), and the fix is one localized block in `monitor_loop`; the plan requests exactly this scope and nothing else. If the orchestrator declines, the leak window remains and must be reported as known-open.
- **Tauri-impl sessions lose silent (broken) chord support**: `ctrl+super` under the Tauri backend now fails with a visible message instead of saving a dead binding. That is the fail-closed contract (`_PROGRESS.md` Rules: visibly disabled, never silently dead). Full HotkeySafety-banner integration for modifier-only bindings is out of scope — the banner pipeline is sink/printable-specific (`sink_spec`), and wiring modifier-only into it would require more than the allowance in `linux_hotkey_sink.rs`. Visibility at change time = toast + `warn!`/`error!` logs; startup-time failure remains warn!-logged only. Flagged honestly as a residual gap.
- **`init_shortcuts` startup loop change**: switching it to `register_shortcut_checked` means the manager bookkeeping (`active`) now includes modifier-only bindings. `ensure_locked` is a noop for them (no hyprctl traffic), and reconcile paths skip ids without `bindings_by_id` entries, so no behavioral risk identified — but the implementer should eyeball `reconcile_active_shortcuts` id sets in tests.
- **GNOME Wayland remains a silent-leak platform until the follow-up in §6 step 9 lands**; this plan only records the matrix. Any user on GNOME Wayland with a printable hotkey keeps the current (leaky) behavior for now — flagged, not hidden.
- **The running app predates the fix**; nothing in this plan touches the live process. All live verification is deferred.
- **Log archaeology caveat**: the exact binary that produced the 04:36 snapshot log was rebuilt afterwards; the current-source trace reproduces the log exactly, but if the implementer observes a different sequence on a fresh build, stop and report rather than forcing the plan.

---

## 9. Sources

- rdev pinned fork, Linux listen backend (XRecord, not evdev): `Cargo.lock` pin `rustdesk-org/rdev@a90dbe1`; source: https://github.com/rustdesk-org/rdev/blob/a90dbe1172f8832f54c97c62e823c5a34af5fdfe/src/linux/listen.rs and its `Cargo.toml` (`unstable_grab`/evdev features commented out; `x11 = { features = ["xlib", "xrecord", "xinput"] }`)
- Hyprland binds — flags (`n` = "non-consuming … passed to the active window in addition to triggering the dispatcher", `i` = "Will ignore mods"), `bindr`, binding modkeys only: https://wiki.hypr.land/0.54.0/Configuring/Binds/ (flags table; `bindr = SUPER, SUPER_L, exec, …`; "Binding modkeys only … use the TARGET modmask and the r flag") and https://wiki.hypr.land/0.42.0/configuring/binds/ (classic flags list, same wording) and https://wiki.hypr.land/configuring/core/binds/ (Lua examples: `Super_L + Alt_L`, release binds)
- Hyprland modifier-only release bind quirk (fires after other SUPER binds; fixed in #15904): https://github.com/hyprwm/Hyprland/discussions/15837
- keyd virtual device / what listeners see: https://github.com/rvaiya/keyd (README: "while keyd is running, the output of this command will correspond to keyd's output. The original input events can be seen by first stopping keyd") and man page https://raw.githubusercontent.com/rvaiya/keyd/master/docs/keyd.scdoc
- keyd internals — EVIOCGRAB exclusive grab of physical keyboards + uinput virtual device: https://serabin1.github.io/blogs/how-keyd-works/
- macOS CGEventTap consumption semantics ("An active filter may pass an event through unmodified, modify an event, or discard an event" — `kCGEventTapOptionDefault` vs passive `listenOnly`): https://developer.apple.com/documentation/coregraphics/cgeventtapoptions
- Windows `RegisterHotKey` consumption (system-level hotkey dispatch to the registering thread, `WM_HOTKEY`): https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey
- X11 `XGrabKey` passive grab (matching key events delivered to the grabbing client): https://tronche.com/gui/x/xlib/input/XGrabKey.html
- KDE Wayland consumption — KGlobalAccel integrated into KWin; compositor dispatches registered shortcuts (key does not reach the focused app): https://blog.martin-graesslin.com/blog/2015/06/global-shortcut-handling-in-a-plasma-wayland-session/ and https://api.kde.org/kglobalaccel.html ("global accelerators that are independent of the focused window")
- XRecord can observe grabbed keys (context for why XRecord listeners differ from grabs): https://bugs.kde.org/489113
- GNOME Wayland — no per-app global shortcut API; only the xdg-desktop-portal `GlobalShortcuts` interface with a mandatory consent dialog (`BindShortcuts` "presenting a dialog"): https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html ; portal support status: https://discourse.gnome.org/t/how-do-you-enable-disable-global-shortcuts-in-gnome-48/29119
- Live Hyprland state (read-only, this session): `hyprctl binds -j` — the `SUPER, slash, exec, /bin/true` bind, `non_consuming: false`, `modmask: 64`
