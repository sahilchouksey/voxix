# PLAN — Cross-platform hotkey suppression, fail-closed gating, portal backend, and macOS hardening

Branch `dev`. Planner deliverable — **implementers execute batch by batch; nothing here is implemented yet.**
Supersedes/extends `_PLAN_hotkey_wayland.md` (2026-12-01, shipped in commits `329350d`/`b5e5c8e`/`d93b4da`); research authority is `_RESEARCH_hotkey_compat_matrix.md` (read in full; `[S#]` citations below refer to its source list).

Hard constraints carried over, still law:

- No `EVIOCGRAB`, no uinput injection into the **user's** session. Synthetic input is allowed **only** inside headless/nested test sessions (that is the entire point of the simulation harness, §8).
- Never kill or restart the user's running app (pids **1887656 / 1887731**). No settings writes. No git history operations, no resets.
- No compositor commands in the user's live Hyprland session by implementers. (One exception already spent by the planner, §2.3, applied + verified + reverted.)
- `settings.rs` schema: **no version bump** unless a batch truly requires it — this plan requires none (§4.4).
- `ui/bindings.ts` changes via Specta regeneration only.
- Fail-closed principle (`_PLAN_hotkey_wayland.md` §3.0.3): a printable-key binding that cannot be guaranteed-consumed is **visibly Blocked** (`hotkey-safety-changed` banner), never silently leaky, never silently dead.
- Batch boundaries leave the tree compiling, all tests green, and form one commit series each.

---

## 1. Scope table (user-approved decisions → batches)

| # | Decision | Batch | Primary files | Simulation |
|---|---|---|---|---|
| 1 | Hyprland sink binds by **keycode** (`code:N`) with `hyprctl version` probe; keysym fallback on the 0.56.x regression window | **A** | `linux_hotkey_sink.rs`, `voxix-keys/platform/linux/keycode.rs` | nested/headless Hyprland 0.51.1 (local) + VM 0.56.2/0.57.2; headless **sway AZERTY** proves layout-independence of the same code path shape |
| 2 | Fail-closed Blocked banner for printable bindings on GNOME Wayland (all versions), niri, river, labwc, wayfire, COSMIC, gamescope, Cinnamon-Wayland, KDE Wayland (until portal) | **A** | `linux_hotkey_sink.rs` (gate + line generators), `mod.rs`, `useHotkeySafety.ts`, `bindings.ts` | headless sway + nested GNOME: printable binding → Blocked event, trigger not registered, key types normally |
| 3 | Sway sink via `swaymsg` IPC behind the same apply/verify/health-check shape | **B** | new `sway_hotkey_sink.rs`, trait extraction in `linux_hotkey_sink.rs` | headless sway E2E: bind consumes `SUPER+slash` (uinput in headless session), reload-reconcile |
| 4 | GNOME/KDE GlobalShortcuts **portal** backend (ashpd), consent-dialog UX, pending/denied honesty | **C** | new `portal_backend.rs`, `Cargo.toml`, gate upgrade, `HotkeySafetyCode` variants | headless sway = portal-absent path (automated); nested KWin + xdp-kde with permission-store pre-grant = granted path; dialog flow = VM/manual |
| 5 | Paste messaging: GNOME → dotool/ydotoold guidance; KDE → kwtype; keep `Direct` default; honest WARN stays | **C** | `clipboard.rs` | headless sway + nested KWin paste-tool probes (`wtype`/`dotool`/`kwtype` into a focused terminal) |
| 6 | macOS: separate Accessibility vs Input Monitoring detection; F5 dual keycode (96/176) → one hotkey; Sequoia option-only chord guard | **C** | new `macos_permissions.rs`, `voxix-keys/platform/macos/{keycode,listener}.rs`, validation | **no mac on this machine** — compile-gated + unit-tested only; VM/bare-metal checklist recorded, not run |

Non-goals (recorded, not in any batch): Hyprland `hyprland_global_shortcuts_v1` portal replacement (anonymous compositor-owned trigger conflicts with user-chosen chords, matrix §3.3); river/labwc/wayfire *runtime* sinks (config-only upstream, banner + generated line is the terminal state); Windows IME chord testing; VM-host false-trigger suppression on macOS (matrix §8.2 item 7, feasibility unverified).

---

## 2. Ground truth established by the planner (2026-12-01, this session)

### 2.1 Repo facts (file:line verified against the current tree)

