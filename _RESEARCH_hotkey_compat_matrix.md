# VoxiX Hotkey + Paste Compatibility Matrix — cross-platform research

> READ-ONLY research deliverable. Every external claim carries a citation `[S#]` → `## Sources`.
> Repo claims carry `file:line` references (verified against the tree as of 2026-12-01).
> Items marked **(verify)** are plausible but lacked a second source at write time — do not ship them as fact.

---

## 1. Executive summary (where VoxiX stands today)

1. **Solid**: Hyprland Wayland (passive evdev trigger + verified runtime consuming sink + health check + Blocked banner — `core/src/shortcut/linux_hotkey_sink.rs`), macOS (CGEventTap `Default` consumes; Secure-Input shadow fallback `core/src/secure_input.rs`), Windows (LL hooks consume), Linux X11 (Tauri/global-hotkey `XGrabKey` consumes; `mod.rs:60-68` forces Tauri on X11).
2. **Silent leak risk #1 — GNOME Wayland <48**: Tauri backend falls through to X11/XWayland grabs that Mutter ignores → dictation fires and the key leaks into the focused app (the exact two-observers failure `_PLAN_hotkey_wayland.md` RC8 describes). Must become a Blocked banner.
3. **Silent leak risk #2 — sway/niri/river/labwc/wayfire/COSMIC**: passive trigger works (evdev), but VoxiX cannot apply a consuming bind; `build_linux_sink_info` only prints a suggested config line (`linux_hotkey_sink.rs:2930-2947`) and the binding stays **live and leaky** instead of Blocked.
4. **Paste breaks** on GNOME & KDE Wayland native apps unless dotool/ydotool (GNOME) or kwtype (KDE) are installed: wtype requires `zwp_virtual_keyboard_manager_v1`, which Mutter/KWin/Muffin/Weston/Gamescope do not implement (`core/src/utils.rs:152` already encodes this). The chord path has the same gap (`core/src/clipboard.rs:350-362`).
5. **Suspected non-US-layout bug (confirmed class, flag for fix)**: the Hyprland sink binds by **keysym** (`linux_hotkey_sink.rs:394` maps `/`→`slash`) while the trigger matches by evdev **keycode** (`voxix-keys/src/platform/linux/keycode.rs:112`). On AZERTY/QWERTZ there is no unshifted `/`: the sink never consumes (`SUPER+slash` requires a SHIFT level the modmask doesn't include) and the trigger fires on the physical US-slash position, which types `!`/`§` on AZERTY. Details in §4.
6. **Works everywhere else by design**: evdev passive listener sees every keyboard (incl. keyd/xremap/kmonad remapped streams) with `input`-group access; ydotool/dotool paste below the compositor on any Wayland; X11 paste via xdotool; macOS paste via Accessibility/CGEventPost; Windows via SendInput-class hooks.

---

## 2. The big matrix

Columns: **(a)** register user-chosen global hotkey · **(b)** consume/suppress so it never reaches the focused app · **(c)** reliable paste/type mechanism · **(d)** known DE conflicts · **(e)** what must fail closed (Blocked banner) vs what genuinely works today.

| # | Environment | (a) register | (b) consume | (c) paste | (d) conflicts | (e) status today |
|---|---|---|---|---|---|---|
| 1 | **macOS 13–26, Intel + AS** | CGEventTap (`kCGEventTapOptionDefault`) or Carbon `RegisterEventHotKey`; needs Accessibility (tap) + Input Monitoring (KeyDown/KeyUp delivery) [S1][S2][S3][S4] | **Yes** — active tap may pass/modify/discard; VoxiX uses `Default` (`voxix-keys/src/platform/macos/listener.rs:464-474`) [S5] | Accessibility → CGEventPost (enigo) — silent-fail without permission [S6] | Cmd+Space (Spotlight), Cmd+`` ` ``, Globe/Fn (dictation/emoji/input-source), F5 mic key (two keycodes: 96 & 176) [S7][S8]; Sequoia 15.0 blocked option-only custom shortcuts in sandboxed apps, reverted 15.2 [S9] | Works; banner needed for Secure Input (VoxiX already shadows; `secure_input.rs`) |
| 2 | **macOS + Secure Input (password fields, Terminal SKE)** | Tap keeps "existing" but stops receiving KeyDown/KeyUp (FlagsChanged still flows) [S10][S11] | N/A — tap starved system-wide, "no way to recover" [S10] | Still fine | Enpass/1Password/etc. can hold Secure Input for hours [S11] | VoxiX polls `IsSecureEventInputEnabled` and shadow-registers keyed bindings via Carbon (`secure_input.rs:1-118`) — genuinely working, keep |
| 3 | **macOS VMs as host (Parallels/Fusion/UTM)** | Same as macOS | Same | Same | Parallels "Send macOS system shortcuts" intercepts chords before guest; full-screen capture; UTM/QEMU key swap settings [S12][S13]; **host tap sees guest-bound keys too** (macOS merges all input; when VM captures keyboard, host CGEventTap still fires) — false-trigger risk **(verify in test matrix)** | Works host-side; add VM-focused test |
| 4 | **Linux X11 — GNOME Xorg, KDE X11, XFCE, Cinnamon, MATE, Budgie** | `XGrabKey` passive grabs (Tauri/global-hotkey path; `mod.rs:60-68`) [S14][S15] | **Yes** — matching KeyPress goes only to the grabbing client; focused client gets nothing [S15][S16] | xdotool (XTEST) / ydotool — both reliable | Exact-modifier match only (NumLock/CapsLock are modifiers when ON — global-hotkey grabs all ignored-mods combos) [S17][S18]; DE shortcut daemons (gsd-media-keys, xfconf `xfce4-keyboard-shortcuts`) may already own the chord [S19][S20]; registration **fails loudly** if the keysym doesn't exist in the active layout (AZERTY `/`) | Works today; XGrabKey is keysym→keycode per current layout → non-US-layout registration gap (§4) |
| 5 | **Linux X11 — tiling: i3, bspwm, dwm, awesome, xmonad, openbox** | Same as #4 (WM-agnostic; grabs are server-side) | Yes | xdotool | WM config binds (`bindsym`) compete for the same chord — second grabber gets `BadAccess` [S21] | Works today |
| 6 | **Hyprland (Wayland)** — **DONE** | Passive evdev trigger (works under native Wayland focus) | **Yes** — runtime `bind SUPER, slash, exec, /bin/true`, exact-modmask+keysym, verified + 60 s health reconcile (`linux_hotkey_sink.rs`) [S22][S23] | wtype (Hyprland implements virtual-keyboard v1) [S24] | Exact match only: extra modifiers/shifted keysym leak (documented residual, `_PLAN_hotkey_wayland.md` RC8, option C) [S22] | Genuinely works; non-US-layout keysym mismatch is the open bug (§4) |
| 7 | **GNOME Wayland 48+** | Portal `org.freedesktop.portal.GlobalShortcuts` (xdg-desktop-portal-gnome since 48, refined 50); one-time consent dialog; persists in permission store [S25][S26][S27] | **Yes** — gnome-shell Grab/UngrabAccelerator (portal is "another player like gsd-media-keys"); the registered accelerator is consumed, Activated/Deactivated routed to app [S27][S28][S29] | dotool/ydotool (uinput) — wtype fails on Mutter [S24][S30] | Super = overlay key (mutter special-cases it) [S31]; GNOME custom shortcuts require a regular key (modifier-only refused) [S32]; consent dialog can be dismissed → silently denied (permission store) [S33] | **Fail-closed today is missing** → banner required for printable keys on GNOME Wayland (VoxiX currently leaks). Portal feasibility: high (see §8.3) |
| 8 | **GNOME Wayland <48** | No portal impl; XWayland XGrabKey ignored by Mutter (≥49 explicitly refuses) [S34] | No | dotool/ydotool | Same as #7 | **Must be Blocked banner** (currently silent leak) |
| 9 | **KDE Plasma Wayland (5.27/6.x)** | Portal GlobalShortcuts (xdg-desktop-portal-kde; fixes landed Plasma 6.0) or KGlobalAccel D-Bus [S35][S36] | **Yes** — KWin + KGlobalAccelD "eat up the shortcut and fire a global shortcut instead of sending it" [S37] | kwtype (KWin fake-input, KWin-only) or dotool/ydotool [S38][S39] | Meta alone = Application Launcher (`ModifierOnlyShortcuts`/kglobalshortcutsrc) [S40]; Plasma 6.8 normalizes modifier-only chords differently (OpenWhispr Ctrl+Super regression) [S41]; keysym/layout bugs: Bug 375518 (AZERTY `Ctrl+/` records as `Ctrl+Shift+:`), Bug 453661 (multi-layout) [S42] | Works today (Tauri impl via portal on KDE Wayland per global-hotkey PR #172 path [S43]); banner needed if portal session fails |
| 10 | **sway** | `bindsym` can be issued at runtime via `swaymsg` (IPC) — "expected to be used with bindsym or at runtime through swaymsg(1)" [S44][S45] | Yes — compositor bindsym `exec /bin/true` consumes (same mechanism as Hyprland sink) [S45] | wtype (sway implements virtual-keyboard v1) [S24] | keysym binds are layout-dependent (sway #2999, #8275); `--to-code` exists [S46] | **Feasibility HIGH** (VoxiX already generates `bindsym … exec /bin/true` lines, `linux_hotkey_sink.rs:415-436`); today: banner-only, binding live+leaky |
| 11 | **niri** | No GlobalShortcuts portal backend of its own; discussion says portal support "implemented in #4744, needs xdg-desktop-portal-gnome + gnome-control-center" while a tracker says xdp-gnome's provider is missing on niri — **conflicting reports, probe at runtime** [S47][S48][S49]; `xx-hotkey-v1` client protocol upstreamed in wayland-protocols but **no compositor ships it** yet [S50]; vicinae-hotkey-v1 PR open [S51] | Same as (a) | wtype (niri implements virtual-keyboard v1) [S24] | niri refuses modifier-only binds natively [S52] | Fail-closed banner (printable) unless portal probe succeeds |
| 12 | **river** | Runtime binds via `riverctl map normal Mod4+Shift F spawn …` (IPC, no reload) [S53]; `river-xkb-bindings-v1` protocol exists for xkb-based bindings [S54] | Yes via `riverctl map … spawn /bin/true`-style bind | wtype (river implements virtual-keyboard v1) [S24] | — | Feasible; today banner-only |
| 13 | **labwc / wayfire** | Config file only (`rc.xml` / `wayfire.ini`); labwc reloads on signal, not per-bind IPC [S55] | Yes (config binds) | wtype (both implement virtual-keyboard v1) [S24] | — | Fail-closed banner + config-line guidance (VoxiX already prints sway/niri lines; extend to labwc/wayfire) |
| 14 | **COSMIC (cosmic-comp)** | GlobalShortcuts portal **not shipped**: Fedora 44 + cosmic 1.6.0 test shows running portal does not expose it; a community impl exists as PR/patch, not merged [S56][S57] | No (until portal ships) | wtype (cosmic-comp implements virtual-keyboard v1) [S24][S58] | COSMIC matches custom shortcuts by physical position (layout-independent) [S59] | Fail-closed banner for printable keys; evdev trigger still works |
| 15 | **gamescope / Steam Deck** | No global-shortcut API; Steam owns Steam+X etc.; Steam Input overlay [S60][S61] | No (only Steam's own) | **wtype fails** (gamescope lacks virtual-keyboard v1) [S24]; ydotool/dotool uinput is the only path **(verify on Deck: uinput perms on SteamOS)** | Steam+X virtual keyboard, Steam Input chords | Fail-closed banner for paste; evdev trigger works but Steam-mode hotkeys (chords) unavailable |
| 16 | **Cinnamon Wayland (Linux Mint, experimental)** | DE custom shortcuts (X11-style gsettings) broken for lone Super/Menu keys; portal status unclear [S62] | X11-session behavior only | wtype fails (Muffin lacks virtual-keyboard v1) [S24]; ydotool works | Mint Wayland session is experimental; X11 default | Treat like GNOME<48: banner for printable on Wayland session |
| 17 | **XFCE/MATE/Budgie on X11** | XGrabKey via Tauri (as #4) + DE daemons (xfconf, mate DA) [S19] | Yes | xdotool | xfconf shortcut XML desync issues [S19] | Works |
| 18 | **QEMU/KVM + virt-manager (guest)** | Guest sees clean PS/2/virtio-keyboard; virtio sends Linux evdev codes [S63][S64] | Per guest compositor (rows 4–14 apply) | wtype/ydotool inside guest per its compositor; virtio-keyboard exposes standard keymap | `virtio_input_handle_event: unmapped key/button` logs for exotic keys on PS/2 [S65]; hardcoded host-switch = both Ctrls [S63] | Guest-side stack works per compositor; PS/2 default loses extended keys |
| 19 | **VirtualBox (guest)** | Same as #18 | Per guest | ydotool/wtype per guest compositor | Host key (Right Ctrl) captured first; some host combos never reach guest [S66]; stuck-modifier bugs (Alt/Super) [S67] | Guest-side works; recommend docs: release Host key, autostick-keys |
| 20 | **VMware Workstation/Fusion (guest)** | Same as #18 | Per guest | ydotool/wtype | evdev→AT scancode remap issues (RedHat Bug 476358), stuck key-release, xkeymap.keycode overrides [S68][S69] | Guest-side works; keycode quirks affect non-US layouts more |
| 21 | **Hyper-V (guest)** | Same as #18; default sends Win-combos to host — set Keyboard "Use on the virtual machine" [S70] | Per guest | ydotool/wtype | Enhanced session = RDP path (own key routing) [S70] | Works after keyboard setting; note in docs |
| 22 | **Linux guest under macOS (UTM/Parallels)** | Guest evdev sees the VM's virtual keyboard; **Apple Virtualization framework mis-maps ISO keys** (French `#/@` dead, German `<` missing) [S71][S72] | Per guest | ydotool/wtype in guest | Parallels may send host shortcuts to guest instead; UTM key-swap options [S12][S13] | Works with QEMU backend; Apple-VF backend breaks ISO punctuation keys |
| 23 | **Windows 10/11 (x64, ARM)** | `RegisterHotKey` (Tauri plugin) or LL hooks (voxix-keys) [S73] | Yes (both consume; hooks return non-zero) [S74][S75] | SendInput/enigo | Win+key reserved by OS [S76]; F12 reserved for debugger [S73]; VK_OEM_* are **layout-dependent** — VoxiX already falls back to scan codes (`windows/keycode.rs:190-212`) | Works; add IME-chord test (`ctrl+space` conflicts with CJK IME toggles **(verify)**) |

---

## 3. Per-platform detail

### 3.1 macOS

- **Permission model.** An active `CGEventTap` (`kCGEventTapOptionDefault`) is what VoxiX uses (`voxix-keys/src/platform/macos/listener.rs:464-474`). Tap creation requires the Accessibility grant in practice; **receiving** KeyDown/KeyUp through a tap additionally requires Input Monitoring (`kTCCServiceListenEvent`). Evidence that these are separable failure modes: VoiceInk #735 — with Accessibility granted but Input Monitoring missing, `tapCreate` succeeds, only `flagsChanged` arrives, and the shortcut silently never fires [S2]. `IOHIDCheckAccess(kIOHIDRequestTypeListenEvent)` vs `…PostEvent` are distinct checks [S3]. Apps using Carbon `RegisterEventHotKey` need **no permission at all** — but that API fires only when the frontmost app doesn't consume the event and cannot override system shortcuts [S4][S1]. VoxiX's dual-backend design (CGEventTap primary + Carbon shadow for Secure Input) is exactly the competitor-recommended three-tier pattern [S1].
- **Secure Input.** While any process enables secure event input, macOS stops "passing keyboard events to any intercept process" — every CGEventTap is starved system-wide and the tap still reports healthy [S10][S11]. VoxiX already detects it (`IsSecureEventInputEnabled`, `secure_input.rs:110-118`), refuses recording during it, and shadow-registers keyed bindings through the Carbon path — the correct architecture per Ghostty's analysis [S10].
- **Tap liveness.** macOS disables a tap on callback timeout (`kCGEventTapDisabledByTimeout` / `…ByUserInput`); the callback must re-enable via `CGEventTapEnable` [S77]. VoxiX handles both pseudo-events and re-enables in `event_tap_callback` (repo; also avoids the ipc-voucher leak from polling, `listener.rs:536-545`).
- **Fn/Globe/Dictation.** The mic/dictation key on the function row emits macOS virtual keycode `0xB0` (176) and the Globe/Fn emits `0xB0` only when configured for dictation; function-row keys have **two** codes depending on "Use F1… as standard function keys" (F5 = 96 standard, 176 media) — a hotkey app that wants F5 must register both [S8]. VoxiX models this as `Key::Dictation` with an `MaskSecondaryFn` caveat (`types/key.rs:151-163`). Holding fn alone produces FlagsChanged (keycode 63), not KeyDown — dictation apps detect it via the secondary-fn flag and optionally swallow it [S7].
- **Intel vs Apple Silicon, macOS 13/14/15/26.** No behavioral difference in the tap APIs themselves; version-sensitive changes are: Sequoia 15.0's sandboxed-app ban on option-only/shift-only custom shortcuts (reverted in 15.2) [S9], and macOS 26.3's permission-validation tightening (CVE-2026-20601) [S78]. VoxiX repo comments record empirical verification on macOS 26.5 (`TapRunLoop::stop` behavior). App-Store sandbox rejects `CGEventTap` entirely (`tap_create` → nil) — irrelevant for VoxiX's notarized distribution but relevant if MAS is ever targeted [S1].
- **VM guests on macOS.** Parallels intercepts macOS system shortcuts before the guest unless "Send macOS system shortcuts: Always" is configured; Fusion has per-VM shortcut tables; UTM/QEMU has key-swap options (Ctrl↔Cmd, Cmd↔Option) [S12][S13]. **Host-side hazard:** macOS merges all keyboards into one event stream, so while the guest owns input the host CGEventTap still observes the chord → VoxiX on the host fires for keys meant for the VM. Needs a test scenario and possibly focus-filtering.
- **Paste.** enigo's CGEventPost path requires Accessibility and fails silently without it [S6]; VoxiX re-initializes Enigo at paste time when the grant lands (`clipboard.rs:44-51`). Clipboard-chord (Cmd+V) is the fallback; Direct typing is primary.

### 3.2 Linux X11

- `XGrabKey` establishes a **passive grab**: when the exact keycode+modifiers are pressed, the keyboard is actively grabbed until key release and the KeyPress is reported **only** to the grabbing client — the focused app never sees it [S15][S16]. This is why VoxiX forces the Tauri backend on X11 (`shortcut/mod.rs:60-68`).
- **Exact-modifier semantics.** "The keyboard is not grabbed and the specified key … is logically pressed when the specified modifier keys are logically down, **and no other modifier keys** are logically down" [S15]. NumLock/CapsLock/ScrollLock count as modifiers when ON, so correct clients grab the combo once per ignored-mods mask — global-hotkey does exactly this ("XGrabKey works only with the exact state (modifiers) and since X11 considers NumLock, ScrollLock and CapsLock a modifier when it is ON…" + `ignored_mods()` loop) [S17][S18]. Residual leak class identical to Hyprland's RC8: hold Shift during the chord and it's a different combo.
- **Multi-screen.** The grab is on a specific root window; classic multi-root (Zaphod) setups need one grab per screen. Modern XRandR single-root is unaffected. (Cite base: grab_window semantics [S15]; multi-root guidance **(verify)** — no primary source retrieved.)
- **Conflicts.** GNOME (Xorg) custom shortcuts and gsd-media-keys, XFCE xfconf (`xfce4-keyboard-shortcuts` channel) [S19], Cinnamon/MATE equivalents all grab chords through the same server; a second client's `XGrabKey` on an already-grabbed chord gets `BadAccess` [S21]. Note XRecord-based listeners (VoxiX's rdev fallback) still see keys consumed by grabs (kglobalaccel Bug 489113, as recorded in `_PLAN_hotkey_wayland.md` §3.0.3) — irrelevant for the XGrabKey trigger itself.
- **Paste.** xdotool XTEST [S79]; VoxiX chain: xdotool → ydotool (`clipboard.rs:363-375, 460-471`).

