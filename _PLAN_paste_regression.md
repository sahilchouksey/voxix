# PLAN — Auto-paste regression (Linux default + silent chord failure)

Branch `dev`. All line numbers verified against the working tree on 2026-12-01.
Implementer file scope: `core/src/clipboard.rs`, `core/src/settings.rs` (+ `core/src/utils.rs` only if strictly needed — this plan does NOT need it; + `core/src/input.rs` only if strictly needed — not needed either).
FORBIDDEN: `core/src/shortcut/**`, `core/crates/voxix-keys/**`, `ui/**` (parallel agent owns shortcut/*).
`core/src/actions.rs` is NOT touched: its Err handling (`actions.rs:962-980`) already does error! + overlay + `paste-error` emit and stays correct because this plan keeps `paste() -> Result<(), String>`.

## 1. Scope + root causes

| # | Root cause | Location (verified) |
|---|---|---|
| 1 | Uncommitted change made Linux default `ShiftInsert` (chord via wtype) instead of `Direct` (types text, no clipboard, no chord) | `core/src/settings.rs:200-209` (`impl Default for PasteMethod`, `#[cfg(target_os = "linux")] return PasteMethod::ShiftInsert`) |
| 2 | Schema-v2 migration rewrites an explicit saved `ctrl_v` → `shift_insert` on Linux, overriding user choice; premise (terminals ignore Ctrl+V) unverified; already persisted for anyone who ran this uncommitted build | `core/src/settings.rs:1175-1186` (rewrite at `:1180-1183`); `CURRENT_SETTINGS_SCHEMA_VERSION = 2` at `:500` |
| 3 | Chord "success" = wtype exit 0; nothing verifies delivery. The only completion log is `debug!` in actions.rs | `core/src/clipboard.rs:723-746` (`send_key_combo_via_wtype`), `core/src/actions.rs:964-967` (`debug!("Text pasted successfully...")`) |
| 4 | `is_wtype_usable()` doc/semantics overclaim: `virtual_keyboard_protocol_available()` is only "not KDE/GNOME" (`utils.rs:148-154`), so on Hyprland it is unconditionally true and reads like a delivery guarantee | `core/src/clipboard.rs:15-20`, `core/src/utils.rs:148-154` |
| 5 | Restore/clear clipboard errors swallowed by `let _ =` → a failed restore leaves the transcript's `xclip -selection clipboard` holder owning the clipboard indefinitely (observed orphan pid) | `core/src/clipboard.rs:84, 88, 202, 206, 208, 219, 226`; holder spawn design at `:627-687` (`write_x11_clipboard_text`) |

On this machine the failing chain was: default ShiftInsert → wtype chord → exit 0 → DEBUG-only log → nothing pasted, nothing reported.

**paste_tx reuse decision (required by brief):** `core/src/paste_tx/` is receipt-sequenced paste for macOS/Windows only — call site is `#[cfg(any(target_os = "macos", target_os = "windows"))]` (`clipboard.rs:1053-1084`), platform modules are `macos.rs`/`windows.rs`; its types (`TxState`, `WaitDecision`, `try_reliable_paste` at `paste_tx/mod.rs:194`) model a transaction loop, not an outcome. There is no Wayland receipt mechanism (needs compositor protocols we don't have). Do NOT extend paste_tx to Linux and do NOT unify types. `PasteOutcome` below is a new, separate *reporting* type in clipboard.rs.

## 2. Exact changes per file

### Step 1 — `core/src/settings.rs`

**1a. Restore Linux default to Direct (`:200-209`).** Replace body of `impl Default for PasteMethod`:

```rust
impl Default for PasteMethod {
    fn default() -> Self {
        // Direct types the text via the native tools (wtype/dotool/ydotool/
        // xdotool) or enigo — no clipboard round-trip and no chord to lose.
        // Keep Ctrl+V on macOS/Windows, where it is the native clipboard chord.
        #[cfg(target_os = "linux")]
        return PasteMethod::Direct;
        #[cfg(not(target_os = "linux"))]
        return PasteMethod::CtrlV;
    }
}
```

Do NOT remove any `PasteMethod` variant (`settings.rs:149-156`): CtrlV / Direct / CtrlShiftV / ShiftInsert / None / ExternalScript all stay first-class for the in-app picker.
Do NOT bump `CURRENT_SETTINGS_SCHEMA_VERSION` (stays `2` at `:500`).

**1b. Remove the ctrl_v → shift_insert rewrite from the v2 migration (`:1175-1186`).** Delete the `#[cfg(target_os = "linux")] if ... CtrlV { ... }` block (`:1180-1183`); keep the schema stamp and `updated = true`:

```rust
    if stored_schema_version < 2 {
        // Migrations add missing keys and stamp the version; they never
        // rewrite an explicit saved choice. (An earlier draft of this
        // unreleased migration rewrote Linux ctrl_v to shift_insert; that
        // overrode the user's own setting and was removed before release.)
        settings.settings_schema_version = CURRENT_SETTINGS_SCHEMA_VERSION;
        updated = true;
    }
```

**1c. Update the three Linux tests (`:1402-1444`):**

- `:1404` `linux_fresh_install_defaults_to_shift_insert` → rename to `linux_fresh_install_defaults_to_direct`; assert `get_default_settings().paste_method == PasteMethod::Direct`.
- `:1413` `linux_ctrl_v_paste_migrates_to_shift_insert` → rename to `linux_saved_ctrl_v_survives_v2_migration`; same fixture (`settings_schema_version: 1`, `"paste_method": "ctrl_v"`); keep `assert!(apply_settings_migrations(&mut settings, &raw));` (the schema stamp alone makes it true) and change the outcome assert to `assert_eq!(settings.paste_method, PasteMethod::CtrlV);` with comment: the migration stamps the version but must not touch the saved choice.
- `:1431` `linux_current_schema_keeps_ctrl_v`: unchanged in content (already asserts no rewrite at current schema).
- In the v0.9.0 fixture test (fixture has `"paste_method": "ctrl_v"` at `:1337`), add one line after the history_limit assert (~`:1395`): `assert_eq!(settings.paste_method, PasteMethod::CtrlV);` — locks "saved ctrl_v is preserved" for a realistic old store.

### Step 2 — `core/src/clipboard.rs`

**2a. New outcome type + pure classifier** (place near `should_restore_clipboard`, `:51-56`). Not cfg-gated (works on all platforms, unit-testable without env):

```rust
/// Outcome of one paste attempt, decided only from observable inputs (the
/// injection call's result and whether the method round-trips the clipboard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PasteOutcome {
    /// Injected without a clipboard round-trip; the injection call reported
    /// success (enigo reports per-key errors; native tools report exit status).
    Delivered,
    /// The tool exited 0, but nothing can prove the target received the
    /// chord. Wayland offers no read-back for injected keys — reported
    /// honestly instead of faked.
    Unverified,
    /// The paste path failed; the message says why.
    Failed(String),
}

/// Pure outcome classifier: `direct` is true for typing paths (no clipboard,
/// no chord), false for clipboard-chord paths.
fn classify_paste_outcome(direct: bool, tool_result: &Result<(), String>) -> PasteOutcome {
    match tool_result {
        Err(e) => PasteOutcome::Failed(e.clone()),
        Ok(()) if direct => PasteOutcome::Delivered,
        Ok(()) => PasteOutcome::Unverified,
    }
}
```

**2b. One-time unverified WARN helper** (matches the `OnceLock`/`Once` pattern already used by `check_dotool_ready` `:753-767`):

```rust
/// Warns once per process that a clipboard-chord paste cannot be verified.
static UNVERIFIED_PASTE_WARNED: std::sync::Once = std::sync::Once::new();
fn warn_unverified_paste_once() {
    UNVERIFIED_PASTE_WARNED.call_once(|| {
        log::warn!(
            "Clipboard-chord paste cannot be verified on Wayland; if text does not appear, switch Settings → Paste method to Direct (types the text, never touches the clipboard)"
        );
    });
}
```

**2c. Wire into `paste_via_clipboard` (`:59-232`).** Replace the tail (`:230-231`, "Report the chord outcome only after restore has run. / chord_result") with:

```rust
    // Report the chord outcome only after restore has run. Exit 0 from a
    // chord tool proves the tool ran, not that the target pasted — say so
    // instead of claiming success.
    match classify_paste_outcome(false, &chord_result) {
        PasteOutcome::Failed(e) => return Err(e),
        PasteOutcome::Unverified => {
            info!("Paste chord sent via {:?}; delivery not verified", paste_method);
            warn_unverified_paste_once();
        }
        PasteOutcome::Delivered => {}
    }
    chord_result
```

(`chord_result` is already classified via `&`; the early-return at `:178-181` for `ENIGO_UNAVAILABLE` stays as is.)

**2d. Wire into `paste_direct` (`:939-967`).** On the Linux arm after `try_direct_typing_linux(...)?` returns true (before `return Ok(())` at `:947`), and on success of the enigo fallback paths, add one INFO line (log the delivered outcome where `Ok(())` is produced; e.g. collect into a local then `info!("Direct paste delivered"); Ok(())`). Keep it to one line per path — no new types crossing the function boundary (signature stays `Result<(), String>`).

**2e. Completion log in `paste()` (`:1016-1145`).** After `paste_result?;` (`:1111`) add:

```rust
    info!("Paste complete via {:?}", paste_method);
```

This replaces the DEBUG-only completion (`actions.rs:964`, untouched) as the user-visible receipt.

**2f. Honest `is_wtype_usable` doc (`:15-20`).** Keep the body exactly (`virtual_keyboard_protocol_available() && is_wtype_available()`); rewrite the doc comment:

```rust
/// wtype is usable when the binary exists and the compositor is not
/// KDE/GNOME (KWin and Mutter lack zwp_virtual_keyboard_manager_v1). This
/// proves the tool can RUN, not that a chord reaches the target — wtype
/// exits 0 either way; delivery is reported via `PasteOutcome::Unverified`.
```

`utils.rs` is NOT changed: `virtual_keyboard_protocol_available()` (`utils.rs:148-154`) is a correct, unit-tested environment predicate ("not KDE/GNOME Wayland") and is also used as such at `clipboard.rs:328` and `:382`. Renaming or re-pointing it would ripple for no behavioral gain; the honesty fix lives at the outcome layer (2c).

**2g. Stop swallowing restore/clear errors.** In `paste_via_clipboard`:
- `:84` `let _ = clipboard.clear();` → log on Err: `if let Err(e) = clipboard.clear() { log::debug!("Pre-paste clipboard clear failed: {e}"); }`
- `:88-92` `wl-copy --clear` `.status()` → capture `let status = ...;` and `if let Err(e) = status { log::debug!("wl-copy --clear failed: {e}"); } else if ...` — keep this one at debug (best-effort pre-clear), match the existing `.status()` handling style.
- `:202` restore text: `let _ = clipboard.write_text(...)` → `if let Err(e) = ... { log::warn!("Failed to restore previous clipboard text: {e}"); }`
- `:206` wl-copy restore → same warn pattern: `if let Err(e) = write_clipboard_via_wl_copy(...) { log::warn!("Failed to restore Wayland clipboard: {e}"); }`
- `:208` X11 restore → `if let Err(e) = write_x11_clipboard_text(...) { log::warn!("Failed to restore X11 clipboard: {e}"); }`
- `:219` clear → `if let Err(e) = clipboard.clear() { log::warn!("Failed to clear clipboard after paste: {e}"); }`
- `:226` empty X11 write → `if let Err(e) = write_x11_clipboard_text("") { log::warn!("Failed to clear X11 clipboard after paste: {e}"); }`

**2h. Verify the restore landed (read-back, no synthetic input).** Extract the existing write-verify poll loop (`:146-158`) into:

```rust
/// Polls the X11 CLIPBOARD until it holds `expected` or the deadline passes.
/// Read-only probe (xclip -o / xsel --output) — never synthesizes input.
#[cfg(target_os = "linux")]
fn wait_for_x11_clipboard_text(expected: &str, timeout_ms: u64) -> bool
```

Use it at `:146-158` (existing call site, `timeout_ms` 500) and after the text restore (`:200-209`): inside the `if let Some(clipboard_content)` branch, when `is_wayland() && is_x11_clipboard_tool_available()`, `if !wait_for_x11_clipboard_text(&clipboard_content, 200) { log::warn!("X11 clipboard restore did not converge; a stale holder may still own the selection"); }`.

**Holder lifecycle note (no code change beyond 2g/2h):** `write_x11_clipboard_text` (`:627-687`) intentionally forks an `xclip` selection holder; the holder exits on the next ownership change, so the restore write supersedes it. The observed orphan existed because a restore failed/err was swallowed and the transcript holder stayed owner. Visible errors (2g) + restore convergence check (2h) close that; do NOT add pid-tracking/kill logic.

### Step 3 — `core/src/utils.rs`
No change (see 2f). If the implementer finds one truly unavoidable, it must be minimal and called out in the final report.

## 3. Before / after behaviour

| Scenario | Before | After |
|---|---|---|
| Fresh Linux install default | `ShiftInsert` (wtype chord, silent-failure path) | `Direct` (typed text, no clipboard/race); macOS/Windows stay `CtrlV` |
| Saved `ctrl_v`, schema v1 store | Rewritten to `shift_insert` by v2 migration (overrides user) | Stays `ctrl_v`; schema stamped to 2; method untouched |
| Saved `shift_insert` (already persisted by uncommitted build) | Used as-is | Stays `shift_insert` (explicit stored value is respected; user can pick Direct in the picker) |
| Saved `ctrl_v` at current schema | Kept (test `:1431`) | Kept (unchanged) |
| `Direct` user | Works; completion only at DEBUG | Same behaviour + `info!("Paste complete via Direct")` and per-path "Direct paste delivered"; classified `Delivered` |
| wtype chord exit ≠ 0 | `Err` after restore → error overlay (actions.rs) | Same (`Failed`); no behavior change, classification explicit |
| wtype chord exit 0 | DEBUG-only "Text pasted successfully"; nothing reported when nothing pasted | `info!("Paste chord sent via ShiftInsert; delivery not verified")` + one-time WARN advising Direct; still `Ok(())` (no false error overlay) |
| xclip/wl-copy restore failure | `let _ =` silent; transcript holder keeps owning the clipboard | `warn!` per failed restore + `warn!` if X11 restore doesn't converge; holder superseded or visibly reported |

Released-build users upgrading: their stored `ctrl_v` (old released default) now survives the v2 stamp — identical paste behavior to what they had. No released user loses a setting.

## 4. Implementation order (execute verbatim, one step at a time)

1. `settings.rs` 1a (Default impl) → `cargo check -p voxix` (expect only pre-existing warnings).
2. `settings.rs` 1b (migration rewrite removal) → 1c (tests) → `cd core && cargo test -p voxix settings` — all settings tests green.
3. `clipboard.rs` 2a + 2b (type, classifier, warn-once) + unit tests (see §5) → `cargo test -p voxix clipboard`.
4. `clipboard.rs` 2c/2d/2e (wire classifier + INFO logs).
5. `clipboard.rs` 2f (doc comment only).
6. `clipboard.rs` 2g (de-`let _ =` the restore/clear paths) then 2h (extract `wait_for_x11_clipboard_text`, reuse at both sites).
7. Full gates (§5). Report any new warning — none is allowed.

Constraints: no new deps; match existing log style (`info!` imported at `:6`, `log::warn!` / `log::debug!` qualified, comment voice = explanatory "why" comments seen throughout both files); do not touch `actions.rs`, `paste_tx/`, `shortcut/`, `input.rs`, `utils.rs`, `ui/`.

## 5. Verification + gates

Unit tests to add:

- `clipboard.rs` tests module (`:1147+`), no env dependency, no `ENV_TEST_LOCK`:
  - `classify_chord_exit_zero_is_unverified`: `classify_paste_outcome(false, &Ok(()))` == `Unverified`.
  - `classify_chord_tool_failure_is_failed`: `classify_paste_outcome(false, &Err("wtype failed: no compositor".into()))` == `Failed(msg)` and message preserved.
  - `classify_direct_success_is_delivered`: `classify_paste_outcome(true, &Ok(()))` == `Delivered`.
  - `classify_direct_tool_failure_is_failed`: `classify_paste_outcome(true, &Err(...))` == `Failed`.
- `settings.rs` per 1c (3 renamed/updated + 1 added assertion).

Gates (exact commands, from repo root):

```
cd core && cargo test -p voxix
cd core && cargo check
```

Expected: 0 test failures. Lib test count 273 → 277 (+4 classifier; settings test count unchanged — 2 renames, content edits only). Pre-existing 18 lib `cargo check` warnings stay exactly 18; zero new warnings, none in `clipboard.rs`/`settings.rs`. Integration suites unchanged/green.

Live validation that unit tests CANNOT cover (user must do a real dictation — no synthetic input allowed):
1. Dictate into a GUI app + a terminal with default Direct → text appears at cursor; log shows `Paste complete via Direct`.
2. Switch picker to ShiftInsert, dictate → if nothing pastes, log shows `delivery not verified` + the one-time WARN (and no error overlay).
3. Copy something, dictate, confirm the clipboard is restored afterwards; `ps -ef | grep 'xclip -selection clipboard'` shows no stale Voxix-spawned holder owning a transcript after paste settles.

## 6. Required `ui/` follow-up (orchestrator routes; NOT this implementer)

`ui/voxix/SettingsTab.tsx`:
- `:261` `const pasteMethod = settings?.paste_method ?? "ctrl_v";` — **required**: fallback must become `"direct"` to match the new core default, otherwise the toggle renders ON for fresh users while core pastes Direct.
- `:293-295` toggle-on target `v ? (isLinux ? "shift_insert" : "ctrl_v") : "direct"` — **harmless but recommended**: it only fires on an explicit user toggle-on, so it no longer affects defaults. Recommendation: leave `"shift_insert"` (still first-class; copy at `:301` already explains it) or switch to `"ctrl_v"` — either is fine; do NOT let this block the backend fix.

## 7. Risks

- **Real delivery still unverifiable on Wayland** — by design. Unit tests prove classification and settings invariants; only the live dictations in §5 prove a paste actually lands. The plan says `Unverified` rather than faking proof.
- **`Delivered` for Direct is exit-status based for native tools** (enigo reports per-key errors; wtype only exit code). Accepted per brief; the failure mode of a dropped direct injection is missing characters, not a silently empty paste or clipboard corruption.
- **Direct default on KDE/GNOME Wayland** falls through to enigo's X11 backend → reaches only XWayland targets (same limitation as today's chord path; the existing KDE/GNOME warn at `clipboard.rs:288-300` covers chords). No regression vs release.
- **Restore read-back (2h) adds ≤200 ms** worst case on the Wayland path, bounded by the poll deadline; skipped when no X11 tool exists.
- **One-time WARN is process-wide**: only the first unverified chord warns; subsequent ones log INFO. Intentional (no log spam on every dictation).
- **Users already rewritten to `shift_insert`** keep it (we never rewrite); they must pick Direct manually — the one-time WARN text tells them exactly that.
