# Research: hex (anomalyco/hex) paste implementation vs VoxiX

**Scope**: static source analysis of hex @ `/tmp/opencode/hex-src` (cloned `gh repo clone anomalyco/hex --depth 1`, default branch, Dec 2026) vs VoxiX `/home/xix3r/voxix` (read-only). No runtime testing performed. Hex is open-source (Apache/THIRD_PARTY notices present), so the Handy fallback was not needed.

All hex citations are `/tmp/opencode/hex-src/<path>:<line>`; all VoxiX citations are relative to repo root.

---

## Executive summary

1. Hex's Linux dictation delivery is **always clipboard+chord** (`wl-copy` / in-process X11 store + Ctrl+V via `wtype` or the RemoteDesktop portal) — it has no "type the text" default. VoxiX's new `PasteMethod::Direct` default is the opposite philosophy; neither is wrong, they optimize different failure modes.
2. Hex's biggest capability VoxiX lacks: **RemoteDesktop portal chord delivery for GNOME/KDE** (one-time dialog + restore token) and **`zwp_input_method_v2` live typing** on wlroots (clipboard-free delivery, still a lab, "not verified on a real compositor yet").
3. Hex pre-waits for **held modifiers** before sending a chord (2s cap) — the exact hotkey-still-held race VoxiX papers over with a 100ms hold floor.
4. Hex's `wtype` chord args include a **placeholder-keymap workaround (#444)**: bare `-k v` gets misread as Escape by Hyprland's layout-based bind matching. VoxiX's `send_key_combo_via_wtype` sends exactly the un-padded pattern hex had to fix.
5. On **any** chord failure hex keeps the transcript on the clipboard and tells the user to press Ctrl+V; VoxiX only does that for `ENIGO_UNAVAILABLE` and otherwise restores the saved clipboard over the transcript.
6. Hex restores the clipboard **only if it still holds our paste** (generation guard + external-change detection); VoxiX restores unconditionally after a fixed delay and can clobber a copy the user made in the window.
7. VoxiX does things hex doesn't: direct typing default with per-tool selection + loud unsupported-tool errors, `uinput_writable()` probe, X11 clipboard read-back convergence checks, honest `PasteOutcome::Unverified` taxonomy, Shift+Insert/None/ExternalScript methods, receipt-sequenced `paste_tx` (mac/win).
8. Hex's Wayland capability probes are **real registry queries** (`zwp_virtual_keyboard_manager_v1`, data-control globals); VoxiX infers from desktop name (`!kde && !gnome`), which misclassifies any other compositor lacking the protocol.

---

## 1. Hex's paste path, end-to-end

### 1.1 Linux

**Routing.** Dictation worker owns one `LinuxPaster` (`src/linux/dictation.rs:253`); the transcript goes through `LinuxPaster::paste_dictation(text, flavour.terminal_paste(), standalone)` (`src/linux/dictation.rs:359`). `DictationFlavour::terminal_paste()` forces Ctrl+Shift+V for the dedicated terminal-paste shortcut (`src/dictation.rs:127-129`, shortcut target `src/linux/app.rs:70`). There is **no compositor-specific code** — this is a written law in their AGENTS.md: "one general Wayland path (portals + wl-copy + wtype/RemoteDesktop; no compositor-specific code, raw input devices, or **uinput**)" (`AGENTS.md:39`).

**Session split** (`src/linux/paste.rs:400-410`): `LinuxSession::detect()` → X11 → in-process `x11-clipboard` store + XTEST `fake_input` chord; Wayland → `WaylandKeys`, chosen lazily at the first paste (`:140-149`):

- **wtype** iff the compositor advertises `zwp_virtual_keyboard_manager_v1` (probed via a real `wayland_client` registry walk, `:238-270`) **and** `wtype` is on PATH with the exec bit (`:233-235`, `on_path_in :276-283`).
- **RemoteDesktop portal** (`org.freedesktop.portal.RemoteDesktop`) everywhere else — KWin, Mutter (`:144-148`, `src/linux/remote_desktop.rs`). The portal sends `NotifyKeyboardKeycode`/`NotifyKeyboardKeysym` events after reading the desktop keymap (`remote_desktop.rs:180-208`); approval is once, persisted as an owner-only restore token (`remote_desktop.rs:375-385`). Session reuse with idle-close after 15s (`PORTAL_IDLE :45`, `close_when_idle :106-127`).