### 3.3 Linux Wayland — per compositor

- **Hyprland — DONE.** Runtime `bind` without the `n` flag consumes the exact modmask+keysym; `n` would pass it through in addition ("non-consuming … will be passed to the active window in addition"), `i` ignores modifiers (rejected for the sink: would eat intentional chords) [S22]. VoxiX applies `hyprctl keyword bind SUPER, slash, exec, /bin/true`, verifies via `binds -j` (`non_consuming:false`, exact arg), classifies conflicts over all matches, self-heals on `configreloaded`/socket-reconnect/60 s health check, and emits `hotkey-safety-changed` Blocked events (`linux_hotkey_sink.rs`). Hyprland additionally has the `hyprland_global_shortcuts_v1` protocol + `hyprctl globalshortcuts`/`bind … global, appid:name` dispatcher and the XDPH GlobalShortcuts portal [S80][S81] — a possible future replacement for the `/bin/true` sink, but note the protocol is "anonymous" (compositor owns which key triggers it), which conflicts with VoxiX's user-chosen-chord UX unless the user also binds it in Hyprland.
- **GNOME/Mutter.** No per-app grab API; the XDG GlobalShortcuts portal is implemented by xdg-desktop-portal-gnome **since GNOME 48** (MR !208 relies on gnome-shell Grab/UngrabAccelerator "making the portal another player like gsd-media-keys") [S25][S27][S29], refined in GNOME 50 (app-id via `Registry.Register`, xdg-desktop-portal ≥1.20/1.21) [S82]. The BindShortcuts dialog is the consent UX; dismissal/denial persists in the portal permission store and later register calls fail silently (clearable via `flatpak permission-reset <app-id>`) [S33]. Chromium/Electron shipped `GlobalShortcutsPortal` + enabled `GlobalShortcutsPortalPreferredTrigger` by default on Linux in 2026 [S83][S84]; Tauri's global-hotkey has an approved-but-unreleased Wayland portal backend (PR #172, ashpd-based, auto X11 fallback, portal-restart recovery) [S43]. On GNOME ≥49 even XWayland-side grabs are refused (focus-bound symptom) [S34]. **VoxiX feasibility:** portal backend is implementable now (KDE/Hyprland/GNOME 48+ covered by one ashpd path); consent dialog fits the "Blocked banner" story (pending consent ≠ denied, and portals can't distinguish the two today — surface both honestly [S85]). Paste: Mutter implements neither virtual-keyboard nor fake-input; dotool/ydotool (uinput) are the only Wayland-native-ish paths [S24][S30].
- **KDE/KWin.** KGlobalAccel is embedded in KWin on Wayland; KWin asks KGlobalAccelD whether to "eat up the shortcut and fire a global shortcut instead of sending it to the app" [S37]. The GlobalShortcuts portal in xdg-desktop-portal-kde translates portal requests to KGlobalAccel (fixed for the BindShortcuts-carrying-shortcuts protocol change in Plasma 6.0) [S35][S36]. Modifier-only chords: Meta alone = Application Launcher [S40]; Plasma 6.8 stores modifier-only chords in a normalized "modifiers + one modifier key" form that broke OpenWhispr's Ctrl+Super default [S41]. Layout bugs are upstream and keysym-shaped (Bug 375518: AZERTY `Ctrl+/` registers as `Ctrl+Shift+:`; Bug 453661: shortcuts break across layouts) [S42]. Paste: kwtype speaks KWin's privileged fake-input protocol (KWin-only) [S38][S39]; KWin may prompt for fake-input permission on first use [S39].
- **sway.** `bindsym` is usable at runtime through `swaymsg` ("The following commands cannot be used directly in the configuration file. They are expected to be used with bindsym or at runtime through swaymsg(1)" — and swaymsg executes any config command immediately) [S44][S45]. Runtime binds do not survive config reload (same trade as Hyprland's sink — VoxiX's health-check design applies). Portal: xdg-desktop-portal-wlr has **no** GlobalShortcuts implementation (open issue #240 since 2022); sway's own tracking issue proposes adopting `hyprland_global_shortcuts_v1`, rejected for now pending the standard [S86][S87]. **Conclusion: swaymsg runtime sink = feasible, recommended; portal = no.** Paste: wtype works [S24]. Layout: sway keysym binds are layout-dependent (#2999, #8275); `--to-code` converts [S46].
- **niri.** No `impl.portal.GlobalShortcuts` of its own; two trackers disagree (krytis: xdp-gnome provider missing on niri as of 2026-10; niri discussion #2775: "Implemented in #4744, needs xdg-desktop-portal-gnome and gnome-control-center"). Both a draft portal PR (#3587) and the `vicinae-hotkey-v1` client protocol PR (#4145) are open [S47][S48][S51]. niri rejects modifier-only binds [S52]. **Conclusion: runtime-probe the portal (`ListShortcuts`/`CreateSession` result) and banner otherwise; no file-based sink.** Paste: wtype works [S24] (a 2026 regression on some main-branch builds aside [S88]).
- **river.** `riverctl map normal Mod4+Shift F spawn …` works at runtime; `river-xkb-bindings-v1` exposes xkb-based bindings to clients [S53][S54]. Sink = runtime `riverctl map normal <mods> <key> spawn /bin/true`-style bind. Paste: wtype works [S24].
- **labwc / wayfire.** Config-file binds only; labwc reloads via signal [S55]. Provide the generated config snippet + Blocked banner (extend `sway_line`/`niri_line` pattern to labwc's `<keybind key="W-slash"><action name="Execute" command="/bin/true"/>`). Paste: wtype works [S24].
- **COSMIC.** GlobalShortcuts portal not shipped in cosmic 1.6.0 (verified on Fedora 44); a third-party implementation exists as PR only [S56][S57]. COSMIC's own custom shortcuts match by physical key position (layout-independent) [S59]. Paste: wtype works (cosmic-comp implements virtual-keyboard v1 — OpenWhispr issue #1987 verified) [S24][S58].
- **gamescope / Steam Deck.** No global-shortcut surface for third-party apps; Steam reserves Steam+X (virtual keyboard), Steam+Steam (mode switch) etc., and Steam Input overlays can disable input wholesale [S60][S61]. wtype cannot work (no virtual-keyboard v1) [S24]; uinput-based ydotool/dotool is the only injection path **(verify: SteamOS uinput permission)**. Fail-closed banner for paste; trigger via evdev works in Desktop Mode.
- **Cinnamon Wayland.** Experimental session; DE shortcut machinery is X11-shaped (lone Super/Menu bindings don't work under Wayland session) [S62]; Muffin lacks virtual-keyboard v1 [S24]. Treat as GNOME<48-equivalent.

### 3.4 VMs (guest side)

- **QEMU/KVM + virt-manager.** Default PS/2 keyboard loses exotic keys/buttons (`virtio_input_handle_event: unmapped key/button` in libvirt logs); adding a **virtio-keyboard** (which "basically sends linux evdev events over virtio") fixes extended keys and gives the guest a clean standard keymap [S63][S64][S65]. Host-switch is hardcoded to both Ctrls [S63]. Guest-side VoxiX then behaves exactly like bare metal for its compositor row.
- **VirtualBox.** Host key (Right Ctrl by default) is captured before the guest; some host combos never reach the guest; historical stuck-modifier bugs (Alt state not reset — fixed 4.2.14, but Super handling still flaky) [S66][S67].
- **VMware.** Known evdev↔AT scancode translation bugs (German pipe/arrow keys; RedHat Bug 476358 CANTFIX), stuck key-release/autorepeat (fixed 6.5.3 era; still recurs on Wayland hosts per Broadcom threads), `xkeymap.nokeycodeMap`/`xkeymap.keycode.*` overrides as workarounds [S68][S69].
- **Hyper-V.** Default routes Win-combos to the host; VM Settings → Keyboard → "Use on the virtual machine" redirects them; Enhanced Session uses the RDP input path (separate behavior) [S70].
- **Linux guest under macOS.** UTM's Apple Virtualization framework mis-maps ISO keys (French `#/@` key dead — code 0x0A vs 0x32 confusion; German `<` missing); Parallels/QEMU backends are correct [S71][S72]. Inside the guest, evdev+wtype/ydotool behave per the guest's compositor.
- **Guest-side general.** evdev listener + uinput paste both work in guests (uinput devices are ordinary kernel devices; the guest compositor sees them via libinput). Portal/consent flows also work but the guest needs a portal backend.

---

## 4. Layout / code-vs-keysym analysis — the suspected non-US-layout bug

### 4.1 What VoxiX does today

- **Trigger (voxix-keys):** all three platforms match by **physical position**. Linux maps evdev `KEY_SLASH`→`Key::Slash` with an explicit comment "Codes are layout-independent: they describe the physical key position" (`platform/linux/keycode.rs:1-12, 112`); macOS uses virtual keycode `0x2C` (`platform/macos/keycode.rs:54`); Windows maps VK_OEM_* with a **scancode fallback** because "their virtual keycodes move with the active layout" (`platform/windows/keycode.rs:93-104, 190-212, 385-439`).
- **Hyprland sink:** `hyprland_key("/")` → keysym name `slash`, bind string `SUPER, slash, exec, /bin/true` (`linux_hotkey_sink.rs:394, 326`). Hyprland resolves binds per the **first layout** in `kb_layout` (or symbol-matches at runtime with `resolve_binds_by_sym=1`) [S89].
- **X11 path:** global-hotkey converts the hotkey's keysym to a keycode **against the current keymap** at registration; a keysym absent from the layout fails registration loudly ("Unknown scancode for key", "Unable to find keycode for key") [S17].

### 4.2 The bug, precisely

On AZERTY (and de, it, es, pt, no, fr/bépo…): there is **no unshifted `/`**. `/` = Shift+`:` on AZERTY, Shift+7 on QWERTZ [S90][S91].

1. **Sink side (leak):** Hyprland's bind `SUPER, slash` resolves to a keycode whose `/` keysym lives on **level 2 (Shift)**. A `SUPER+slash` press therefore requires modmask `SUPER|SHIFT` while the bind has modmask `SUPER` — the bind can never fire, so `/` passes to the focused app while dictation fires (or the chord just types `/`). This exact failure is documented for Hyprland defaults on non-US layouts: omarchy #8603 — "`SUPER + SHIFT + SLASH` … `SUPER + slash` … dead entirely on `de`, `it`, `fr`, `pt`, `no`" with the xkb dump (`key <AE07> { [ 7, slash, braceleft …] }`) as proof [S90].
2. **Trigger side (wrong key):** `Key::Slash` = physical US-slash position. On AZERTY that position types `!`/`§`, not `/`. So if the user *records* the chord on an AZERTY keyboard, they press Shift+`:` and voxix-keys captures `shift + <KEY_?>` (whatever position that is) — the stored binding is not `super+/` at all. Conversely, a settings file carrying `super+/` (copied from docs/another machine) fires on the `!` key. Both observers (evdev listener and compositor) disagree with the user's intent on non-US layouts.
3. **X11 side:** registration of `super+/` fails outright on AZERTY (keysym lookup misses) — fail-loud, acceptable, but the message should say "your layout has no unshifted `/`" rather than "Unknown scancode".
4. **Windows/macOS:** handled — scan-code fallback on Windows, hardware-position virtual keycodes on macOS.

### 4.3 What dictation competitors do

- **Bind by keysym (breaks):** GNOME/Mutter custom shortcuts — Mutter resolves the binding's keysym to a keycode per active layout, "requires pressing super with that key, and no other modifiers" → `super+/` is broken on RU/AZERTY-style layouts upstream (pop-os/gnome-shell #38, mutter #822 shows the inverse AZERTY Super+A/Q chaos) [S92][S93]. KDE KGlobalAccel has the same shape (Bugs 375518/453661) [S42]. sway `bindsym` is layout-dependent by design (#8275) [S46]. Hyprland keysym binds hit omarchy #8603 [S90]. Projects hit by this class convert keysyms to codes or change defaults (end-4/dots-hyprland #2743 replaced `SUPER+slash` with a layout-common key) [S94].
- **Bind by keycode (layout-independent):** i3 `bindcode`, sway `bindcode`/`bindsym --to-code`, Hyprland `code:N` [S95][S96][S22]. Hyprland wiki: "The first layout … will be the one used for binds by default … you can change this behavior … by setting `resolve_binds_by_sym = 1`" [S89].
- **Recommended fix direction for VoxiX (analysis, not implementation):** generate the Hyprland/sway sinks by **keycode** (`code:N`, `bindcode`) derived from the recorded evdev code (VoxiX already has the exact code at capture time), falling back to keysym only when the code is unknown; or default away from unshifted-punctuation hotkeys (see §6). This aligns the sink with the trigger's physical semantics and makes both layout-independent. Note the Hyprland `code:` binding breakage on 0.56 (`hyprctl binds -j` shows `key: ""`) — pin against a fixed version and verify at apply time [S97].

---

## 5. Remappers (keyd, xremap, kmonad/kanata, Karabiner, Input Remapper)

| Tool | Mechanism | What a passive evdev listener sees | What XGrabKey sees | What compositor binds see | VoxiX status |
|---|---|---|---|---|---|
| **keyd** | `EVIOCGRAB` every matching physical keyboard + re-emit on "keyd virtual device" (uinput) [S98][S99] | The **remapped** stream (physical nodes go quiet) — VoxiX documents this and its listener opens all devices incl. the virtual one (`linux/listener.rs:1-44`; RC7 mismatch diagnostic in `manager.rs:58-127`) | Remapped stream (grabbed upstream of server) | Remapped stream | Handled: exact matching + rate-limited "held [X] while hotkey requires [Y]" diagnostic; clone-name truncation crash for long input-remapper device names fixed (`MAX_CLONE_NAME_BYTES`) |
| **xremap** | evdev grab + uinput (GNOME/KDE Wayland need its shell extension/DBus only for window detection, not for remapping) [S100] | Remapped stream | Remapped | Remapped | Same as keyd |
| **kmonad / kanata** | evdev grab + uinput virtual keyboard [S101] | Remapped stream | Remapped | Remapped | Same |
| **Input Remapper** | evdev grab + uinput "…forwarded" devices (the >78-byte name that used to panic the evdev builder — fixed in VoxiX) | Remapped stream | Remapped | Remapped | Handled |
| **Karabiner-Elements (mac)** | DriverKit VirtualHIDDevice at HID level | (evdev n/a) | CGEventTap sees Karabiner's **virtual device** events (remapped) | n/a | Works; recording captures the remapped chord (consistent) |

Net: VoxiX's passive-listener design degrades gracefully behind every remapper (it sits downstream and sees the same stream the compositor sees), and it already refuses to double-grab other blockers' uinput clones.

---

## 6. Chord conflict matrix + recommended per-platform defaults

Conflicts per candidate (verified sources only):

| Candidate | macOS | GNOME (Wayland/X11) | KDE | Hyprland/sway-class | Windows | VM/Deck |
|---|---|---|---|---|---|---|
| `super+/` | Super-reserved combos generally free; Globe/Fn noise nearby | Super+A/S/… reserved; **modifier-only custom shortcuts impossible**; keysym broken on non-US [S31][S92] | Super-reserved long list [S32] | binds fine (keysym caveat §4) | Win+key reserved [S76] — N/A for super on Linux | fine |
| `alt` (modifier-only, Linux default) | n/a | GNOME refuses modifier-only in its own settings but **passive evdev doesn't need consent** — works; Alt-tap unused by GNOME | Alt-tap unused (Meta is taken) | fine (no suppression needed — nothing typed) | Alt alone free; Alt+key app conflicts exist | fine |
| `ctrl+super` | n/a | modifier-only refused by GNOME custom shortcuts [S32] | **Plasma 6.8 normalization bug** hit OpenWhispr [S41] | fine; OpenWhispr's Linux default | n/a | n/a |
| `ctrl+shift+space` | OK | OK (space is a regular key) | OK | OK (non-printable → no sink needed, `is_printable_key` policy) | OK; IME-related ctrl+space collisions **(verify)** | OK |
| `f9`/`f8`/`f13` | F-keys intercepted by media mode (F5=176 vs 96 duality) [S8]; F12 reserved on Windows only | OK; OpenWhispr ships F8 as its GNOME/X11 default for exactly this reason [S102] | OK | OK | F12 reserved for debugger [S73] | OK |
| `option+space` (macOS default) | Option+Space = none by default; ⌥-only chords were banned for sandboxed apps in 15.0, restored 15.2 [S9] | — | — | — | Alt+Space = window menu (don't use on Win) | Parallels may route ⌥Space to guest |
| `alt+space` (Windows) | — | — | — | — | **System menu key — avoid** | — |
| `ctrl+space` (Windows default) | — | — | — | — | CJK IME toggle conflicts common **(verify, add test)** | — |

**Recommended defaults (roadmap):**

- **macOS:** keep `option+space` (SuperWhisper/Handy consensus [S103][S104]); register the F5 dual keycode if a mic-key default is ever added [S8].
- **Linux Wayland (Hyprland & generic):** keep modifier-only `alt` as transcribe default (no sink needed, evdev-only, layout-proof). For printable keys, prefer `alt+letter` over `super+punctuation`; if punctuation is kept, generate **keycode** sinks (§4.3).
- **GNOME 48+:** portal registration with consent; suggest defaults that GNOME accepts (regular key): `ctrl+shift+k` / `alt+r` (OpenWhispr's GNOME suggestions [S102]).
- **KDE:** `ctrl+super` acceptable (fix the 6.8 normalization conflict in our matching) or `alt+space`; verify hold-to-talk via portal Deactivated (kglobalaccel Bug 484525 shows premature Deactivated on PTT [S105]).
- **sway/niri/river:** runtime binds (swaymsg / riverctl); no portal dependency on sway.
- **Windows:** keep `ctrl+space` only after an IME test; `ctrl+shift+space` post-process default is safe.
- **Games/Deck:** nothing — banner.

---

## 7. Competitor practices

| App | Default hotkey | Mechanism | Paste | Notes / sources |
|---|---|---|---|---|
| **SuperWhisper** | ⌥Space toggle; ⌥⇧K mode-changer; Send in 3.4.0+ | menu-bar, global shortcut; ⌥Space chosen because Spotlight is ⌘Space [S103][S104][S106] | paste at cursor (Accessibility) | Also mouse-button shortcuts |
| **MacWhisper** | Shortcut set in settings (Right Command commonly); App Store edition **cannot** dictate into other apps | custom shortcut settings [S107][S108] | types into any text field (non-MAS build) | GPL macOS |
| **VoiceInk** | No documented default; users set Right Command/double-fn; optional second shortcut "Control Option Space — doesn't need accessibility" | CGEventTap (ShortcutMonitor, eventMask keyDown|keyUp|flagsChanged) — **requires Input Monitoring**; with only Accessibility, tap succeeds but silently delivers flagsChanged only (#735) [S2] | Accessibility paste | GPL |
| **Handy** | Option+Space (mac), hold/tap modes; Option+Shift+Space for post-processed | Rust/Tauri; `handy_keys` = evdev + uinput listener (same architecture family as voxix-keys; requires `input` group + `/dev/uinput`) [S109][S110][S111] | clipboard paste; GNOME/KDE need wtype/kwtype/ydotool setup (issue #1937 documents the full GNOME/Mutter matrix) [S30] | MIT; Tauri global-shortcut plugin dead on Wayland → same evdev workaround VoxiX uses |
| **Whispr Flow / WhisperFlow (Wispr Flow)** | **fn** (Mac), Ctrl+Win (Windows); Mac without fn: Ctrl+Opt | hold-to-talk; fn hold suppresses system Globe action [S112][S113] | paste at cursor | Cloud |
| **Willow Voice** | **fn** (Mac), Alt+Space (Windows) | hold-to-talk; requests Mic + Accessibility [S114] | types into apps | Mac/Win/iOS |
| **wl-voice / whisperkey / hyprwhspr / whisrs (Linux OSS)** | compositor-bound (`bindsym $mod+w exec … toggle`) or evdev PTT | Compositor owns the key; paste via wtype (wlroots) / ydotool (GNOME/KDE) [S115][S116][S117] | wtype/ydotool/wl-copy | Confirm the matrix: script-style tools converge on exactly VoxiX's stack |
| **OpenWhispr** (closest architectural peer) | **Ctrl+Super** on KDE Wayland/Hyprland/other Wayland; **F8** on GNOME & any X11 ("GNOME and X11 can't take a modifier-only combination") | Registers through the desktop environment (GNOME native custom shortcuts via gsettings/D-Bus; KDE via KGlobalAccel D-Bus; Hyprland via `hyprctl` runtime binds, re-applied each start) [S118][S119][S32] | clipboard w/ Ctrl+Shift+V in terminals, Shift+Insert in Konsole/Electron | Also documents: hold-to-talk needs `input` group everywhere except GNOME 48+/KDE/Hyprland portals |

---

## 8. Recommended roadmap

### 8.1 Per-platform default hotkeys
See §6 table. Concretely: macOS `option+space` (keep); Linux transcribe default stays modifier-only `alt` (layout-proof, consent-free, no sink); GNOME path should adopt a regular-key default (`f8` or `ctrl+shift+k`) if/when the portal backend lands; Windows keep `ctrl+space` pending IME test; never default to `super+punctuation` on Linux.

### 8.2 Fail-closed requirements (Blocked banner mandatory)
1. **GNOME Wayland, printable-key binding, portal absent/unvailable (<48 or portal call failed)** — currently leaks; extend `PlatformProbe`-adjacent logic in `register_shortcut_checked` so Wayland-without-sink printable bindings refuse to register and emit `HotkeySafetyChanged::Blocked` (the `_PLAN_hotkey_wayland.md` §3.0.3 GNOME row describes exactly this).
2. **sway / niri / river / labwc / wayfire / COSMIC / gamescope — printable bindings** without an applied consuming bind: banner with the generated config line (already produced by `sway_line`/`niri_line`; add labwc/wayfire variants and river `riverctl map` lines) instead of silently-leaky live listener.
3. **KDE Wayland / GNOME 48+ portal path:** if `CreateSession`/`BindShortcuts` fails or stays pending, treat as Blocked with "pending consent" messaging (portals cannot distinguish denied vs pending [S85] — say "awaiting approval in System Settings", don't claim failure).
4. **X11 keysym-missing registration failure:** map the error to "this layout has no unshifted `<key>`" instead of "Unknown scancode".
5. **Hyprland `code:` regression guard:** when generating keycode sinks, verify the applied bind via `hyprctl binds -j` (VoxiX already does) and Banner on the `key: ""` malformed state [S97].
6. **Paste:** wtype guard already exists (`virtual_keyboard_protocol_available()`); add the same positive probe for gamescope/weston families (not just KDE/GNOME negation) and for niri main-branch regression [S88].
7. **VM-as-host on macOS:** detect guest-owned keyboard and offer per-app suppression of false triggers **(verify feasibility)**.

### 8.3 GNOME portal feasibility — verdict: **high**
- xdg-desktop-portal-gnome has shipped GlobalShortcuts since GNOME 48 (MR !208; release notes) [S25][S29]; consent dialog once per app, persisted in permission store; Mutter consumes registered accelerators (Grab/UngrabAccelerator) [S27][S28].
- Implementation path: ashpd (as global-hotkey PR #172 and Handy's community portal backend do) with auto X11 fallback; runtime `WAYLAND_DISPLAY` detection; portal-restart rebind handling [S43][S111].
- UX cost: one dialog; re-registration after acceptance is silent [S27]. Supports press+release events (push-to-talk) [S111].
- Caveats: GNOME keys shortcuts by app-id (deviation from spec) [S28]; app-id resolution needs `Registry.Register` on portal ≥1.20 [S82]; modifier-only combos — GNOME's own settings refuse them; assume the portal path also needs a regular key (matches OpenWhispr's GNOME=F8 default [S32][S102]).

### 8.4 sway/swaymsg feasibility — verdict: **high**
- `swaymsg "bindsym --no-warn <mods>+<key> exec /bin/true"` at runtime is documented (`bindsym` usable "at runtime through swaymsg(1)"; overwriting warns unless `--no-warn`) [S44][S45]. Mirrors the Hyprland sink manager: apply → verify (sway has no `binds -j` equivalent query, so verification is best-effort via the command's exit status; the health check can re-apply on `reload` IPC events — sway emits IPC events on config reload). Runtime binds vanish on `swaymsg reload` — same ownership/reconcile design as Hyprland transfers directly. Use `bindcode` where possible for layout-independence (§4).

### 8.5 VM test checklist
1. QEMU/KVM virt-manager guest: add virtio-keyboard; verify `/`-position chord fires inside GNOME-Wayland and Hyprland guests; verify wtype paste in guest; confirm `unmapped key` log only with PS/2.
2. VirtualBox guest (Linux, Wayland): host-key capture on/off; autostick-keys; Super chord inside guest vs leaking to host.
3. VMware Workstation guest: German/AZERTY layout chord + paste; watch for stuck-release after focus switches.
4. Hyper-V guest: Keyboard setting "Use on the virtual machine"; basic + enhanced session paste.
5. macOS host + Parallels/UTM Linux guest: confirm host VoxiX does **not** fire for guest-bound chords (or document that it does and gate on frontmost-app == VM), and guest-side evdev sees the chord; UTM Apple-VF backend: verify ISO punctuation keys dead-list (French `#/@`) and warn.
6. Steam Deck Desktop Mode: evdev trigger + ydotool paste; banner for paste in Game Mode.

---

## 9. Sources

**macOS**
- [S1] QUICOPY, "Shipping Global Keyboard Shortcuts on macOS Sandbox" — Carbon RegisterEventHotKey vs CGEventTap vs NSEvent global monitor matrix; sandbox rejects CGEventTap. https://www.quicopy.com/blog/macos-sandbox-keyboard-shortcuts and dispatch-depth follow-up https://www.quicopy.com/blog/macos-shortcut-dispatch-zed (also mirrored https://dev.to/quicopy/the-macos-global-shortcut-that-wont-fire-in-zed-when-a-23-year-old-carbon-api-meets-a-self-drawn-24o9)
- [S2] VoiceInk issue #735 "Global Shortcut Key not working on macOS 26" — Accessibility ≠ Input Monitoring; tap delivers only flagsChanged without ListenEvent. https://github.com/Beingpax/VoiceInk/issues/735
- [S3] Stack Overflow — `IOHIDCheckAccess(kIOHIDRequestTypeListenEvent / PostEvent)` distinction. https://stackoverflow.com/questions/79010369/
- [S4] go-macos/hotkey — Carbon RegisterEventHotKey needs no permission on macOS 26. https://pkg.go.dev/github.com/go-macos/hotkey
- [S5] Apple CGEventTap docs semantics (active filter may pass/modify/discard) — as cited in AeroSpace #1012 discussion. https://github.com/nikitabobko/AeroSpace/issues/1012
- [S6] QuietClip, "How CGEvent Simulates Keystrokes on macOS" — CGEvent.post silently fails without Accessibility. https://quietclip.app/blog/cgevent-keystroke-simulation ; swictation research doc https://github.com/robertelee78/swictation/blob/main/docs/macos-text-injection-research.md
- [S7] FnFlow, "fn Key Dictation on Mac" — fn flagsChanged, keycode 63, right-Cmd NX_DEVICERCMDKEYMASK, swallow-vs-pass tradeoff. https://fnflow.app/fn-key-dictation-mac
- [S8] tauri-plugin-macos-input-monitor — F5 dual keycodes 96/176; CGEventTap FFI consume-by-NULL. https://lib.rs/crates/tauri-plugin-macos-input-monitor
- [S9] Eternal Storms Software, "Keyboard Shortcuts using Option and/or Shift Modifiers Only No Longer Allowed on macOS Sequoia [Updated for 15.2]" + heise. https://blog.eternalstorms.at/2024/09/23/… ; https://www.heise.de/en/news/macOS-15-Problem-with-certain-system-wide-keyboard-shortcuts-9951286.html
- [S10] Ghostty discussion #14232 — Secure Input blocks keyboard event taps system-wide; tap reports healthy. https://github.com/ghostty-org/ghostty/discussions/14232
- [S11] Teclo guide (Apple TN quote: stops passing keyboard events to any intercept process) https://teclo.app/guides/secure-input-mac ; Enpass forum — password manager holds Secure Input for hours https://discussion.enpass.io/topic/32258-… ; Apple tracker #557064072 (Secure Input stays enabled after form submit) https://static.januschka.com/i-557064072
- [S12] Parallels/Fusion/UTM shortcut interception & key-swap: https://thesweetsetup.com/three-tips-for-making-windows-11-in-parallels-seamless-on-a-mac ; https://www.applevis.com/guides/instructional-how-you-install-windows-11-mac-using-parallels-v20 ; https://docs.getutm.app/preferences/macos
- [S13] macOS merges all input; USB passthrough exclusivity: https://ulasozdemir.com.tr/two-keyboards-one-mac-parallels-utm-usb-passthrough
- [S78] CVE-2026-20601 (macOS 26.3 input-monitoring validation tightening). https://www.sentinelone.com/vulnerability-database/cve-2026-20601

**X11**
- [S14] global-hotkey (Tauri) X11 backend — XGrabKey + ignored-mods loop; "Unknown scancode for key" errors. https://raw.githubusercontent.com/tauri-apps/global-hotkey/dev/src/platform_impl/x11/mod.rs
- [S15] XGrabKey man page — passive grab; exact modifiers ("no other modifier keys"); grab_window semantics. https://linux.die.net/man/3/xgrabkey (mirror https://tronche.com/gui/x/xlib/input/XGrabKey.html)
- [S16] zhanghai.me, "Key Sequence Transformation in X11" — passive grab activates like XGrabKeyboard; KeyPress goes to grabber. https://blog.zhanghai.me/key-sequence-transformation-in-x11
- [S17] Chromium keyboard_hook_x11.cc — must grab each modifier mask. https://chromium.googlesource.com/chromium/src/+/c8ef1bcf…/ui/events/x/keyboard_hook_x11.cc
- [S18] xkbproto — passive grabs and lock/ignore masks. https://xorg.freedesktop.org/releases/X11R7.7/doc/kbproto/xkbproto.html
- [S19] XFCE xfconf shortcut storage. https://forum.xfce.org/viewtopic.php?pid=82043 ; https://docs.xfce.org/xfce/xfwm4/4.20/keyboard_shortcuts
- [S20] gsd-media-keys X11 media-key interception (Budgie notes). https://discourse.ubuntubudgie.org/t/keyboard-key-handling-blocking-some-multimedia-keys/7184
- [S21] XGrabKey second-client BadAccess / grab override semantics. https://lists.x.org/pipermail/xorg/2011-August/053173.html
- [S79] xdotool XTEST + Wayland warning. https://github.com/jordansissel/xdotool (via iravoice guide [S24])

**Wayland — portals & protocols**
- [S22] Hyprland wiki binds + flags (`n` non-consuming, `i` ignore mods). https://wiki.hypr.land/0.39.0/configuring/binds ; https://wiki.hypr.land/configuring/core/binds/flags
- [S23] Hyprland wiki — `hyprctl globalshortcuts` + `global` dispatcher + XDPH. https://wiki.hypr.land/0.39.0/configuring/binds (Global Keybinds section); DeepWiki XDPH GlobalShortcuts https://deepwiki.com/hyprwm/xdg-desktop-portal-hyprland/3.2-global-shortcuts-portal ; hyprland-global-shortcuts-v1 XML https://github.com/hyprwm/hyprland-protocols/blob/main/protocols/hyprland-global-shortcuts-v1.xml
- [S24] Wayland Explorer virtual-keyboard compositor support table (Sway/Hyprland/labwc/niri/river/Wayfire/COSMIC/Cage/phoc/Mir = yes; Mutter/KWin/Muffin/Weston/Gamescope = no) + iravoice guide distilling it. https://wayland.app/protocols/virtual-keyboard-unstable-v1 (archived https://web.archive.org/web/20251113025112/…) ; https://iravoice.com/guides/wayland-speech-to-text
- [S25] GNOME 48 developer release notes — GlobalShortcuts fully supported. https://release.gnome.org/48/developers ; announcement https://release.gnome.org/48
- [S26] GNOME portal discussion timeline (xdp-gnome #47 tracked; landed in 48). https://discussion.fedoraproject.org/t/xdg-global-keybinds-portal-in-gnome/121019 ; https://github.com/johnzfitch/claude-cowork-linux/issues/28
- [S27] Electron globalShortcut docs (Linux Wayland portal path): GNOME consent dialog, KDE silent bind, persistence. https://www.electronjs.org/fr/docs/latest/api/global-shortcut
- [S28] Chromium/Google tracker 404298968 — GNOME keys shortcuts by app-id (spec deviation). https://issuetracker.google.com/issues/404298968
- [S29] xdg-desktop-portal-gnome MR !208 "Implement a GlobalShortcuts impl" (Grab/UngrabAccelerator; gsd-media-keys analogy). https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/merge_requests/208
- [S30] Handy issue #1937 — GNOME/Mutter matrix: no portal, /dev/uinput perms, wtype failure, enigo X11 fallback. https://github.com/cjpais/Handy/issues/1937
- [S31] Mutter overlay-key special handling (Super is "a modifier used as a regular key"; special-cased for one key only). https://discourse.gnome.org/t/right-super-key-does-not-show-the-activities-overview-but-left-super-key-does/8029/2 ; https://bugzilla.redhat.com/show_bug.cgi?id=1460423
- [S32] OpenWhispr docs — GNOME/X11 can't take modifier-only; GNOME custom shortcuts registration. https://docs.openwhispr.com/platform/linux.md ; https://docs.openwhispr.com/help/dictation/hotkeys-by-platform
- [S33] Portal consent persistence/denial + permission reset. https://github.com/aaddrick/claude-desktop-debian/blob/main/docs/learnings/wayland-global-shortcuts-portal.md
- [S34] Mutter ≥49 refuses XWayland global grabs (focus-bound symptom). Same claude-desktop learnings doc [S33]; mutter XWayland grab support history https://bugzilla.gnome.org/show_bug.cgi?id=783342
- [S35] xdg-desktop-portal-kde GlobalShortcuts (protocol change fix in Plasma/6.0; KGlobalAccel translation). https://www.mail-archive.com/kde-bugs-dist@kde.org/msg897987.html ; https://commits.kde.org/xdg-desktop-portal-kde/2efee2c98845b95fd0b372c6b4580030f04dda96
- [S36] Plasma 6 KGlobalAccel refresh/kwin integration. https://discuss.kde.org/t/plasma-6-method-to-refresh-kglobalaccel-shortcuts/17995
- [S37] KDE blog (Petsovits, 2026) — KWin asks KGlobalAccelD to "eat up the shortcut and fire a global shortcut instead". https://blogs.kde.org/2026/05/03/gestures-in-graz-and-beyond ; Graesslin 2015 Wayland KGlobalAccel-in-KWin background https://blog.martin-graesslin.com/blog/2015/06/global-shortcut-handling-in-a-plasma-wayland-session
- [S38] KWtype (KWin fake-input, KWin-only). https://github.com/Sporif/KWtype
- [S39] Handy Fedora/KDE kwtype fix (fake-input permission prompt on first use). https://github.com/ruhanirabin/handy-fedora-kde-wayland-fix
- [S40] KDE Meta-only = Application Launcher (ModifierOnlyShortcuts; Plasma 6.1 moved it into kglobalshortcutsrc). https://forum.manjaro.org/t/disabling-win-shortcut-for-application-launcher/130070 ; https://www.lorenzobettini.it/2024/06/modifier-only-shortcuts-in-kde-plasma-6-1
- [S41] OpenWhispr issue #2750 — Plasma 6.8 kglobalacceld normalizes modifier-only chords; Ctrl+Super default breaks. https://github.com/OpenWhispr/openwhispr/issues/2750
- [S42] KDE Bug 375518 (AZERTY Ctrl+/ records as Ctrl+Shift+:; "On Wayland we use the actual keyboard layout") https://bugs.kde.org/show_bug.cgi?id=375518 ; Bug 453661 (shortcuts break across layouts; confirmed Plasma 6.4) https://www.mail-archive.com/kde-bugs-dist@kde.org/msg1068855.html ; Bug 484525 (PTT Deactivated early) https://www.mail-archive.com/kde-bugs-dist@kde.org/msg1223480.html
- [S43] global-hotkey PR #172 — unified Wayland via XDG GlobalShortcuts portal (ashpd; auto X11 fallback; portal-restart recovery). https://github.com/tauri-apps/global-hotkey/pull/172 ; Tauri issue #3578 tracking. https://github.com/tauri-apps/tauri/issues/3578
- [S44] sway(5) — bindsym usable at runtime through swaymsg. https://man.archlinux.org/man/sway.5.en ; winny.tech mirror https://blog.winny.tech/ox-hugo/sway-manpages.pdf
- [S45] swaymsg(1) — "The message is a sway command … executed immediately". https://www.mankier.com/1/swaymsg
- [S46] sway keysym binds are layout-dependent (#8275; #2999; `--to-code`). https://github.com/swaywm/sway/issues/8275 ; https://github.com/swaywm/sway/issues/2999 ; ArchWiki sway. https://wiki.archlinux.org/title/Sway
- [S47] niri discussion #2775 (portal status; "Implemented in #4744, needs xdg-desktop-portal-gnome + gnome-control-center"). https://github.com/niri-wm/niri/discussions/2775
- [S48] krytis #1054 — xdp-gnome GlobalShortcuts provider not provided by niri (checked 2026-10). https://github.com/starlit-os/krytis/issues/1054
- [S49] niri Important Software — portals; gnome-control-center required for global shortcuts portal. https://niri-wm.github.io/niri/Important-Software.html
- [S50] xx-hotkey-v1 merged into wayland-protocols experimental; "No compositor support found". https://wayland.app/protocols/xx-hotkey-v1
- [S51] niri PR #4145 (vicinae-hotkey-v1 / xx-hotkey-v1 impl) — open, not merged. https://github.com/niri-wm/niri/pull/4145 ; consumer issue https://github.com/NousResearch/hermes-agent/issues/82654
- [S52] niri does not support modifier-tap binds. https://github.com/niri-wm/niri/discussions/4142
- [S53] riverctl runtime `map normal Mod4+Shift F spawn …`. https://leon_plickat.srht.site/writing/river-setup-guide/article.html ; river(1) https://www.mankier.com/1/river
- [S54] river protocols incl. river-xkb-bindings-v1. https://isaacfreund.com/docs/wayland
- [S55] labwc config-files + signal reload; openbox-3.6 spec. https://hysenlabs.com/projects/labwc-labwc ; https://manpages.debian.org/testing/labwc/labwc-config.5.en.html
- [S56] xdg-desktop-portal-cosmic GlobalShortcuts feature request + community impl status (not shipped; Fedora 44/cosmic 1.6.0 test shows interface absent). https://github.com/pop-os/xdg-desktop-portal-cosmic/issues/4
- [S57] ArchWiki portal matrix — xdg-desktop-portal-cosmic GlobalShortcuts: No. https://wiki.archlinux.org/title/Special:Search?search=cosmic-launcher (portal support table)
- [S58] OpenWhispr #1987 — cosmic-comp implements virtual-keyboard; wtype verified working. https://github.com/OpenWhispr/openwhispr/issues/1987
- [S59] COSMIC custom shortcuts match by physical key position (Cyrillic workaround). https://github.com/pop-os/cosmic-epoch/issues/3264
- [S60] Steam Deck STEAM+X virtual keyboard & mode-switch chords. https://steamcommunity.com/app/1675200/discussions/1/685243980153147724 ; https://www.technobezz.com/how-to-fix-steam-deck-keyboard-shortcut-not-working
- [S61] gamescope/Steam Input overlay input disabling. https://github.com/ValveSoftware/gamescope/issues/2137 ; #1180 https://github.com/ValveSoftware/gamescope/issues/1180
- [S62] Cinnamon Wayland: lone Super/Menu bindings broken; experimental session. https://github.com/linuxmint/wayland/issues/239 ; Mint blog (Cinnamon 6.6 layout work) https://www.dotlinux.net/blog/shortcut-to-change-keyboard-layout-in-linux-mint-cinnamon
- [S86] xdg-desktop-portal-wlr GlobalShortcuts — not implemented (open since 2022). https://github.com/emersion/xdg-desktop-portal-wlr/issues/240 ; sway #8062 (proposing hyprland_global_shortcuts_v1, deferred pending standard). https://github.com/swaywm/sway/issues/8062
- [S88] niri discussion #3648 — wtype/wlrctl virtual-keyboard regression on a 25.11 main-branch commit. https://github.com/niri-wm/niri/discussions/3648
- [S80] Hyprland global shortcuts portal DeepWiki (SKeybind press/release callbacks). https://deepwiki.com/hyprwm/xdg-desktop-portal-hyprland/3.2-global-shortcuts-portal
- [S81] Quickshell Hyprland GlobalShortcut — `bind = , , global, appid:name`; bypasses portal. https://quickshell.org/docs/v0.3.1/types/Quickshell.Hyprland/GlobalShortcut
- [S82] claude-desktop-debian PR #690 + learnings — portal ≥1.20 `Registry.Register` requirement; GNOME ≤49 vs 50. https://github.com/aaddrick/claude-desktop-debian/pull/690 (+ [S33] doc)
- [S83] Electron PR #52221 — enable GlobalShortcutsPortalPreferredTrigger by default on Linux (GNOME Wayland). https://github.com/electron/electron/pull/52221 ; release note https://releases.electronjs.org/pr/52221
- [S84] Electron issue #52218 — register() returns true before portal bind resolves; pending/denied indistinguishable. https://github.com/electron/electron/issues/52218
- [S85] Wayland-global-shortcuts UX gap (same as [S84]); portal consent doc https://github.com/ECRomaneli/wayland-global-shortcut ; Wails docs (preferred_trigger; compositor/user decides final combo) https://v3.wails.io/features/keyboard/global-shortcuts ; portal spec https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html

**Layout / keycodes**
- [S89] Hyprland wiki — binds resolve against first layout; `resolve_binds_by_sym`. https://wiki.hypr.land/configuring/core/binds/keyboard-layouts
- [S90] omarchy #8603 — `SUPER+SLASH` dead on de/it/fr/es/pt/no; xkb dump (`key <AE07> { [ 7, slash …] }`). https://github.com/omacom/omarchy/issues/8603
- [S91] keyboardlayout.app French AZERTY — `/` = Shift+`:`; GitHub community discussion #59043 (German `/` = Shift+7; shortcut "Slash without modifiers" fails). https://keyboardlayout.app/learn/french-keyboard-layout ; https://github.com/orgs/community/discussions/59043
- [S92] pop-os/gnome-shell #38 — Mutter keysym→keycode resolution requires super + that key, no other modifiers; broken on RU/AZERTY-class layouts. https://github.com/pop-os/gnome-shell/issues/38
- [S93] Mutter #822 — AZERTY Super+A vs Super+Q chaos (shortcuts are per-layout). https://gitlab.gnome.org/GNOME/mutter/-/issues/822
- [S94] dots-hyprland #2743 — replaced SUPER+slash for layout-common key. https://github.com/end-4/dots-hyprland/issues/2743
- [S95] i3 userguide — bindsym vs bindcode guidance (keycodes for layout stability). https://i3wm.org/docs/4.0/userguide.html
- [S96] sway `bindcode`/`bindsym --to-code`; layout-independent conversions. https://github.com/swaywm/sway/pull/3058 ; sway wiki shortcut handling https://github-wiki-see.page/m/swaywm/sway/wiki/Shortcut-handling
- [S97] omarchy #12711 — Hyprland 0.56 `code:N` binds register keyless (`hyprctl binds -j` shows `key: ""`) and never fire. https://github.com/omacom/omarchy/issues/12711
- [S98] keyd internals — EVIOCGRAB + uinput vkbd; remapped stream. https://serabin1.github.io/blogs/how-keyd-works
- [S99] ArchWiki Input remap utilities (keyd/xremap/kmonad/kanata/input-remapper). https://wiki.archlinux.org/title/Input_remap_utilities
- [S100] xremap — evdev+uinput; GNOME Wayland shell extension for window detection only. https://github.com/xremap/xremap
- [S101] Kanata HN thread (evdev grab + uinput virtual keyboard). https://news.ycombinator.com/item?id=42991019 ; t184256 evdev/uinput remap gist https://gist.github.com/t184256/f4994037a2a204774ef3b9a2b38736dc
- [S102] OpenWhispr global hotkeys doc — recommended hotkeys per OS; GNOME Wayland conflicts. https://openwhispr-openwhispr.mintlify.app/configuration/hotkeys
- [S115] whisrs — Hyprland/sway bind examples, Rust, Wayland+X11. https://github.com/y0sif/whisrs
- [S116] whisperkey — wtype on wlroots; GNOME clipboard fallback; ydotool for GNOME typing. https://github.com/drienkop/whisperkey
- [S117] hyprwhspr paste docs — wtype/ydotool chains, non-QWERTY caveats. https://hyprwhspr.com/docs/usage/paste

**Paste tooling**
- [S105] ydotool #81 (--clearmodifiers / held-modifier interference). https://github.com/ReimuNotMoe/ydotool/issues/81
- [S106] voxtype troubleshooting — typed text triggers WM shortcuts while modifiers held; compositor fix scripts. https://github.com/peteonrails/voxtype/blob/v0.7.0-rc1/docs/TROUBLESHOOTING.md
- [S107] Handy #2004 — raw evdev keycode 29 for Ctrl breaks under `ctrl:*` XKB options (uinput sits below XKB). https://github.com/cjpais/Handy/issues/2004
- [S108] srvr.in whisper-dictation — wl-copy/ydotool pipeline; GNOME terminal Ctrl+Shift+V. https://srvr.in/software/2026/03/30/whisper-dictation
- [S109] Handy repo — Option+Space default; paste flow. https://github.com/cjpais/Handy ; review https://embertype.com/blog/handy-review
- [S110] handy-keys crate docs — evdev direct read; blocking = EVIOCGRAB + uinput re-inject. https://docs.rs/handy-keys/latest/handy_keys
- [S111] Handy portal backend patch (ashpd; portal as third keyboard implementation; press/release for PTT). https://github.com/cjpais/Handy/compare/main...nmcbride:Handy:main.patch
- [S118] OpenWhispr Linux docs — per-DE registration paths; hold-to-talk needs input group outside GNOME48+/KDE/Hyprland. https://docs.openwhispr.com/platform/linux
- [S119] OpenWhispr hotkeyManager source — GNOME gsettings routing; KDE KGlobalAccel D-Bus routing; cancel slot stays on globalShortcut. https://raw.githubusercontent.com/OpenWhispr/openwhispr/main/src/helpers/hotkeyManager.js

**Windows**
- [S73] RegisterHotKey — Win+key reserved; F12 reserved for debugger. https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey
- [S74] WH_KEYBOARD_LL semantics — return non-zero to stop the chain. https://stackoverflow.com/questions/72631584/ ; vbnet hooks reference http://vbnet.mvps.org/code/hooks/lowlevelkeyboardproc.htm
- [S75] AutoHotkey on LLKHF_INJECTED and hook interplay. https://www.autohotkey.com/boards/viewtopic.php?t=127074
- [S76] Windows keyboard shortcuts list (Win+… reserved set). https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows ; PowerToys conflict tracker https://github.com/microsoft/PowerToys/issues/44416
- [S113] VK_OEM_* layout dependence + scancodes as stable identifiers. https://learn.microsoft.com/en-us/windows/win32/inputdev/virtual-key-codes ; Microsoft Q&A best practices (VK + modifier, not scan codes or Unicode) https://learn.microsoft.com/en-us/answers/questions/5884314/…

**VMs**
- [S63] QEMU virtio-input (evdev-like events; both-Ctrl host switch). https://www.kraxel.org/blog/2015/06/new-member-in-the-virtio-family-input-devices ; QEMU commit https://git.zx2c4.com/qemu/commit/ui?id=e0d2bd5195fdc032c8da566027a35a97aaa0394b ; libvirt patch series https://libvir-list.redhat.narkive.com/uu0MqKyA/…
- [S64] Kevin Locke — Windows 11 virtio guest: recommend Virtio Keyboard/Tablet; PS/2 coexistence. https://kevinlocke.name/bits/2021/12/10/windows-11-guest-virtio-libvirt
- [S65] Level1Techs evdev-passthrough tutorial — `virtio_input_handle_event: unmapped key/button` with virtio vs PS/2. https://forum.level1techs.com/t/solved-tutoral-event-device-evdev-passthrough-to-a-windows-guest/122014
- [S66] VirtualBox — host key capture; guest never sees some host combos. https://unix.stackexchange.com/questions/369146/…
- [S67] VirtualBox #2537 — Alt state stuck when leaving guest (fixed 4.2.14); Super stuck reports. http://www.virtualbox.org/ticket/2537 ; cosmic-comp #449 (VirtualBox input issues incl. Super sent to host) https://github.com/pop-os/cosmic-comp/issues/449
- [S68] VMware evdev→AT scancode remap bug (RedHat 476358 CANTFIX; xkeymap overrides). http://nthrbldyblg.blogspot.com/2008/06/vmware-and-fubar-keyboard-effect.html ; https://bugzilla.redhat.com/show_bug.cgi?id=476358
- [S69] VMware stuck key-release/autorepeat + Broadcom troubleshooting. https://communities.vmware.com/t5/VMware-Workstation-Pro/keyboard-problem-key-gets-stuck-autorepeat-in-guest/td-p/676056 ; https://techdocs.broadcom.com/…/troubleshooting-input-problems.html
- [S70] Hyper-V keyboard setting "Use on the virtual machine"; enhanced session = RDP path. https://docs.level.io/en/articles/10697952-hyper-v-keyboard-functionality ; https://softwarekey.lk/kb/article/hyperv-enhanced-session-mode
- [S71] UTM Apple Virtualization framework ISO key mis-maps (French #/@; German <). https://github.com/utmapp/UTM/issues/5284 ; #5037 https://github.com/utmapp/UTM/issues/5037
- [S72] Hyper-V stuck-chord release help (modifier stuck superuser). https://superuser.com/questions/428641/…

**Competitors**
- [S103] SuperWhisper docs — ⌥Space default; ⌥⇧K modes; Send (3.4.0). https://superwhisper.com/docs/get-started/essential-settings
- [S104] whisper-clean-mac transfer-learnings — "Option+Space is the de-facto standard (Handy, Pindrop); doesn't conflict with Spotlight (Cmd+Space)". https://github.com/selftwo/whisper-clean-mac/blob/main/TRANSFER-LEARNINGS-AND-ROADMAP.md
- [S112] Wispr Flow field guide — fn default (Mac), Ctrl+Win (Windows); fn-tap threshold. https://github.com/vkorost/wispr-flow-field-guide/blob/main/book/chapters/02-the-dictation-model.md ; hands-free defaults table https://docs.wisprflow.ai/articles/6391241694-use-flow-hands-free
- [S113] (moved above)
- [S114] Willow Voice help — fn default; custom hotkeys. https://help.willowvoice.com/en/articles/10876257-hotkey-settings ; https://willowvoice.com/blog/why-voice-is-the-future
- [S120] MacWhisper/YapToText — Right Command default claim; App Store edition can't dictate into other apps. https://yaptotext.com/macwhisper-vs-superwhisper ; VoiceInk shortcuts doc (no default documented; modifier keys incl. Right Command; second shortcut Control+Option+Space needs no accessibility) https://yaptotext.com/zh/voiceink-keyboard-shortcuts
- [S121] HyperWhisper permissions — standard hotkey combos need no Input Monitoring; bare-modifier PTT needs Accessibility. https://hyperwhisper.com/docs/permissions
- [S122] mac-whisper (bytonylee) — needs Input Monitoring + Accessibility; Input Monitoring only to read Fn/Globe. https://raw.githubusercontent.com/bytonylee/mac-whisper/main/README.md

---

*Research completed 2026-12-01. Repo facts re-verified against the working tree the same day; external facts carry ≥1 direct URL each, with cross-checks flagged in §1/§4 where load-bearing.*