- `core/src/shortcut/linux_hotkey_sink.rs` (3874 L): `HyprlandControl` trait at :885 (`list_binds/bind/unbind/next_event`), `HyprctlControl` prod impl, `FakeControl`/`FakeRegistrar`/`FakeEmitter` test harness (:3110+), `ParsedBinding` (:247), `HyprlandBind` (:290, keysym form, `runtime_bind = "MODS, key, exec, /bin/true"`), `hyprland_key()` keysym map (:357), `sway_line` (:415) / `niri_line` (:438) config-line generators, `is_printable_key` (:776), `sink_spec` (:803), `SinkKey { modmask, key, mouse }` (:716 area), `HyprBind { modmask, key, mouse, non_consuming, dispatcher, arg }` (:615 — **no `keycode` field yet**), `classify_binds` (:669), `ensure_key_locked` (classify → adopt-external / apply-owned / conflict), `verify_applied_locked` (:1532, 10×100 ms bounded), `monitor_loop` with the RC9 time-based health check (:2728, `last_health` + interval in `Ok(Some(_))` arm — landed per `_PROGRESS.md` 2026-12-01), 14 sink tests, `build_linux_sink_info` (:2885) with `sway|niri` banner-only branch (:2929-2947).
- `core/src/shortcut/mod.rs` (1400 L): `register_shortcut_checked`/`unregister_shortcut_checked` delegate to `sink_manager()` (:96-124); `register_shortcut_unchecked` Linux modifier-only routing (:218-235); `change_binding` transaction arm with `needs_listener_swap` (:361-417, :514-527); `validate_shortcut_for_implementation(&AppHandle, raw, impl)` (:605-636); `suspend/resume_all_shortcuts` with `warn!` promotion; `is_modifier_only` (:46).
- `core/src/settings.rs`: `ShortcutBinding { id, name, description, default_binding, current_binding }` (:81-87) — **only the raw string** (`"super+/"`) is stored; no evdev code anywhere. `CURRENT_SETTINGS_SCHEMA_VERSION = 2` (:501). Frozen v0.9 store fixture test (:1270+) pins strict parsing — any `ShortcutBinding` shape change breaks it; this plan makes none.
- `core/crates/voxix-keys/`: `Hotkey { modifiers, key: Option<Key> }` (`types/hotkey.rs:25`); `Key` enum (`types/key.rs:12`) includes `Slash`, `Dictation` (macOS-only doc, :150-163); Linux `keycode.rs` maps evdev→Key only (`key_code_to_key`, `KEY_SLASH => Slash` at :112 — **no reverse map exists**); Linux manager matching is exact (extra-modifier rejection pinned by `matches_rejects_extra_groups`).
- `core/src/utils.rs`: `is_wayland`, `is_gnome_wayland`, `is_kde_wayland`, `virtual_keyboard_protocol_available()` (:152), `ENV_TEST_LOCK` + save/restore helpers for env-mutating tests (:160-195) — the pattern every new env-sensitive test must follow.
- `core/src/clipboard.rs`: chord chain wtype → dotool → ydotool (`try_send_key_combo_linux` :327+), Direct chain kwtype (KDE) → wtype → dotool → ydotool (:418+), honest `log::warn!` on KDE/GNOME Wayland without a chord tool (:352-358).
- UI: `ui/voxix/useHotkeySafety.ts` (local view types; the `code` union must be extended when `HotkeySafetyCode` grows), `HotkeySafetyBanner.tsx` (renders `error.message` verbatim; `healthy` clears), i18n keys `voxix.hotkeySafety.{disabledTitle,retryHint,dismiss}` — **no per-code i18n needed** because backend messages are user-facing English already.
- `core/src/lib.rs`: manager constructed at :432 (`HotkeySinkManager::<Wry>::new`), shutdown at exit (:1247), commands/specta registration :852-854/:945.
- App identifier: `dev.xix3r.voxix` (`core/tauri.conf.json:6`) — the portal app-id (§6).
- Baselines (measured): `cargo test -p voxix` = **285 lib** + 1/13/11/16/5 integration, 0 failed; `voxix-keys` = **80 unit + 6 doc**; `cargo check -p voxix` = **18 lib warnings** (none new allowed); machine: Debian 13, cargo 1.100.0, Hyprland **0.51.1**, `wtype` present; sway/kwin_wayland/cage/Xvfb/dotool/ydotool **not installed** (test-env agent installs or the plan's sims are adjusted, §8); user is in the `input` group, `/dev/uinput` exists.

### 2.2 Hyprland `code:` regression — exact mechanics (citations)

- omarchy #12711 (Hyprland 0.56.2, Lua binds `SUPER + code:10..19`): binds register with `key: ""`, `keycode: 0` display, never fire / cascade-fire; reproducible on two machines. https://github.com/omacom/omarchy/issues/12711
- The rigorous mechanism comment (same issue): Hyprland v0.56.2 stores Lua `code:N` as the pair `(XKB_KEY_NoSymbol, N)` (`LuaBindingsToplevel.cpp:99`), and the matcher skips a single-key bind only when **both** keysym and keycode differ (`KeybindManager.cpp:691`) — so keyless (`NoSymbol`) events match *every* `code:` bind with the same modmask, while real presses still match their own keycode. The `key: ""` display is therefore not proof of parse failure, but the cascade + never-fire reports make 0.56.x unsafe to bind by code.
- Upstream status: omarchy #9335 still **OPEN**; no "code: fix" in the 0.57.0/0.57.1/0.57.2 release notes (their keybind fixes are chord-shadowing #16470, subchord release binds #15904, mouse shadowing #16788, remapped-modifier resolution #16820). Releases: 0.56.0 (2026-07-20), 0.56.1, 0.56.2 (2026-08-05), 0.57.0 (2026-10-28), 0.57.1, 0.57.2 (2026-11-09) — https://api.github.com/repos/hyprwm/Hyprland/releases
- **Keycode convention: `code:N` is the XKB keycode = evdev code + 8.** Primary source, Hyprland v0.56.2 `KeybindManager.cpp:367`: `const auto KEYCODE = e.keycode + 8; // Because to xkbcommon it's +8 from libinput`, matched against the bind's stored `keycode` (which `code:N` populated directly, `LuaBindingsToplevel.cpp:106`: `keysyms.emplace_back(XKB_KEY_NoSymbol, xkb_keycode_t{*res})`). omarchy's `code:10..19` for SUPER+1..0 confirms (KEY_1 evdev=2 → xkb=10). sway/i3 `bindcode` uses the same xkb convention (xmodmap-reported keycodes; https://i3wm.org/docs/userguide.html , sway wiki shortcut handling [S96]).
- Verified live on **this machine (0.51.1)** by the planner: `hyprctl keyword bind "SUPER, code:53, exec, /bin/true"` → `ok`; `hyprctl binds -j` reports `{"key": "", "keycode": 53, "modmask": 64, "non_consuming": false, "dispatcher": "exec", "arg": "/bin/true"}`; `hyprctl keyword unbind "SUPER, code:53"` → removed, the pre-existing `SUPER, slash, exec, /bin/true` sink verified intact afterwards. **Conclusion: the non-Lua (`hyprctl keyword bind`) path resolves `code:N` correctly on 0.51.1 and reports the keycode in binds JSON.** (Probe done and reverted; implementers must not repeat it in the live session — nested/headless only.)

### 2.3 Portal / ashpd facts

- **ashpd 0.14.3** (crates.io, published 2026-11-21, rust_version 1.89 ≤ our 1.100, MIT): `default = ["tokio"]` (zbus/tokio — matches the existing tokio stack), `global_shortcuts` is a free feature inside `frontend`. API verified at docs.rs/ashpd/0.14.3: `GlobalShortcuts::{new, with_connection, version, create_session, bind_shortcuts, list_shortcuts, configure_shortcuts, receive_activated, receive_deactivated, receive_shortcuts_changed}`; `NewShortcut::new(id, description).preferred_trigger(Option<&str>)`; `Shortcut::{id, description, trigger_description}`; `Session<'a, GlobalShortcuts>`. https://crates.io/crates/ashpd , https://docs.rs/ashpd/0.14.3/ashpd/desktop/global_shortcuts/
- **Reference implementation**: global-hotkey PR #172 (branch `0-don/global-hotkey:unified-wayland`, open/unmerged): `GlobalShortcuts::new().await → create_session() → receive_activated/receive_deactivated stream on a tokio task → bind_shortcuts(&session, &[NewShortcut…], None)` with the response **deliberately ignored** because of the GNOME 48 BindShortcuts error bug (https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/issues/177, fixed GNOME 49); `preferred_trigger` encoded `LOGO+F13`-style, **omitted for layout-dependent (shifted) combos** because the portal trigger spec is keysym-based and a literal `CTRL+SHIFT+8` can never fire on most layouts; portal-restart recovery = close old session (error-tolerant) + `create_session` + rebind; `Outcome::Unavailable` → auto X11 fallback. https://github.com/tauri-apps/global-hotkey/pull/172
- Consent persistence: denial/dismissal persists in the portal permission store; later binds fail silently; reset via `flatpak permission-reset <app-id>` [S33]. Pending vs denied is **not distinguishable** through the portal API [S84]/[S85] — the UI must say "awaiting approval", not claim failure.
- GNOME keys portal shortcuts by app-id (deviation from spec) [S28]; app-id resolution via `Registry.Register` needs portal ≥1.20 [S82]. GNOME 48+ ships the impl [S25][S29]; xdp-wlr (sway) has none [S86]; xdp-cosmic none [S56][S57]; niri conflicting reports — runtime-probe, don't hardcode [S47][S48][S49].
- **Design consequence (important)**: VoxiX's trigger stays **evdev (voxix-keys)** on Wayland; the portal is a **suppression + legitimacy** layer only. The kernel-level evdev listener sees the key regardless of compositor consumption, so dictation firing does not depend on the portal at all; the portal stops the focused app from receiving the printable key (gnome-shell Grab/UngrabAccelerator [S27][S28][S29]). This avoids re-encoding every chord into portal trigger strings and keeps recording UX untouched. Portal `Activated`/`Deactivated` events are used for liveness/diagnostics, not as a second trigger path (double-fire guard: they are logged, never dispatched).

### 2.4 sway facts

- `bindsym`/`bindcode` usable **at runtime** through `swaymsg` ("expected to be used with bindsym or at runtime through swaymsg(1)") [S44][S45]; keysym binds are layout-dependent (sway #2999/#8275), `bindcode`/`bindsym --to-code` are the layout-independent forms [S46][S96]; `--no-warn` suppresses the overwrite warning on re-apply. **No `binds -j` equivalent** — sway exposes binding *modes* and config text, not applied runtime binds; verification is reply-status based and the health check re-applies idempotently [S86 research §8.4]. Runtime binds vanish on `reload` — same reconcile trade as Hyprland.
- Implementer-verify (in headless sway, never assume): exact i3-IPC message-type constants (`RUN_COMMAND`, `GET_VERSION`, `SUBSCRIBE`, event types) from sway's `ipc.h`/`ipc-json.h`; that `unbindcode`/`unbindsym` exist and remove runtime binds; that `bindcode --no-warn <mods>+<xkbcode>` accepts `Mod4+61`-style args; that `SUBSCRIBE ["reload","exit"]` delivers `reload` events.

### 2.5 macOS facts

- Accessibility (tap creation) and Input Monitoring (`kTCCServiceListenEvent`, KeyDown/KeyUp delivery) are **separable grants**; with only Accessibility the tap succeeds and delivers only `flagsChanged` — silent dead shortcut (VoiceInk #735 [S2]; `IOHIDCheckAccess` distinction [S3]). Paste (`CGEventPost`/enigo) needs Accessibility and **fails silently** without it [S6].
- F5 duality: function-row F5 emits keycode **96 (0x60)** in standard mode and **176 (0xB0)** in media mode ("Use F1… as standard function keys") [S8]. In this repo `keycodes::F5 = 0x60 → Key::F5` and `keycodes::DICTATION = 0xB0 → Key::Dictation` (`platform/macos/keycode.rs:100,129,175,242`) — an F5 hotkey today misses media-mode presses entirely.
- Sequoia 15.0 banned option-only/shift-only custom chords in sandboxed apps; reverted 15.2 [S9]. Affected range: macOS 15.0–15.1.
- `tauri-plugin-macos-permissions` 2.3.0 exposes **microphone** checks only (used at `actions.rs:72,820`) — no Input Monitoring API. The hardening needs its own FFI (AXIsProcessTrustedWithOptions / IOHIDCheckAccess), compile-gated `#[cfg(target_os = "macos")]`, unit-tested where pure. **No mac machine available: ship compile-gated + unit-tested; live checklist recorded (§8, VM row), explicitly not verified.**

---

## 3. Architecture invariants for all batches

1. **The trigger is never the sink's problem.** evdev (voxix-keys) triggers everywhere on Linux; sinks/portals/grabs only decide whether the focused app also receives the key. No batch moves trigger responsibility to a compositor API.
2. **One decision point.** Every printable binding on Linux passes through `register_shortcut_checked` → a pure support-classification function (§4.2) → exactly one of: Hyprland sink manager (A), sway sink manager (B), portal suppression (C), or Blocked banner with a generated config line (A, terminal for config-only compositors). Modifier-only and non-printable bindings never enter this pipeline (unchanged).
3. **Ownership semantics unchanged** for Hyprland: adopt-external / apply-owned / never-remove-foreign / reload-invalidate / health-reconcile — the Batch B trait extraction moves code, not semantics (all 14 existing sink tests must stay green with only their construction line edited).
4. **Errors are typed at the edge.** Sink/portal/gate failures become `HotkeySafetyError` (code + binding_id + binding + compositor + message + retryable) → `HotkeySafetyChanged` event → banner. Command-path failures stay `Result<_, String>` with the same message text. Log style: `info!` for successful lifecycle transitions, `warn!` for recoverable degradation, `error!` for registration failures (matches `mod.rs`/sink file conventions).
5. **No synthetic input outside test sessions; no EVIOCGRAB anywhere.** Simulation harnesses (§8) inject uinput events only into headless/nested compositors they spawn themselves.

---

## 4. BATCH A — Hyprland bindcode (version-probed) + fail-closed gating everywhere

### 4.1 Version probe and bind-mode matrix

`hyprctl version` first line on this machine: `Hyprland 0.51.1 built from branch …` — parse the first `(\d+)\.(\d+)(?:\.(\d+))?` match.

```rust
// linux_hotkey_sink.rs
/// Parsed Hyprland version triple (major, minor, patch). 0 when unparsable.
pub(crate) type HyprlandVersion = (u32, u32, u32);

fn parse_hyprland_version(first_line: &str) -> HyprlandVersion;          // pure, unit-tested
/// The bind-form regression window for `code:N` binds (omarchy #12711 /
/// #9335): keysym binds are the only safe form there. Conservative even
/// though the #9335 matcher analysis says real presses match their own
/// keycode — the keyless-cascade + never-fire reports make keysym strictly
/// safer, and no upstream fix is released as of 0.57.2 (§2.2).
fn sink_bind_mode(version: HyprlandVersion) -> SinkBindMode;             // pure, unit-tested

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SinkBindMode {
    /// `code:N` (xkb keycode = evdev + 8) — layout-independent.
    Code,
    /// First-layout keysym — current behavior, layout-dependent.
    Keysym,
}
// Matrix (unit-tested with real release versions):
//   (0,56,0)..=(0,56,u32::MAX)  -> Keysym   (regression window 0.56.0-0.56.2)
//   (0,57,0)..                  -> Code     (post-refactor line; verified shape in VM)
//   (0,51,1) and everything < (0,56,0) -> Code (verified live on 0.51.1, §2.2)
//   unparsable (0,0,0)          -> Keysym   (fail toward today's behavior + warn!)
```

Probe placement: add to the `HyprlandControl` trait

```rust
/// `hyprctl version`, parsed. `Err(ControlError::…)` when hyprctl is missing
/// or the output is unparsable.
fn version(&self) -> Result<HyprlandVersion, ControlError>;
```

`HyprctlControl` implements it (one process spawn, result cached in a `OnceLock` inside `HyprctlControl` — version is immutable per session). `FakeControl` gains a `version: HyprlandVersion` field + setter; existing tests default it to `(0,51,1)` so every existing scenario exercises the Code path with unchanged expectations. `ensure_key_locked` picks `SinkBindMode` from the cached probe before constructing the `SinkSpec`; a probe error logs `warn!` once and falls back to Keysym for the session (logged, not a banner — binding stays registered as today).

### 4.2 Keycode plumbing (no settings-schema change)

The raw binding string (`"super+/"`) is already the single source of truth; keycode binds are **derived at sink time**:

```rust
// core/crates/voxix-keys/src/platform/linux/keycode.rs
/// Reverse of [`key_code_to_key`]: the evdev keycode for a logical key.
/// Only keys with a stable physical position are mapped (letters, digits,
/// F1-F24, and the punctuation set the sink supports); media/jis/mouse keys
/// return None and callers fall back to keysym binds.
pub fn key_to_key_code(key: Key) -> Option<u32>;   // pure + round-trip tests
```

Unit tests: round-trip `key_to_key_code(k).and_then(key_code_to_key) == Some(k)` for every mapped key; spot anchors `Slash → 53` (`KeyCode::KEY_SLASH.0`), `A → 30`, `F13 → 183`.

In `linux_hotkey_sink.rs`:

```rust
/// XKB keycode convention: xkb = evdev + 8 (Hyprland KeybindManager.cpp:367,
/// i3/sway bindcode convention). Pure, unit-tested.
pub(crate) fn xkb_code(evdev_code: u32) -> u32 { evdev_code + 8 }

pub(crate) struct SinkKey { pub modmask: u16, pub key: String,
                            pub keycode: u32, pub mouse: bool }   // keycode: 0 = keysym-form identity

// HyprBind gains:  #[serde(default)] keycode: u32,
// bind_matches(bind, key) becomes:
//   modmask && mouse equal, AND
//   ( key.keycode != 0  ->  bind.keycode == key.keycode )        // code-form identity
//   ( key.keycode == 0  ->  bind.keycode == 0 && bind.key == key.key )  // keysym-form identity
```

Conflict classification must also catch the **cross-representation same-key bind** (user's manual keysym bind on the same physical key as our code bind, or vice versa). Extend `classify_binds` with a pure resolver:

```rust
/// True when a foreign bind's keysym name resolves (through our static
/// evdev table, US level-1 convention) to the same physical key as `key`.
/// Deliberately conservative: matching MORE conflicts is fail-safe; a miss
/// would let a same-key foreign bind double-fire alongside our sink.
fn keysym_resolves_to_keycode(bind_key: &str, keycode: u32) -> bool;   // pure, unit-tested
```

Same-key match = modmask+mouse equal AND (`bind_matches` OR `keysym_resolves_to_keycode(bind.key, key.keycode)` OR mirror case for keysym-form `SinkKey`s). On AZERTY the user's dead `bind SUPER, slash` (level-2 keysym) does **not** collide with our `code:61` — correct, because that bind can never fire there (omarchy #8603). On US layouts it does collide → classified Conflict → Voxix never shadows a user bind. Behavior promise preserved.

`SinkSpec` gains the mode-selected wire strings:

```rust
pub(crate) struct SinkSpec {
    pub key: SinkKey,
    pub display: String,
    /// Bind argument for the session's probed mode, e.g.
    /// "SUPER, code:61, exec, /bin/true" (Code) or "SUPER, slash, exec, /bin/true" (Keysym).
    pub runtime_bind: String,
    /// Matching unbind argument, e.g. "SUPER, code:61" or "SUPER, slash".
    pub unbind_arg: String,
    /// The mode this spec was generated for (drives verification expectations).
    pub mode: SinkBindMode,
}
```

`sink_spec(raw)` keeps its signature and no-op semantics (unchanged callers: `needs_listener_swap`, `fill_hyprland_sink_info`, `ensure_locked`) but now resolves `Key::from_str(parsed.key)` → `key_to_key_code` → `xkb_code`; when the key has no stable code (`None`) it emits the Keysym form and logs nothing (behavior identical to today for those keys). `HyprlandBind::from_parsed` gains a `mode` parameter producing both string forms (pure helpers `hyprland_code_bind_arg` / `hyprland_keysym_bind_arg`, unit-tested against fixture strings like `"SUPER, code:61, exec, /bin/true"`).

`verify_applied_locked` needs no structural change (`classify_binds`/`bind_matches` now understand keycode binds) but **must assert the exact mode**: in Code mode a verified bind must have `bind.keycode == expected && bind.key.is_empty()`; if a 0.57.x build reports code binds with a non-empty `key` field, the equality check is on `keycode` and `key` is asserted only to not belong to a *different* keysym (serde stays tolerant: `#[serde(default)]` absorbs field-shape drift; re-verify binds JSON shape on a 0.57 VM per §8). One **single** fallback retry, explicitly bounded: if Code-mode apply verifies as `VerificationFailed` (bind never observed), retry once with the Keysym spec and record *that* spec in `DesiredSink` (so unbind/remove use the applied form); a second failure is the normal `Blocked` path. No other retry loops.

`fill_hyprland_sink_info` / `config_line` additionally exposes the alternative form for the debug UI (`bind = SUPER, code:61 … (layout-independent)` note when mode == Code).

### 4.3 Fail-closed gate (the banner-everywhere change)

New pure decision function in `linux_hotkey_sink.rs`:

```rust
/// What Voxix can promise for a printable-key binding in this session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SinkSupport {
    /// Hyprland sink manager owns consumption.
    HyprlandSink,
    /// sway IPC sink (Batch B; behaves as Blocked-with-hint until B lands).
    SwaySink,
    /// GlobalShortcuts portal available-or-plausible (Batch C; behaves as
    /// Blocked-pending until C lands).
    Portal,
    /// No consumption path. The binding must be Blocked with the generated
    /// config line as the actionable hint.
    BlockedNoSink,
}

/// Pure classification: session + compositor + (future) portal probe result.
/// X11 sessions and non-Linux are never gated here (native grabs consume).
pub(crate) fn classify_sink_support(
    session: &str, compositor: &str, wayland: bool,
) -> SinkSupport;
```

Decision table (unit-tested exhaustively):

| session | compositor | → support |
|---|---|---|
| wayland | hyprland | `HyprlandSink` |
| wayland | sway | `SwaySink` (Blocked-with-hint until Batch B lands — gate calls it out with `sway_line`) |
| wayland | gnome / kde | `Portal` (Blocked-pending message until Batch C; KDE X11 unaffected) |
| wayland | niri / river / labwc / wayfire / cosmic / gamescope / cinnamon / other / unknown | `BlockedNoSink` |
| x11 / unknown-session | * | allowed through untouched (existing behavior: XGrabKey consumes; unknown-session already yields the honest `status_note`) |

Gating wiring in `core/src/shortcut/mod.rs`:

```rust
/// Emits a Blocked `hotkey-safety-changed` for a binding that cannot be made
/// safe on this session, and returns the error for the caller's command
/// surface. `hint` carries the generated compositor config line, if any.
#[cfg(target_os = "linux")]
fn block_unsafe_printable(
    app: &AppHandle, binding_id: &str, raw: &str, compositor: &str,
    code: HotkeySafetyCode, message: String, retryable: bool,
    hint: Option<String>,
) -> String;
```

`register_shortcut_checked` (mod.rs:96-107) becomes: resolve `sink_manager()`; if `None` **and** Linux **and** Wayland **and** `sink_spec(raw)` is printable → classify; `HyprlandSink`/`SwaySink`/`Portal` before their batch lands behave exactly as `BlockedNoSink` for banner purposes **except** they log `info!` naming the coming mechanism; then emit the Blocked event + return `Err(message)` so every existing call site (init_shortcuts bulk loop, tauri_impl::init_shortcuts, resume_all, change_binding) fails closed through code it already has. The banner event uses the existing `SAFETY_EVENT` wire name via a small emit helper colocated with the gate (manager stays Hyprland-only; no manager is instantiated on non-Hyprland compositors).

Messages (English, release-visible, matching existing tone):

- GNOME Wayland (< C): *"Voxix can't consume 'super+/' on GNOME Wayland yet — the key would reach the focused app. Portal registration support is coming; until then pick a modifier-only shortcut (e.g. `alt`), or add the GNOME custom shortcut manually."* `retryable: false`.
- KDE Wayland (< C): analogous, mentioning KGlobalAccel/portal and that XWayland targets still work.
- niri/river/labwc/wayfire/COSMIC/gamescope/Cinnamon/other: *"Voxix can't consume 'super+/' on this Wayland compositor. The key would reach the focused app. Either pick a modifier-only shortcut, or add this bind to the compositor config to consume it: `bindcode Mod4+61 exec /bin/true`"* (hint = the right generator per compositor, §4.4). `retryable: false`.
- gamescope additionally notes Steam owns Steam+X chords [S60][S61].

`HotkeySafetyCode` gains **one** variant in Batch A:

```rust
/// Printable-key binding on a Wayland compositor with no consumption path.
UnsupportedSession,
```

`compositor` field of `HotkeySafetyError` is populated with the detected name (no longer hardcoded `"hyprland"` for gate emissions — the field already exists and is displayed by the frontend).

Suspend/resume must respect the gate: `resume_all_shortcuts` routes through `register_shortcut_checked` only where the manager is absent; extend the manager-absent branch to call the same gate (a blocked binding resumes as Blocked + `warn!`, not as a leaky listener). `change_binding`'s manager-absent path already validates then registers via `register_shortcut` — switch that call to `register_shortcut_checked` so the gate covers changes too (single-line change; on Hyprland the manager path is taken instead, behavior unchanged).

### 4.4 Config-line generators for the remaining compositors

Extend the existing generator family (all pure + unit-tested, keysym AND code variants where the compositor supports codes):

```rust
fn river_line(parsed: &ParsedBinding) -> Option<String>;   // "riverctl map normal Mod4+Shift Slash spawn /bin/true"-style [S53]
fn labwc_line(parsed: &ParsedBinding) -> Option<String>;   // <keybind key="W-s-slash"><action name="Execute" command="/bin/true"/></keybind> [S55]
fn wayfire_line(parsed: &ParsedBinding) -> Option<String>; // [binding] command=/bin/true binding=super+slash
```

`build_linux_sink_info`'s Wayland `sway|niri` branch becomes a per-compositor match over the generator family (sway stays banner-only until Batch B, then flips). xkb keycode (`+8`) is used in the sway hint line; river uses keysym names (riverctl has no bindcode today [S53][S54] — note the layout caveat in the hint).

### 4.5 UI surface (Batch A)

- `ui/voxix/useHotkeySafety.ts`: extend the `code` union with `"unsupported_session"`. No other UI change — the banner renders `error.message` verbatim and `compositor` is already carried.
- `ui/bindings.ts`: regenerate via the project's Specta flow (new enum variant only).
- No new i18n keys (backend messages are the user-facing text; title/dismiss unchanged).

### 4.6 Batch A tests

`linux_hotkey_sink.rs` (new, alongside the existing 14):

1. `parse_hyprland_version_fixtures` — real first lines: `Hyprland 0.51.1 built from branch…`, `Hyprland, version 0.57.2` (defensive: both shapes), garbage → `(0,0,0)`.
2. `sink_bind_mode_matrix` — the §4.1 table, including the 0.56 window and unparsable → Keysym.
3. `xkb_code_offset` — `xkb_code(53) == 61`, `xkb_code(2) == 10` (omarchy anchor).
4. `code_bind_args_fixtures` — `"super+/"` → Code arg `SUPER, code:61, exec, /bin/true`, unbind `SUPER, code:61`; Keysym arg unchanged from today's strings.
5. `bind_matches_code_and_keysym_forms` — HyprBind fixtures (both the 0.51.1 `key:""` shape and tolerant shapes) classify Exact/Conflict correctly; user's keysym bind on same physical key ⇒ Conflict; AZERTY-style level-2 keysym bind ⇒ not a conflict.
6. `ensure_code_mode_adopt_apply_conflict` — FakeControl-driven: adopt-existing code bind as External; apply missing code bind (asserts `bind` called with `code:61` string, verify sees `keycode:61` fixture) as Owned; foreign keysym same-key ⇒ Conflict with actionable message.
7. `code_verify_failure_retries_keysym_once` — Code apply verifies Missing once → Keysym spec retried, recorded in DesiredSink, unbind uses Keysym arg; second failure ⇒ `VerificationFailed` Blocked.
8. `version_probe_error_falls_back_to_keysym` — `FakeControl.version()` errors ⇒ Keysym mode + one `warn!`.
9. `classify_sink_support_table` — the §4.3 decision table exhaustively (pure).
10. `gate_blocks_printable_on_banner_compositors` — manager-absent path: gate emits Blocked event (FakeEmitter-style recorder) and returns Err; modifier-only and non-printable pass through; X11 passes through.
11. `river_labwc_wayfire_lines` — generator fixtures incl. the modifiers-only and unmappable-key `None` cases.

`mod.rs` tests: gate routing (`register_shortcut_checked` on env-mutated GNOME-Wayland env, under `ENV_TEST_LOCK` + save/restore per `utils.rs` pattern) blocks printable, allows modifier-only.

`voxix-keys`: `key_to_key_code` round-trip + anchors.

### 4.7 Batch A gates

`cargo test -p voxix` ≥ 285 + new (0 failed); `voxix-keys` ≥ 80 + new (0 failed); `cargo check -p voxix` = 18 warnings baseline (0 new); `cargo build -p voxix`; `rustfmt --check` on touched files; `bun run lint` + `bunx tsc --noEmit` (two-file UI touch); bindings regen compiles. Commit series: probe+bindcode (commits 1-2), gate+banner (commit 3), UI/types (commit 4).

### 4.8 Batch A risks

- **0.57.x binds-JSON shape drift** for code binds (CKey refactor landed 0.57.0). Mitigation: serde `#[serde(default)]`, verification keyed on `keycode`, VM re-verification in §8 before the Code-mode default is enabled for ≥0.57 in a patch release if the shape differs.
- **Probe cost**: one `hyprctl version` spawn, cached; failure path is the status quo (Keysym) — worst case is today's layout bug on an exotic build, never a new failure.
- **Gate behavior change is intentional and user-visible** (approved): GNOME Wayland users with printable hotkeys lose the leaky trigger and see the banner. Residual honesty note: the evdev trigger was the only thing that worked there; after the gate nothing fires until C (portal) — this is the fail-closed contract, message says so.
- `needs_listener_swap` semantics unchanged (it consults only `sink_spec(..).is_none()`); mode changes inside `sink_spec` must not make a printable binding report `Ok(None)` — pinned by existing `needs_listener_swap_cases` test staying green.
- My one-session probe (`code:53` bind + unbind) is the only compositor state touched in the user's session; implementers must not repeat it (§3 constraint).

---

## 5. BATCH B — compositor-driver trait extraction + sway IPC sink

### 5.1 Trait extraction (Hyprland behavior byte-stable)

New file `core/src/shortcut/compositor_sink.rs`:

```rust
/// Per-compositor driver behind the (compositor-agnostic) sink manager.
/// The manager keeps the state machine (desired/references/blocked/active,
/// suspend/resume, transactions, monitor loop); drivers encapsulate *how*
/// binds are applied, verified, removed, and how lifecycle events arrive.
pub(crate) trait CompositorSinkDriver: Send + Sync {
    fn compositor(&self) -> &'static str;

    /// Ensure the consuming bind for `spec`: classify/adopt/apply/verify per
    /// compositor semantics. Ok = the bind exists and is exact (adopted or
    /// created); Err = typed safety failure (conflict / unavailable / failed
    /// verification) — the manager blocks the binding.
    fn ensure(&self, spec: &SinkSpec) -> Result<EnsureReceiptKind, HotkeySafetyError>;

    /// Remove a process-owned, unreferenced, freshly-verified bind.
    fn remove(&self, spec: &SinkSpec) -> Result<(), String>;

    /// Periodic liveness step. Returns specs that must be re-ensured
    /// (Hyprland: vanished/conflicted binds from `binds -j`; sway: every
    /// owned spec — re-apply is the only verification there).
    fn health_check(&self, owned: &[SinkSpec]) -> Vec<SinkKey>;

    /// Next lifecycle event. `Ok(Some(ConfigReloaded))` on compositor reload,
    /// `Ok(None)` when the health interval elapsed quietly (the RC9
    /// time-based contract lives here), `Err(())` = disconnected (fail
    /// closed; manager reconnects with its existing backoff).
    fn next_event(&self) -> Result<Option<DriverEvent>, ()>;

    /// Re-ensure hook used by the manager after events; same contract as
    /// `ensure` (kept separate so event handling can batch).
    fn reconcile(&self, specs: &[SinkSpec]) -> Vec<Result<EnsureReceiptKind, HotkeySafetyError>>;
}

pub(crate) enum EnsureReceiptKind { AdoptedExternal, AppliedOwned }
pub(crate) enum DriverEvent { ConfigReloaded }
```

`HyprlandDriver` wraps the existing `Arc<dyn HyprlandControl>` and contains **exactly** the moved logic of `ensure_key_locked`'s control interaction (list → classify → adopt/apply/verify/conflict) and `check_health`'s query. Nothing semantic changes: `FakeControl` stays untouched; the 14 existing tests change only their construction (`HyprDriver::new(control.clone())` instead of passing control to the manager) and must pass **unmodified in assertions**. `verify_applied_locked`, `HyprlandControl`, `ControlError` remain in `linux_hotkey_sink.rs` (Hyprland-specific). The manager struct's `control` field becomes `driver: Arc<dyn CompositorSinkDriver>`; `monitor_loop` matches on `DriverEvent` and keeps its time-based health interval by consulting `driver.next_event()` exactly as it does today with `next_event()` (Ok(Some)/Ok(None)/Err arms, `last_health` semantics preserved).

Explicit non-goal of the extraction: no API renames visible outside `shortcut/`, no specta changes, no behavior change on Hyprland (assertion: full existing sink test module + a new `hyprland_behavior_unchanged` test that replays the apply→verify→reload→unbind sequence end-to-end over FakeControl and diffs the emitted event/log sequence against fixture constants).

### 5.2 Sway driver

New file `core/src/shortcut/sway_hotkey_sink.rs`:

```rust
/// Test seam over sway's i3-IPC control plane.
pub(crate) trait SwayControl: Send + Sync {
    /// RUN_COMMAND; `Ok(reply)` only when every command in the reply is
    /// `"success"`. Sway IPC replies carry per-command success flags —
    /// parse them, never trust exit status alone.
    fn run_command(&self, cmd: &str) -> Result<(), ControlError>;
    fn get_version(&self) -> Result<String, ControlError>;
    /// Subscribe to `["reload","exit"]` and read the next event line/JSON.
    fn next_event(&self) -> Result<Option<DriverEvent>, ()>;
}

pub(crate) struct SwayctlControl { /* SWAYSOCK unix socket, i3-ipc framing */ }
pub(crate) struct SwayDriver { control: Arc<dyn SwayControl> }
```

Spec generation (pure, in the same file, unit-tested):

```rust
/// sway bind argument for the probed-capable form. Primary: bindcode with
/// xkb keycode (evdev + 8) — layout-independent [S46][S96]. Fallback:
/// bindsym keysym when the key has no stable code (same key set as Hyprland).
fn sway_bind_arg(spec_key: &SinkKey, mods: &[&str], mode: BindForm) -> String; // "bindcode --no-warn Mod4+61 exec /bin/true"
fn sway_unbind_arg(...) -> String;                                             // "unbindcode Mod4+61" (existence verified in headless env, §2.4)
```

Driver semantics:

- `ensure`: single `run_command` with the bind argument; `Ok` ⇒ `AppliedOwned` (first apply) — there is no query to distinguish adoption, so sway has no `AdoptedExternal` case (a pre-existing identical bind just gets overwritten idempotently with `--no-warn`; ownership is always Owned, and `remove` is always allowed for Voxix's own key — documented divergence from Hyprland's External rule, justified by the absence of provenance query and `--no-warn` overwrite semantics). `Err` with a "bindcode" rejection ⇒ one Keysym-form retry (mirrors Batch A's bounded retry); both failing ⇒ typed `HotkeySafetyError` (`ApplyFailed`, `compositor: "sway"`).
- `health_check(owned)`: re-`run_command` every owned spec (idempotent) and return the keys that failed — manager reconciles them into Blocked. Interval = the shared 60 s `HEALTH_CHECK_INTERVAL`.
- `next_event`: `SUBSCRIBE ["reload","exit"]`; `reload` ⇒ `ConfigReloaded` (manager's existing reload path discards ownership and re-ensures — matches "runtime binds vanish on reload" [S86 research §8.4]); `exit`/socket error ⇒ `Err(())` fail-closed reconnect.
- Manager integration: `PlatformProbe` gains `SwayWayland`; `HotkeySinkManager::new` picks the driver from `detect_compositor()` (`SWAYSOCK` present → `SwayDriver`, else Hyprland when Hyprland-Wayland, else none); `applies()` mirrors it; `sink_manager()` in mod.rs needs no signature change (same manager type). `build_linux_sink_info`'s sway branch flips from banner-only to managed (`can_apply = SWAYSOCK set`, `runtime_bind` shown, `status_note` honest about the no-query verification model).

i3-IPC framing (implementer verifies constants against sway `ipc.h` in the headless env before merging, §2.4): magic `i3-ipc` LE length LE type payloads; `RUN_COMMAND=0`, `SUBSCRIBE=2`, `GET_VERSION=4` (i3-compatible numbering), reply parsing via `serde_json`.

### 5.3 Batch B tests

- `sway_bind_args_fixtures` — `super+/` → `bindcode --no-warn Mod4+61 exec /bin/true`, unbind `unbindcode Mod4+61`; keysym fallback form; modifier ordering stable.
- `sway_driver_ensure_success_retry_blocked` — FakeSwayControl scripted: success ⇒ AppliedOwned; bindcode rejected + bindsym ok ⇒ Keysym recorded; both fail ⇒ `ApplyFailed` error with the reply text.
- `sway_driver_reload_reconcile` — `next_event` yields `ConfigReloaded` ⇒ manager (mock-runtime, `with_deps`) re-ensures; socket drop ⇒ fail-closed Blocked → reconnect backoff.
- `sway_run_command_reply_parsing` — multi-command reply with one non-success ⇒ Err.
- `sway_unbind_verified_in_headless` — **not a unit test**: recorded as the §8 sim assertion (headless sway proves `unbindcode` exists and removes; if it doesn't, the driver must disable remove and log — decided at implementation time with evidence).
- Hyprland: existing 14 + new behavior-unchanged replay test, all green.

### 5.4 Batch B gates & risks

Gates identical to §4.7 (lib tests ≥ 285 + A's + B's). Risks:

- The extraction touches the manager's core — the replay test (§5.1) plus unchanged FakeControl tests are the containment; any Hyprland-scenario test needing more than a construction-line edit is a refactor bug, stop and fix the refactor, don't adapt the test.
- sway `--no-warn` flag/`unbindcode` support varies by sway version (1.7 vs 1.8+) — headless verification is mandatory before merge; degrade gracefully (log + skip removal) rather than error.
- sway health re-apply "verification by re-application" cannot detect a foreign same-key bind added later (no query) — honest limitation, documented in `status_note`; the reload event path is the primary healing mechanism.

---

## 6. BATCH C — GlobalShortcuts portal (GNOME/KDE), paste messaging, macOS hardening

### 6.1 Portal suppression backend

New file `core/src/shortcut/portal_backend.rs` + `core/Cargo.toml`:

```toml
[target.'cfg(target_os = "linux")'.dependencies]
ashpd = { version = "0.14", default-features = false, features = ["tokio", "global_shortcuts"] }
```

(`tokio` matches the existing tokio 1.43 stack; `global_shortcuts` is free; check no feature forces `gtk4`/`glib` — verified feature list §2.3.)

```rust
/// App identity for the portal. `dev.xix3r.voxix` from tauri.conf.json —
/// GNOME keys shortcuts by app-id [S28]; keep it identical to the .desktop
/// id so the consent dialog and System Settings list resolve to Voxix.
pub(crate) const PORTAL_APP_ID: &str = "dev.xix3r.voxix";

/// Consent states the backend can distinguish. Pending vs denied is NOT
/// distinguishable through the portal API [S84][S85] — both surface as
/// `Pending` and the message says "awaiting approval in System Settings".
pub(crate) enum PortalConsent { Granted, Pending, Unavailable }

/// One portal-bound shortcut (suppression only; the evdev trigger is
/// untouched — §2.3 design consequence).
pub(crate) struct PortalShortcut { pub binding_id: String, pub raw: String }

/// Async session lifecycle. All calls run on `tauri::async_runtime`
/// (tauri wraps our tokio); results cross back to the manager threads via
/// std channels. Modeled on global-hotkey PR #172 (§2.3).
impl PortalBackend {
    /// Probe + create session + bind. `Unavailable` when the interface is
    /// absent (GlobalShortcuts::new()/create_session error: xdp-wlr, xdp-cosmic,
    /// GNOME <48, portal not running) — callers keep the Batch-A Blocked state.
    pub async fn probe_and_bind(
        shortcuts: &[PortalShortcut],
    ) -> Result<PortalConsent, PortalError>;

    /// Post-bind honesty check: `list_shortcuts` after a grace delay.
    /// Empty list ⇒ Pending (dialog dismissed or not yet answered).
    /// Non-empty ⇒ Granted (persisted in the permission store [S33]).
    pub async fn poll_consent(&self) -> PortalConsent;

    /// Portal-restart recovery: close (error-tolerant) → create_session →
    /// rebind_all (PR #172 pattern). Triggered on stream death; if ashpd
    /// 0.14.3 exposes a session owner-change signal (verify at docs.rs,
    /// `Session` methods), subscribe; otherwise rely on Activated-stream
    /// termination + a bounded timer. Cite whichever is used in code.
    pub async fn rebind_all(&mut self) -> Result<(), PortalError>;
}
```

Integration:

- The Batch-A gate's `Portal` branch upgrades: on registration of a printable binding on GNOME 48+/KDE Wayland, spawn `probe_and_bind`; `Granted` ⇒ emit `Healthy` for the binding; `Pending` ⇒ Blocked event with the pending message (`retryable: true` — the manager re-polls on a 15 s timer for up to 10 min, then settles Blocked with "approve Voxix in System Settings → Keyboard → Shortcuts, then restart Voxix or re-save the shortcut"); `Unavailable` ⇒ the existing BlockedNoSink message.
- **New `HotkeySafetyCode` variants**: `PortalPending`, `PortalUnavailable` (Blocked), `PortalFailed` (retryable runtime failure after grant). Extend `useHotkeySafety.ts` union + bindings regen.
- The evdev trigger registers **regardless** of portal state only when consent is Granted — before grant, the printable binding stays Blocked (listener off) exactly as Batch A left it. This preserves "never registered without a verified suppression path" (the portal grant *is* the verification).
- `Activated`/`Deactivated` streams: info-level logs + liveness; **never** dispatched to the handler (double-fire guard, §2.3).
- GNOME 48 BindShortcuts response bug [xdp-gnome#177]: ignore the response error, rely on `poll_consent` (PR #172 precedent) — but on GNOME ≥49 where the bug is fixed, the response's shortcut list is also accepted as Granted evidence.
- Portal version probe: `GlobalShortcuts::version()` (ashpd API, §2.3) logged at init for diagnostics.
- lib.rs: `manage()` the portal backend state (one line, beside :432), registration command no new — the gate drives everything.
- KDE specifics: xdp-kde translates to KGlobalAccel (Plasma 6 fixes [S35][S36]); modifier-only chords normalized differently in 6.8 [S41] — the portal path is offered only for printable bindings (unchanged gate shape), so the 6.8 normalization hazard doesn't apply to us; PTT hold-to-talk via portal Deactivated has an upstream early-deactivation bug [S105 kglobalaccel Bug 484525] — VoxiX's PTT stays evdev-based, unaffected.

### 6.2 Paste messaging (clipboard.rs)

Keep `PasteMethod::Direct` default (d93b4da) and the honest WARN. Changes are message quality + one probe:

```rust
/// /dev/uinput exists AND is writable by this process. Distinguishes
/// "dotool installed but daemon lacks uinput perms" from "usable".
#[cfg(target_os = "linux")]
fn uinput_writable() -> bool;   // OpenOptions write check; unit-testable only
                                // as pure logic — keep the check inline and
                                // test the message assembly instead.
```

- GNOME Wayland chord-tool WARN becomes: *"No paste-chord tool on GNOME Wayland: native Wayland targets can't receive the paste chord without uinput. Install dotool (uinput rule + `input` group) or enable ydotoold (systemd unit + `input` group), then switch Paste method to Direct for typing; XWayland targets still work via the fallback."* (dotool/ydotoold guidance per matrix row 7/8 [S24][S30].)
- KDE Wayland WARN mentions kwtype for Direct typing (KWin fake-input [S38][S39]) and dotool/ydotool for chords — mirroring the existing kwtype note in `try_direct_typing_linux`.
- `uinput_writable()` gates the message's second half: when `/dev/uinput` is not writable, append the permission hint ("grant the `input` group / udev rule, then re-login").
- No chain reordering, no default change, no settings change. Tests: message-assembly pure helpers (given (kde|gnome, tool_present, uinput_ok) → expected string), under `ENV_TEST_LOCK` where env is involved.

### 6.3 macOS hardening (compile-gated; no mac on this machine)

All `#[cfg(target_os = "macos")]`; unit tests only for pure parts; **CI mac job compiles** (the repo already builds mac per commit e02fe7d context) — say plainly in the PR: not runtime-verified.

1. **`core/src/macos_permissions.rs`** (new):

```rust
/// Distinct permission surfaces for VoxiX's input pipeline (VoiceInk #735
/// class [S2]; IOHIDCheckAccess distinction [S3]).
pub enum MacosGrant { Granted, Denied, NotDetermined }
pub struct MacosPermissionStatus {
    pub accessibility: MacosGrant,       // AXIsProcessTrustedWithOptions (tap creation)
    pub input_monitoring: MacosGrant,    // IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) (KeyDown/KeyUp delivery)
    pub event_posting: MacosGrant,       // IOHIDCheckAccess(kIOHIDRequestTypePostEvent) (enigo paste [S6])
    pub degraded_mode: Option<String>,   // e.g. "tap will deliver only FlagsChanged — enable Input Monitoring"
}
#[tauri::command] #[specta::specta]
pub fn macos_permission_status() -> MacosPermissionStatus;
```

FFI: `AXIsProcessTrustedWithOptions` via ApplicationServices (kAXTrustedCheckOptionPrompt = false — never prompt from a status read); `IOHIDCheckAccess` via IOKit (the `tauri-plugin-macos-input-monitor` crate documents exactly this FFI shape [S8] — either vendor the two function calls directly or cite the crate; prefer direct FFI, no new dependency). Wire `degraded_mode` into the startup diagnostics path next to `SecureInputStatus` (same status surface; no new UI — flagged follow-up). Startup: when `accessibility == Granted && input_monitoring != Granted`, `warn!` once + `degraded_mode` set (the tap will silently deliver only `flagsChanged`).

2. **F5 duality → one hotkey** in `voxix-keys/platform/macos/{keycode.rs,listener.rs}`:

```rust
/// Function-row dual-code resolution. The F5-position key emits 0x60 in
/// standard mode and 0xB0 in media mode [S8]; 0xB0 is ALSO the dictation
/// key. Resolve by the secondary-fn flag: MaskSecondaryFn set ⇒ Dictation
/// semantics (Globe/mic, existing `Key::Dictation` caveat), unset ⇒ plain F5.
pub(crate) fn map_function_row_keycode(keycode: CGKeyCode, secondary_fn: bool) -> Option<Key>;
// 0x60 -> F5 (always); 0xB0 + fn-flag -> Dictation; 0xB0 without -> F5.
```

`event_tap_callback` already sees flags — pass `flags & MaskSecondaryFn != 0` into the conversion at the existing `keycode_to_key` call sites. Pure + unit tests (macos-cfg'd test module). Net effect: a user-recorded `f5` hotkey fires in both function-key modes with **one** registration; `dictation` semantics unchanged. No manager/API change.

3. **Sequoia option-chord guard** in `core/src/shortcut/`:

```rust
/// macOS 15.0–15.1 refused option-only/shift-only custom chords for
/// sandboxed apps (reverted 15.2) [S9]. Warn-only (non-sandboxed VoxiX was
/// less affected, but 15.0 reports included non-sandboxed regressions).
#[cfg(target_os = "macos")]
fn sequoia_option_chord_degraded(raw: &str) -> bool;  // pure: parse + version probe injected
```

Wired into `tauri_impl::validate_shortcut` (and the voxix_keys validate path) as a **warning returned in the error text only when the OS version is 15.0/15.1 and the chord's only modifier is option/shift** — registration still proceeds (revert shipped in 15.2; don't hard-fail on a transient OS bug). Version via `NSProcessInfo.operatingSystemVersion` FFI, injectable for tests (chord classification pure-tested; version probe compile-gated).

### 6.4 Batch C tests

- `portal_backend` unit tests: consent state transitions (pure state machine extracted: `fn next_state(state, event) -> state` for bind-ok/bind-err/list-empty/list-nonempty/stream-death), portal-absent ⇒ `Unavailable`, message fixtures. (No zbus in unit tests — the ashpd calls live behind the state machine.)
- Gate upgrade tests: GNOME-48+ printable ⇒ Pending banner state machine honored; KDE Wayland same; niri probe-fail ⇒ BlockedNoSink (portal attempt logged, evidence kept).
- clipboard message tests (§6.2).
- macOS: `map_function_row_keycode` matrix (0x60/0xB0 × flag), `sequoia_option_chord_degraded` chord classification, `MacosPermissionStatus` serde round-trip — all compile-gated; **CI mac build is the compile gate**.
- lib tests ≥ previous + new; spectas regen; lint/tsc.

### 6.5 Batch C risks

- **Consent UX cannot be automated end-to-end** (dialog needs a human): headless coverage = absent-interface + permission-store pre-grant (§8); the dialog flow itself is a VM/manual checklist item. Do not fake it.
- ashpd/zbus adds a linux-only dependency to the daemon build — watch binary size and `cargo check` warning count; if zbus feature conflicts arise with existing transitive zbus 5.13.2 (Cargo.lock has zbus via tauri plugins), pin ashpd to the compatible zbus line (both are zbus 5.x today; verify resolution at `cargo update -p ashpd --dry-run`).
- Portal session longevity: xdp-gnome restarts invalidate sessions; recovery is bounded (rebind_all + poll); unrecoverable ⇒ Blocked-retryable, never silent.
- macOS items unverified at runtime by design — the PR must carry the §8 VM/bare-metal checklist as "verification owed".

---

## 7. Implementation order (verbatim for implementers)

1. **Baseline gates** (record outputs): `cd core && cargo test -p voxix` (285 lib + 1/13/11/16/5, 0 fail); `cd core/crates/voxix-keys && cargo test` (80 + 6 doc, 0 fail); `cargo check -p voxix` (18 warnings); `cargo build -p voxix`; `bun run lint && bunx tsc --noEmit`.
2. **Batch A** in this order (each step compiles): (a) `key_to_key_code` + tests in voxix-keys; (b) version probe + `SinkBindMode` + spec/arg generation + `HyprBind.keycode` + `bind_matches`/`classify_binds` extension + tests; (c) ensure/verify/retry-once path over FakeControl + tests; (d) `classify_sink_support` + gate + `block_unsafe_printable` + suspend/resume/change wiring + tests; (e) river/labwc/wayfire generators + info-UI branch; (f) `HotkeySafetyCode::UnsupportedSession` + `useHotkeySafety.ts` union + bindings regen. **Commit series A (4 commits), full gates green.**
3. **Batch B**: (a) `compositor_sink.rs` trait + `HyprlandDriver` extraction + replay test (all 14 existing tests green with construction-only edits); (b) `sway_hotkey_sink.rs` (SwayControl, SwayctlControl, SwayDriver, spec generation) + FakeSway tests; (c) manager `PlatformProbe::SwayWayland` + driver selection in `HotkeySinkManager::new` + `build_linux_sink_info` sway flip; (d) headless-sway verification of IPC constants/`unbindcode` (§8) **before** the driver-selection commit. **Commit series B (3 commits), full gates green.**
4. **Batch C**: (a) ashpd dep + `portal_backend.rs` state machine + tests; (b) gate upgrade + consent timers + new HotkeySafetyCode variants + UI union + bindings regen; (c) clipboard messaging + `uinput_writable` + tests; (d) macOS files (compile-gated) + CI mac build green. **Commit series C (4 commits), full gates green.**
5. Every batch: no touching of `settings.rs` (zero schema change required anywhere in this plan), no EVIOCGRAB, no user-session compositor commands, pids 1887656/1887731 untouched, bindings.ts only via regen.

## 7.1 Unified gates (every batch boundary)

| Command (cwd) | Expected |
|---|---|
| `cd core && cargo test -p voxix` | baseline 285 lib + A/B/C additions, **0 failed** + integration suites 1/13/11/16/5 |
| `cd core/crates/voxix-keys && cargo test` | baseline 80 unit + 6 doc + additions, **0 failed** |
| `cd core && cargo check -p voxix` | 18 lib warnings baseline, **0 new** |
| `cd core && cargo build -p voxix` | success |
| `rustfmt --check` (touched files, edition 2021) | clean |
| `bun run lint`, `bunx tsc --noEmit` | clean (batches touching UI/types) |
| CI mac job (Batch C) | compiles (runtime checklist owed, §8) |

---

## 8. Simulation matrix — WHAT to verify per change (test-env agent owns HOW)

Environment spawn commands (canonical; the test-env agent may refine harness details):

- **Headless sway**: `WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -d -c /tmp/voxix-testenv/sway-config` (config: one `HEADLESS-1` output, `exec foot`, explicit `xkb_layout us` — and a second instance with `xkb_layout fr` for the layout-independence proof). `SWAYSOCK` exported to the app under test. Synthetic input **into this session** via uinput/`ydotool`/`evemu` is allowed (it is not the user's session).
- **Nested Hyprland (0.51.1, local)**: `WLR_BACKENDS=headless Hyprland` (Aquamarine headless) or nested windowed inside the user session *without* touching the user's binds; app instance with `HYPRLAND_INSTANCE_SIGNATURE` pointing at the nested instance only.
- **Nested KWin**: `kwin_wayland --virtual` (+ xdg-desktop-portal-kde) for portal-granted and kwtype paths.
- **cage**: `cage -s /tmp/voxix-cage.sock -- foot` — virtual-keyboard sanity (wtype path).
- **Xvfb**: `Xvfb :99 -screen 0 1280x800x24` + `DISPLAY=:99` app — X11 XGrabKey trigger + xdotool paste.
- **VM checklist (owned by user/manual, recorded not run)**: Fedora GNOME 48/49 VM (portal consent dialog flow, portal restart recovery); Hyprland 0.56.2 + 0.57.2 VMs (bind-mode matrix + binds-JSON shape); Windows 11 (regression-only: LL hooks untouched); macOS bare metal (§6.3 owed verification: separate-permission toggles, F5 both modes, Sequoia chord behavior).

| Batch / change | Env | Spawn | Assertions (pass = all true) |
|---|---|---|---|
| A: code-mode sink on Hyprland | nested Hyprland 0.51.1 | headless/nested as above | `hyprctl binds -j` (nested instance) shows `keycode:61` bind after registration; uinput `SUPER+slash` (nested session) → `exec /bin/true` marker fires AND focused foot receives **no** `/`; unbind on shutdown removes exactly our bind |
| A: layout independence | headless sway, `xkb_layout fr` | sway instance with fr layout | `bindcode Mod4+61` consumes the slash-position key on AZERTY (marker fires, foot gets nothing) while `bindsym Mod4+slash` in a control instance does **not** — the omarchy #8603 class, proven fixed for our sink |
| A: 0.56.x fallback | Hyprland 0.56.2 VM (or wait for VM) | VM checklist | probe logs `Keysym fallback (0.56.x regression window)`; binds show keysym form; manual AZERTY check confirms the known residual (documented, unchanged behavior) |
| A: fail-closed gate | headless sway (no sink in A) | sway + app with `transcribe = super+/` | log: Blocked emission (`unsupported_session`); `RUST_LOG=info` shows gate message with `bindcode Mod4+61 exec /bin/true` hint; uinput `SUPER+slash` → foot **receives `/`** and no dictation fires (listener off — fail-closed means no leak *and* no trigger) |
| A: gate passes X11 | Xvfb | `DISPLAY=:99` app | printable binding registers (XGrabKey), no banner — unchanged |
| B: sway sink E2E | headless sway | sway + app, printable binding | registration → `bindcode` applied (marker proves `exec /bin/true` consumed); uinput `SUPER+slash` → foot gets nothing + marker fires; `swaymsg reload` → ≤60 s health/event path re-applies bind (marker fires again after reload) |
| B: sway IPC constants + unbindcode | headless sway | swaymsg probes by harness | `GET_VERSION` parses; `SUBSCRIBE ["reload","exit"]` delivers on `swaymsg reload`; `unbindcode` removes the runtime bind (else driver degrades gracefully — record decision) |
| C: portal-absent path | headless sway (xdp-wlr) | sway + portal + app | `GlobalShortcuts::new()` errors → Blocked with Batch-A message; **no** pending-poll churn; banner honest |
| C: portal-granted path | nested KWin + xdp-kde | `kwin_wayland --virtual` + permission-store pre-grant (`flatpak permission-*`/xdg-permission-store write for `dev.xix3r.voxix`, bypassing the dialog — legitimate store use, no dialog automation) | `poll_consent ⇒ Granted`; `Healthy` emitted; uinput `SUPER+slash` → foot gets nothing (KWin consumed via KGlobalAccel); portal restart (`kill xdp-kde`) → recovery rebind within bounded time, logs cite the mechanism used |
| C: portal dialog UX | GNOME VM | manual | dialog appears once; dismiss ⇒ Pending banner text says "awaiting approval… System Settings"; grant ⇒ Healthy; `flatpak permission-reset dev.xix3r.voxix` resets |
| C: paste tooling | headless sway + nested KWin | sway: dotool/ydotoold installed by harness; KWin: kwtype | chord path: `dotool key ctrl+v` reaches focused foot (proves uinput chain) — our WARN only fires when tools absent; Direct path on KWin types via kwtype; on GNOME-VM: Direct via dotool; message text matches §6.2 fixtures |
| C: X11 paste | Xvfb | xdotool | existing chain unchanged, passes |
| macOS items | none locally | CI mac build | compiles; unit tests green; runtime checklist recorded as owed (§6.3) |

Honest scope note: headless sway/kwin/cage prove compositor-level suppression and our IPC/portal wiring; they do **not** prove the GUI app's full recording UX (that stays a manual checklist). Where an assertion cannot be automated (consent dialog, GNOME VM behaviors), the row says so and the item lands in the VM checklist — no simulated claim of coverage.

---

## 9. Global risks

- **Behavior change is the feature**: printable bindings on GNOME Wayland and the wlroots-class compositors without sinks stop firing entirely (Blocked banner) until the portal (C) — approved explicitly; the banner message must say what to do, and `_PROGRESS.md` should record the platform-behavior delta per batch.
- **Trait extraction (B) is the highest-regression-risk step**; containment = unchanged FakeControl tests + replay-diff test. If any existing sink test needs assertion edits, treat it as a bug in the extraction.
- **Upstream drift**: Hyprland 0.57+ binds-JSON shape, sway IPC constants, ashpd Session API, xdp-kde Plasma 6.8 normalization — each carries an explicit verify-against-live-source step in its batch (headless/VM) before the relevant commit merges; serde/env probing is defensive everywhere.
- **No mac runtime verification** — compile-gated only, checklist owed; the plan refuses to claim otherwise.
- **Version matrix pinning**: the Code-mode default for ≥0.57.0 should ship only after the §8 VM row confirms binds-JSON shape; until that evidence exists, implementers may land the probe + fallback with `Code` restricted to <0.56.0 (this machine's verified case) and flip the ≥0.57 default in a follow-up commit carrying the VM evidence.

## 10. Sources

Primary (this session, verified):
- omarchy #12711 (0.56.x `code:` regression + mechanism comment): https://github.com/omacom/omarchy/issues/12711 ; omarchy #9335 (cascade, still open): https://github.com/basecamp/omarchy/issues/9335
- Hyprland v0.56.2 `KeybindManager.cpp` (+8 keycode convention, matcher) and `LuaBindingsToplevel.cpp` (`code:` storage): https://github.com/hyprwm/Hyprland/blob/v0.56.2/src/managers/KeybindManager.cpp , https://github.com/hyprwm/Hyprland/blob/v0.56.2/src/config/lua/bindings/LuaBindingsToplevel.cpp ; v0.57.2 `src/keybinds/Key.cpp` (CKey refactor): https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/keybinds/Key.cpp
- Hyprland releases (version matrix): https://api.github.com/repos/hyprwm/Hyprland/releases
- ashpd 0.14.3 API + features: https://crates.io/crates/ashpd , https://docs.rs/ashpd/0.14.3/ashpd/desktop/global_shortcuts/
- global-hotkey PR #172 (reference portal impl): https://github.com/tauri-apps/global-hotkey/pull/172 (branch https://github.com/0-don/global-hotkey/tree/unified-wayland)
- GNOME 48 BindShortcuts response bug: https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/issues/177
- sway runtime binds / layout caveats / bindcode: [S44][S45][S46][S96] in the research matrix; i3 bindcode convention: https://i3wm.org/docs/userguide.html
- F5 dual keycodes + IOHIDCheckAccess FFI shape: [S8] https://lib.rs/crates/tauri-plugin-macos-input-monitor ; VoiceInk #735: [S2] https://github.com/Beingpax/VoiceInk/issues/735 ; [S3] IOHIDCheckAccess: https://stackoverflow.com/questions/79010369/
- Sequoia option-chord ban + revert: [S9] https://blog.eternalstorms.at/2024/09/23/… + https://www.heise.de/en/news/macOS-15-Problem-with-certain-system-wide-keyboard-shortcuts-9951286.html
- Portal consent persistence/reset + pending-vs-denied honesty: [S33] https://github.com/aaddrick/claude-desktop-debian/blob/main/docs/learnings/wayland-global-shortcuts-portal.md ; [S84] https://github.com/electron/electron/issues/52218 ; [S85] portal spec https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html
- GNOME portal app-id keying + Registry.Register: [S28] https://issuetracker.google.com/issues/404298968 ; [S82] https://github.com/aaddrick/claude-desktop-debian/pull/690
- river/labwc/wayfire config surfaces: [S53][S54][S55] in the research matrix
- All remaining `[S#]` references resolve in `_RESEARCH_hotkey_compat_matrix.md` §9.

Planner live probes (transparency): `hyprctl version` (0.51.1), `hyprctl binds -j` snapshots, one `code:53` bind + unbind cycle **applied and reverted with verified restoration** (§2.2) — the only compositor state touched; no app processes, settings, or git state touched.