No `dotool`/`ydotool`/`xdotool`/`enigo` anywhere on Linux — uinput tools are deliberately excluded (AGENTS.md law above).

**The paste sequence** (`paste_as`, `src/linux/paste.rs:640-689`):

1. `settle.wait()` — wait out the previous paste's 100ms clipboard-reservation window (`src/paste/settle.rs:21`, gate `:47-58`). The gate marks the paste "posted" and only the *next* clipboard write/shortcut waits; a lone paste returns immediately (`:674-678`: "A bounded settling policy, not an ACK").
2. Snapshot/restore bookkeeping under a lock: adopt a pending restore's original if the clipboard still holds the last paste; else snapshot now. If snapshot fails, log info and **proceed without restore** (`:659-672`).
3. `send_paste` (`:691-711`): Wayland — spawn `wl-copy --type text/plain;charset=utf-8`, feed stdin non-blocking with a 3s deadline and cancellation, SIGKILL the whole process group on failure "so a failed wl-copy must not claim the clipboard later" (`run_helper :979-1047`, kill at `:1039-1045`); X11 — `clipboard.store(...)` then a fixed 60ms sleep (`:821-824`).
4. **Wait for held modifiers** before the chord: X11 polls the server's modifier mask (query_pointer) and hex's own shortcut keys, up to `MODIFIER_WAIT_LIMIT` = 2s, then pastes anyway with a warning (`:884-899`, `:948-977`). Comment cites #733 (XWayland stale modifier state) and #86-93 (Hyprland adds held physical modifiers to wtype's virtual modifiers — a still-held Alt turns Ctrl+V into Ctrl+Alt+V). Wayland waits via `ShortcutKeys::settle` (`:705`).
5. Send Ctrl+V: wtype with the **padded keymap workaround** (`chord_keys :909-946`): releases `evdev-1` placeholder keysyms (`U2460…`) first so `-k v` lands on the real evdev code 47 — bare `-k v` made Hyprland read Ctrl+Shift+**Escape** and a user bind swallowed the paste (#444); a trailing `VoidSymbol` press keeps GTK3's reverse keymap lookup working (#28).
6. Portal path timing: 150ms after the clipboard write so Mutter hands the new selection over before Ctrl+V (#578), 250ms after a fresh approval dialog (`PORTAL_CLIPBOARD_SETTLE :39`, `PORTAL_FOCUS_SETTLE :36`, applied `:175-198`).
7. Outcome: chord error → `clear_pending()` — the restore is cancelled and **the transcript stays on the clipboard** (`:679-682`), and the error is rewritten by `copied_only()` (`:336-350`): *"Copied to the clipboard; press Ctrl+V to paste. Automatic paste needs the desktop's RemoteDesktop portal (…), or wtype with a compositor offering the virtual keyboard protocol: {error}"*. Success → commit generation and schedule restore.

**Clipboard restore** (`src/paste/clipboard_restore.rs` + `schedule_restore :716-737`): a shared generation-guarded policy for all three OSes. 500ms (`CLIPBOARD_RESTORE_DELAY :11`) after the chord, a thread decides: `Restore` only if the clipboard **still holds our paste**; `ChangedExternally` (user copied something meanwhile) → leave it, debug-log; `Superseded`/`NothingToRestore` → skip. Restore failure logs `warn!`. Snapshots are **full-fidelity**: every offered MIME pair on Wayland, every X11 target/format on X11 (`Snapshot` enum, `src/linux/clipboard.rs:42-49`), including `image/png` pastes (`paste_png :630`). On GNOME (no data-control protocol) there's a Labs opt-in to restore through XWayland (`clipboard.rs:686-735`), and clear-without-`wl-copy` is refused because restoring empty would fail (`paste.rs:490-505`).

**Verification of delivery**: none is claimed. Hex never asserts the chord landed; delivery failures surface as errors + HUD notice. There's no read-back of injected keys (matches VoxiX's `Unverified` honesty; hex just doesn't have an intermediate "tool exited 0 but unverified" state — a wtype/portal chord either errors or is treated as done).

**Missing-tool guidance** (`:285-334`): `missing_wayland_helper()` produces fixed copy — *"wl-copy is not installed. Install the wl-clipboard package…"* / *"wtype is not installed, so Hex copies your words and you press Ctrl+V…"* — shown in Settings and `hex status` (`listener_warning :309-314`), and `require_wl_copy()` fails before spawning a helper that isn't there.

**Terminal handling**: user-controlled, not app-detected — a global `paste_with_shift` setting (default false, `src/app_settings.rs:386,525`, live-toggled into the worker at `src/linux/dictation.rs:549`) flips every paste chord to Ctrl+Shift+V, and the `TerminalPaste` dictation flavour does it per-shortcut. Only the Paste chord reads the preference; Ctrl+A/Ctrl+C never do (`chord_keys :913-914`).

**Labs that bypass the chord entirely** (`docs/linux.md:15-30`):
- *Live typing* (`src/linux/live_typing.rs`): takes the `zwp_input_method_v2` seat when capture becomes intentional, shows provisional words as preedit, commits final text through the input method — no clipboard, no Ctrl+V. Falls back to paste when: no protocol (KWin/Mutter), fcitx/ibus holds the seat, field has no active text input, text is multi-line, or compositor timeout. Docs flag it "has **not** been verified on a real compositor yet".
- *Typed text* (`src/linux/typed_text.rs`): Ctrl+A → Ctrl+C → transform → Ctrl+V replace, with 500ms-post-paste clipboard restore; refuses terminals ("its Ctrl+V would become Ctrl+Shift+V").

### 1.2 macOS

`src/paste/macos.rs` + `src/paste.rs`. Order of operations in `insert_text` (`macos.rs:276-332`):

1. **`ensure_keystroke_access()` BEFORE any clipboard touch** (`:281`): macOS 27.3 split key-event posting out of Accessibility; a process without the grant gets ⌘V silently dropped, "which would otherwise look like a paste that landed". Refusal message `POST_EVENT_REFUSED` (`src/paste.rs:44-46`) is always shown in the HUD even with failure notices off (`src/rune_ui/live_text.rs:279-283`).
2. `settle.wait()`, `note_paste()` (pasteboard generation bump), continuation join.
3. **App-specific typing instead of pasting** (`typing_for_frontmost :481-498`): remote-desktop clients get `Typing::Paced` (per-character CGEvent typing with the frontmost app watched at each character, stopping if focus moves away, `:333-363`); Chromium 155/156 clipboard race gets `Typing::Burst`. Multi-line text into a typing-required app is refused (can't type line breaks).
4. Otherwise clipboard ⌘V: changeCount-based snapshot, generation-guarded 500ms restore (`:470-486`).
5. `CopyOnly` mode leaves text on the pasteboard with no restore; `Send`/`Return` implement YOLO auto-submit (`PasteMode :57-70`).

### 1.3 Windows

`src/windows/paste.rs:248-385`, `SendInput` chord after `arboard` write:

- Foreground window classification (`Foreground::read :122-161`): **shell** (Explorer/taskbar) → don't send a chord at all, keep transcript on clipboard, warn (`:344-363`); **remote desktop clients** (`mstsc`/`msrdc`, `:39-41`) → 400ms pre-paste delay and 3s restore delay; **java/javaw** → plain Ctrl+V even with terminal paste on (`:50-56`).
- Clipboard marked `exclude_from_history().exclude_from_cloud()` so the transient transcript never appears in Win+V history or cloud sync (#851, `:335-342`).
- `clipboard_sequence()` re-checked after preparation — abort if the clipboard changed under us (`:289-295`).
- Snapshot failure → proceed without restore, warn (`:279-287`). `SendInput` rejection (elevated window/security software, #2975) → keep transcript on clipboard, `WINDOWS_PASTE_BLOCKED` HUD notice always shown (`src/paste.rs:55-66`).

---

## 2. Comparison table

| Aspect | hex (Linux focus) | VoxiX |
|---|---|---|
| **Default mechanism** | Clipboard write + Ctrl+V chord, always (`src/linux/paste.rs:640-711`). Typing exists only as macOS app-specific fallback and Linux labs. | `PasteMethod::Direct` default on Linux (`core/src/settings.rs:200-209`): types via kwtype/wtype/dotool/ydotool/xdotool or enigo (`core/src/clipboard.rs:447-538`), no clipboard round-trip. Chord methods opt-in. |
| **Wayland chord transport** | `wtype` (registry-probed virtual-keyboard protocol) or **RemoteDesktop portal** (KDE/GNOME, restore token) (`src/linux/paste.rs:140-211`) | wtype → dotool → ydotool (all uinput/spawn-based) then enigo-X11 fallback; on GNOME/KDE without tools: warn only, no delivery (`core/src/clipboard.rs:392-442`) |
| **Protocol detection** | Real `wl_registry` query for `zwp_virtual_keyboard_manager_v1` and data-control globals (`src/linux/paste.rs:238-270`, `src/linux/clipboard.rs:711-712`) | Desktop-name inference: `!is_kde_wayland() && !is_gnome_wayland()` (`core/src/utils.rs:152-153`) |
| **Clipboard write** | In-process `x11-clipboard` store (X11) / `wl-copy` helper with deadline+cancellation+process-group kill (`src/linux/paste.rs:691-711,979-1047`) | arboard write + `wl-copy` + direct `xclip`/`xsel` write, triple-write (`core/src/clipboard.rs:146-164,712-846`) |
| **Write verification** | 60ms sleep after X11 store (`:824`); wl-copy parent exits after selection installed (`:703`) | **Read-back convergence loops**: arboard read 300ms + X11 `xclip -o` poll 500ms before chord (`core/src/clipboard.rs:173-193,848-863`) — stronger than hex |
| **Held-modifier handling** | Explicit wait, 2s cap, server mask + own-shortcut tracking, then proceed with warning (`src/linux/paste.rs:884-899,948-977`) | None before chord; 100ms modifier hold floor inside the enigo chord (`core/src/input.rs:205-229`) + Linux ≥100ms pre-chord sleep (`core/src/clipboard.rs:198-201`) |
| **wtype invocation quirks** | Placeholder keysym padding so `-k v` maps to real evdev code (Hyprland #444, GTK3 #28) (`:909-946`) | Bare `-M ctrl -k v -m ctrl` (`core/src/clipboard.rs:867`) — the pattern #444 broke |
| **Settle/restore timing** | 100ms post-key clipboard reservation gate (next write waits, paste returns immediately) + 500ms background restore (`src/paste/settle.rs:21`, `clipboard_restore.rs:11`) | Blocking: ≥500ms (Wayland) / ≥200ms (X11) sleep inside the paste call before restore (`core/src/clipboard.rs:217-228`) |
| **Restore guard** | Generation guard; restore only if clipboard still holds our paste; external change → leave it (`clipboard_restore.rs:20-27`, `:720-735`) | Unconditional restore of saved text/image after delay; restore convergence checked but no external-change guard (`core/src/clipboard.rs:234-256`) |
| **Snapshot fidelity** | All MIME formats (Wayland) / all X11 targets incl. PNG (`src/linux/clipboard.rs:42-49`) | Text + image only, via arboard; no X11 image restore (`core/src/clipboard.rs:104-112,258-264`) |
| **Chord failure handling** | Any failure: cancel restore, **transcript stays on clipboard**, error rewritten to "press Ctrl+V … install X" (`src/linux/paste.rs:336-350,679-682`) | Only `ENIGO_UNAVAILABLE` keeps transcript; other chord failures restore saved clipboard over it (`core/src/clipboard.rs:56-58,209-215,285-296`) |
| **Delivery verification** | Not attempted on Wayland; errors surface via HUD notice (failure-notices lab; hard refusals always shown, `src/rune_ui/live_text.rs:279-283`) | `PasteOutcome{Delivered,Unverified,Failed}` — chord exit-0 honestly `Unverified` with once-per-process guidance (`core/src/clipboard.rs:63-93`) |
| **Terminal handling** | User setting/flavour → Ctrl+Shift+V chord (`src/dictation.rs:127-129`); no app sniffing on Linux | User-selected method incl. `CtrlShiftV` and `ShiftInsert` (`core/src/settings.rs:149-157`); no app sniffing |
| **GNOME/KDE coverage** | Portal chord works natively (one-time dialog); no uinput needed (`remote_desktop.rs`) | Cannot deliver chord without dotool/ydotool + `input` group; warns with setup guidance incl. `uinput_writable()` probe (`core/src/clipboard.rs:336-379`) |
| **Chord-free delivery** | Labs › Live typing via `zwp_input_method_v2` (wlroots; unverified upstream) | Direct typing via tools (different mechanism, always on) |
| **Extras** | Paste continuation joining, YOLO Return, PNG/file-URI pastes, keep-on-clipboard lab, `hex status`/Settings helper warnings | `PasteMethod::None`/`ExternalScript`, append-trailing-space, per-tool override with loud unsupported-tool errors (`core/src/clipboard.rs:449-496`), receipt-sequenced `paste_tx` mac/win (`core/src/paste_tx/mod.rs:194-209`) |

macOS/Windows aren't VoxiX's focus here; note that VoxiX's `paste_tx` (receipt-sequenced restore, `core/src/paste_tx/`) is conceptually the same idea as hex's macOS changeCount-ACK restore, and hex's Windows shell→copy-only + exclude-from-history behaviors have no VoxiX counterpart.

---

## 3. What hex does that VoxiX doesn't

1. **RemoteDesktop portal chord delivery** (`src/linux/remote_desktop.rs`) — real Ctrl+V into native GNOME/KDE Wayland apps with zero uinput setup, at the cost of a one-time portal dialog + persistent restore token. VoxiX's GNOME/KDE story ends at a warning telling the user to install dotool and join the `input` group (`core/src/clipboard.rs:360-377`).
2. **`zwp_input_method_v2` live typing** (`src/linux/live_typing.rs`) — protocol-level text commit with preedit; immune to wtype keymap quirks, chord races, and clipboard clobbering. Upstream marks it unverified on real compositors, so treat it as a proven *design*, not a proven implementation.
3. **Modifier-release wait before the chord** (`src/linux/paste.rs:948-977`) — hex holds the paste while any modifier reads as held (its own shortcut keys or the server mask), capped at 2s, with a warn-and-proceed escape. This addresses exactly the race VoxiX's 100ms hold floor mitigates probabilistically.
4. **wtype keymap padding** (#444/#28, `:909-946`) — VoxiX's chord args (`core/src/clipboard.rs:865-881`) are the pre-fix pattern; on Hyprland a bind on Ctrl+Shift+Escape (or the layout mismatch generally) can swallow the chord.
5. **Transcript-preserving failure semantics for every chord failure** — cancel the pending restore, leave words on the clipboard, rewrite the error into an actionable "press Ctrl+V / install X" message (`:336-350,679-682`). VoxiX restores the old clipboard over the transcript unless the failure is specifically `ENIGO_UNAVAILABLE` (`core/src/clipboard.rs:56-58`).
6. **External-change guard on restore** (`clipboard_restore.rs:20-27`) — if the user copies something during the 500ms window, hex stands down. VoxiX would clobber it.
7. **Settle gate instead of blanket sleeps** (`src/paste/settle.rs`) — a lone paste returns instantly; only the *next* clipboard write waits out the 100ms window. VoxiX blocks ≥500ms in every clipboard-mode paste.
8. **Full-MIME clipboard snapshots** — images, uri-lists, and arbitrary formats survive a paste (`src/linux/clipboard.rs:42-49`); VoxiX preserves text+image only.
9. **Hardened helper subprocesses** — non-blocking stdin, deadline, cancellation, process-group SIGKILL so a killed `wl-copy` can't claim the clipboard later (`:979-1047`).
10. **Windows/macOS app-aware behaviors**: shell→copy-only, remote-desktop timing, Java plain-Ctrl+V, Win+V/cloud exclusion, Chromium clipboard-race typing, macOS 27.3 pre-flight refusal (§1.2-1.3).
11. **Precise Wayland capability probing** via registry globals rather than desktop-name matching.

## 4. What VoxiX does that hex doesn't

1. **Direct typing as the default** — no clipboard write at all, so no clobbering race, no Win+V/cloud pollution risk, and no dependence on wl-copy/wtype being installed. Hex never types dictation text on Linux (outside labs).
2. **X11 clipboard read-back verification** (`wait_for_x11_clipboard_text`, `core/src/clipboard.rs:848-863`) before the chord and after restore. Hex trusts its in-process store + 60ms sleep.
3. **`uinput_writable()` probe and per-desktop chord-tool guidance** (`core/src/clipboard.rs:336-379`) — distinguishes "tool missing" from "tool present but uinput denied"; hex's messages only cover missing packages.
4. **Per-tool user selection with loud failure** — a chosen-but-unusable tool errors with why (wtype on KDE/GNOME, kwtype off KDE, xdotool on Wayland) instead of silently typing nothing (`core/src/clipboard.rs:449-496`). Hex has no tool picker by design.
5. **`PasteOutcome::Unverified` as a first-class, honestly-reported state** (`core/src/clipboard.rs:63-93`); hex's model is binary (error or done).
6. **Method breadth**: `ShiftInsert`, `None`, `ExternalScript`, per-platform `reliable_paste` transaction (`paste_tx`) — hex has none of these; conversely hex has YOLO/Return and paste-joining, which VoxiX lacks.
7. **Configurable delays** (`paste_delay_ms`/`paste_delay_after_ms`); hex's timings are fixed constants.

## 5. Worth considering (observations only — no implementation)

- **Adopt hex's wtype padding** if any chord-method user on Hyprland reports swallowed/dropped pastes — VoxiX's exact arg pattern is the one hex fixed (#444). Low-cost, targeted.
- **Modifier-release wait before chord** — cheap, bounded (hex caps at 2s with warn-and-proceed); removes the need for VoxiX's probabilistic hold floor in the chord path.
- **Keep-transcript-on-clipboard on any chord failure** + "press Ctrl+V to paste" error text — aligns failure semantics across all failure causes, not just missing-backend. One-line-ish change to `should_restore_clipboard` + message mapping.
- **External-change guard before restore** — read back and compare before writing the saved content; prevents clobbering user copies made during the delay window.
- **Return-fast paste with background restore** — move the post-chord sleep onto a thread (VoxiX already does this in `paste_tx`; extending the pattern to Linux clipboard pastes cuts perceived latency ~500ms/paste).
- **RemoteDesktop portal** is the only known way to deliver a *chord* into native GNOME/KDE Wayland apps without uinput privileges — the capability gap vs hex is real, but the implementation (portal D-Bus, restore tokens, keymap encoding, session lifecycle) is a project, not a patch. VoxiX's Direct default largely sidesteps the need (Direct types into native Wayland apps via wtype on wlroots and kwtype on KDE; GNOME still lacks a Direct tool — that residual gap is where hex's portal shines).
- **Registry-based protocol probing** (`wayland_offers`) would make `virtual_keyboard_protocol_available()` exact instead of name-based; useful if a non-KDE/GNOME compositor without the protocol shows up (COSMIC, older KWin).
- Hex's uinput ban is an upstream policy choice (security/simplicity), not evidence VoxiX's dotool/ydotool path is wrong — VoxiX covers wlroots+X11+anything-uinput with one mechanism, at the cost of the `input` group requirement.

## Sources

- hex clone: `/tmp/opencode/hex-src` (anomalyco/hex, default branch, shallow, cloned 2026-12-02). Key files: `src/linux/paste.rs`, `src/linux/clipboard.rs`, `src/linux/remote_desktop.rs`, `src/linux/live_typing.rs`, `src/linux/dictation.rs`, `src/paste.rs`, `src/paste/{clipboard_restore,settle,macos}.rs`, `src/windows/paste.rs`, `docs/linux.md`, `AGENTS.md` (§39 Wayland boundary).
- VoxiX: `core/src/clipboard.rs`, `core/src/settings.rs`, `core/src/input.rs`, `core/src/paste_tx/`, `core/src/utils.rs`.
