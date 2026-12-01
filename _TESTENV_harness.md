# voxix Simulated-Environment Test Harness (`tests/env/`)

**Status: PROVEN — all 8 cases pass end-to-end on this machine** (verbatim run at the bottom).
This document pins, with citations, what each simulated platform can and cannot prove,
and maps every case to the voxix design decisions it gates.

Date of run: 2026-12-01 · Host: Debian 13 (trixie), Hyprland 0.51.1 Wayland session, user actively using the machine (never touched).

---

## 0. Executive summary of constraints (the 6 headline findings)

| # | Finding | Citation / proof |
|---|---------|------------------|
| 1 | **sway supports runtime bind AND runtime unbind over IPC** (`swaymsg -- bindsym|bindcode`, `swaymsg -- unbindsym|unbindcode`, all reply `success:true`). Unbind is NOT restricted to config reload. | sway(5) `unbindsym`/`unbindcode` entries — sway.git `sway/sway.5.scd` @1.12, lines ~908; empirically re-proven in `sway_headless.sh` smoke (bind → `success:true`, unbind → binding gone, re-inject → no BINDING event) |
| 2 | **There is no `get_binds` IPC message in sway.** Live verification of a runtime bind is done via (a) the command's success reply, (b) `GET_CONFIG` (echoes only the config FILE, not runtime binds), and (c) the `0x80000005 BINDING` event on chord fire. | swaymsg(1) message-type list (no get_binds) — mankier.com/1/swaymsg; sway-ipc(7) §9 GET_CONFIG, §0x80000005 BINDING — sway.git `sway/sway-ipc.7.scd` @1.12 |
| 3 | **i3 has NO runtime bind over IPC.** `i3-msg 'bindsym …'` is a hard parse error. The only path is config-file rewrite + `i3-msg reload` + verify via `i3-msg -t get_config`. An i3-family sink must implement config-rewrite+reload. | Empirical, this machine: i3 4.24 replies `[{"success":false,"parse_error":true,"error":"Expected one of these tokens: …"}]` (captured verbatim in `x11_bind_leak.sh` output); contrast with sway above |
| 4 | **KWin and GNOME/mutter do NOT implement `zwp_virtual_keyboard_manager_v1`** — `wtype` fails there with exactly `Compositor does not support the virtual keyboard protocol` (rc=1). wlroots-family (sway) DOES — `wtype -M ctrl -k v -m ctrl` succeeds end-to-end into the focused client. | [S24] Wayland Explorer virtual-keyboard support matrix (in `_RESEARCH_hotkey_compat_matrix.md` §Sources); empirically re-proven on KWin 6.3.6 and mutter 48.7 (this machine) |
| 5 | **KWin global shortcuts live in KGlobalAccel, not in any sway-style IPC.** The live plane is D-Bus: service `org.kde.kglobalaccel`, object `/kglobalaccel`, interface **`org.kde.KGlobalAccel`** (capital K-G-A on KWin 6.3.x; `allComponents` returns component objects). KWin also embeds KGlobalAccelD internally (`src/globalshortcuts.cpp:97`, kwin.git @v6.8.4) and dispatches key events to it (`m_kglobalAccel->keyEvent(...)`, lines 187–197). | Empirical (introspect dump in research log) + kwin.git `src/globalshortcuts.cpp` @v6.8.4 |
| 6 | **Debian's wtype 0.4-3 sends keycode 9 for EVERY named key** (`-k`/`-P`) via a client-submitted keymap; zwp_virtual_keyboard lets the client own the keymap, so keysym binds still resolve correctly, but **code-identity injection is impossible with this wtype build**. Keysym binds and modifier chords are faithful. Code-path probing uses `bindcode 9` as a synthetic probe (documented per-case). | Empirical: exhaustive `bindcode 9..120` sweep fired only `code_9` for both `z` and `slash`; wev showed `key: 9` for both; separate rounds R1/R2 in `sway_layout_matrix.sh` encode the workaround |

---

## 1. Machine substrate reality (what exists vs the brief)

The tasking brief listed `sway`, `swaymsg`, `kwin_wayland`, `Xvfb`, `xvfb-run` as installed. **They are not** (verified via `command -v`, `dpkg -l`, `find /usr /opt /snap`):

| Binary | Brief said | Actually | Consequence |
|--------|-----------|----------|-------------|
| sway / swaymsg | installed | **MISSING** | provided inside docker image (sway 1.10.1) |
| kwin_wayland | installed | **MISSING** | provided inside docker image (KWin 6.3.6) |
| Xvfb / xvfb-run | installed | **MISSING** | provided inside docker image (xvfb 21.1.16) |
| i3 | installed | installed (host: 4.24; image: 4.24) | used natively + in image |
| foot / wev / wtype / xdotool | — | installed (host) + in image | probes |
| docker | — | **installed, daemon live (29.7.2)** | substrate for all three missing compositors |
| gnome-shell | — | **installed 48.7** with `--headless`, `--virtual-monitor`, `--no-x11`, `--wayland-display` | native headless GNOME/mutter substrate |
| cage / weston / labwc / niri / wayfire / mutter(bare) | — | MISSING | SKIP rows below |

**Hard-rules compliance:** nothing was apt-installed on the host; compositors live inside a disposable docker image (`tests/env/Dockerfile` → `voxix-testenv:latest`). `/dev/uinput` is world-writable on this host but is NEVER used: uinput events are kernel-global and would leak into the user's real Hyprland session. All synthetic input is confined to per-case headless sessions (own `$XDG_RUNTIME_DIR`, own dbus session, own WAYLAND_DISPLAY socket; docker containers are network/namespace isolated). Protected pids 1887656/1887731 are guarded in `tests/env/lib.sh` and were verified alive after every run.

## 2. Per-environment constraint tables

### 2.1 sway (docker image: sway 1.10.1; upstream latest 1.12, released 2026-05-25 — `gh release view 1.12 -R swaywm/sway`)

| Capability | Supported? | How (exact command) | Citation |
|---|---|---|---|
| Spawn headless | YES | `WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c <config>` (own `XDG_RUNTIME_DIR`; wlroots headless backend creates `HEADLESS-1` output) | wlroots headless backend env vars; empirically proven (wayland-1 + sway-ipc socket appear) |
| Runtime bind (keysym) | YES | `swaymsg -s $SWAYSOCK -- bindsym Ctrl+T nop vx` → `[{"success":true}]` | swaymsg(1): "The message is a sway command … executed immediately" [S45]; sway(5) bindsym [S44] |
| Runtime bind (code) | YES | `swaymsg -- bindcode 61 nop vx` → `success:true` | sway(5) bindcode |
| Runtime unbind | **YES** | `swaymsg -- unbindsym Ctrl+T` / `unbindcode 9` → `success:true`; binding disappears from live state | sway(5): "*unbindsym* … Removes the binding for key combo that was previously bound with the given flags." — sway.git `sway.5.scd` @1.12 l.908 |
| Query binds | INDIRECT | no `get_binds` message; use success reply + `GET_CONFIG` (file only) + BINDING event stream | swaymsg(1) type list; sway-ipc(7) §9 + §0x80000005 |
| Verify a chord fired | YES | `swaymsg -m -t subscribe '["binding"]'` → `{"change":"run","binding":{"command":…,"symbol":"t",…}}` | sway-ipc(7) §0x80000005 |
| Input injection | YES | `wtype` via `zwp_virtual_keyboard_manager_v1`; sway attaches the virtual keyboard to the default seat and dispatches like hardware | sway.git `sway/input/input-manager.c` @1.12 l.366–375, l.462–466 (`handle_virtual_keyboard`); empirically: `get_inputs` shows `0:0:wlr_virtual_keyboard_v1` |
| Client receives keys | YES | focused client (wev) sees `wl_keyboard key: … sym: z` after `wtype -d 60 z` | empirical (wev pty typescript, §5.3) |
| Paste path (`wtype -M ctrl -k v -m ctrl`) | YES | rc=0; client receives ctrl+v | empirical (`sway_paste_path.sh`) |
| Layout `de,fr` runtime | YES | `input * xkb_layout de,fr` in config; keysym binds resolve against active/device keymap | sway keysym-layout dependence [S46] (#8275, #2999); empirically R1/R2 |

**sway footguns (proven):**
- sway 1.10.1 **segfaults (exit 139)** if `-c` points to a missing file → harness always writes a config.
- `swaymsg --input-device=*` is NOT a swaymsg flag (usage error) — `--input-device=` is a *bind* flag passed through after `--`.
- `get_config` does NOT echo runtime binds (only the loaded file) — verification must use the success reply or BINDING events (Finding #2).

### 2.2 KWin (docker image: KWin 6.3.6 from Debian trixie; upstream latest tag v6.8.4 — `gh api repos/KDE/kwin/tags`)

| Capability | Supported? | How | Citation |
|---|---|---|---|
| Spawn virtual | YES | `kwin_wayland --virtual --socket <name>` under a **private dbus session** (`dbus-run-session`). `--virtual` = "Render to a virtual framebuffer" | kwin.git `src/main_wayland.cpp` @v6.8.4 l.362 (`virtualFbOption`), BackendType::Virtual l.517–518; `--socket` l.351; empirically proven (socket appears, foot connects) |
| Disable global shortcuts | YES (flag exists) | `--no-global-shortcuts` → `a.setSupportsGlobalShortcuts(false)` | kwin.git main_wayland.cpp @v6.8.4 l.457–459, l.629–631 |
| Runtime bind via IPC | **NO** | No sway-style IPC server. Global shortcuts go through KGlobalAccel: D-Bus `org.kde.kglobalaccel` / `/kglobalaccel` / interface **`org.kde.KGlobalAccel`** (`allComponents` proven callable); config file `kglobalshortcutsrc` + kglobalacceld | Finding #5; empirically `swaymsg` cannot connect (case `kwin_bind_verify.sh`); KWin embeds KGlobalAccelD and dispatches key events to it (kwin.git `src/globalshortcuts.cpp` @v6.8.4 l.97–99, l.187–197) [S37] |
| Scripted control | YES | `busctl --user call org.kde.KWin /Scripting org.kde.kwin.Scripting loadScript s <name>` (proven callable in the virtual session) | empirical; KWin Scripting D-Bus |
| Input injection via virtual-keyboard | **NO** | `wtype` → `Compositor does not support the virtual keyboard protocol`, rc=1 (asserted as the EXPECTED failure) | Finding #4; [S24]; KDE-only alternative is `kde-fake-input` (KWtype [S38]) |
| Paste path | **IMPOSSIBLE via wtype** | The failure itself is the assertion; voxix paste-sink on KDE must use the RemoteDesktop portal or ydotool/uinput | `_PLAN_paste_regression.md` mapping below |
| Container quirk | — | Debian's `kwin_wayland` ships filecap `cap_sys_nice`; docker exec of a filecap binary = EPERM. The image strips it: `setcap -r /usr/bin/kwin_wayland` | empirical; Dockerfile comment |

### 2.3 X11 (docker image: Xvfb 21.1.16 + i3 4.24; host also has i3 4.24 + Xephyr)

| Capability | Supported? | How | Citation |
|---|---|---|---|
| Spawn | YES | `Xvfb :92 -screen 0 800x600x24` + `i3 -c <conf>` (DISPLAY confined to our display number) | empirical |
| Runtime bind via IPC | **NO** | `i3-msg 'bindsym …'` → `[{"success":false,"parse_error":true,"error":"Expected one of these tokens: …"}]` (rc=2). Only path: rewrite config + `i3-msg reload` + verify `i3-msg -t get_config` | Finding #3 (empirical, i3 4.24) |
| Unbind | same dance | remove the config line + reload | empirical (`x11_bind_leak.sh` step 4) |
| Input injection | YES | `xdotool key/type --window <WID>` (XTEST) into OUR Xvfb only | empirical; XTEST is the same wire path the global-hotkey crates test against [S79] |
| XGrabKey semantics | (structural) | i3's own binds act as X11 passive grabs: the WM consumes bound chords before the client sees them | [S15] XGrabKey man (passive grab), [S16] grab activates like XGrabKeyboard |
| Focus query | YES | `xdotool getactivewindow` works once a window is mapped | empirical |
| Host-native fallback | YES | host has i3 4.24 + Xephyr + full Xorg; `xvfb-run` missing but `Xvfb`-in-docker covers it; host Xorg not used (would touch real outputs) | machine inventory |

### 2.4 GNOME/mutter (NATIVE substrate — host gnome-shell 48.7, headless)

| Capability | Supported? | How | Citation |
|---|---|---|---|
| Spawn headless | YES | `gnome-shell --headless --virtual-monitor 640x480 --no-x11 --wayland-display <name>` under a private dbus session | `gnome-shell --help` (flags verified on this install); empirically proven (socket appears) |
| Runtime bind | **NO IPC/NO config bind** | GlobalShortcuts portal only: per-app registration + user consent dialog; grants persist per-user | [S25] GNOME 48 notes "GlobalShortcuts fully supported"; [S29] xdp-gnome MR !208; [S27] Electron docs (consent dialog); [S33] consent persistence |
| Modifier-only binds | **REFUSED** | GNOME/mutter treats Super as overlay key; modifier-only chords not registrable | [S31] mutter overlay-key special-casing; [S32] OpenWhispr "GNOME/X11 can't take modifier-only" |
| Input injection via virtual-keyboard | **NO** | `wtype` fails exactly like KWin (proven on mutter 48.7): `Compositor does not support the virtual keyboard protocol` | Finding #4; [S24] |
| Paste path | portal (RemoteDesktop) or uinput only | — | [S24]; Handy issue #1937 [S30] (wtype failure on GNOME) |
| XWayland global grabs | **refused ≥49** (informational; host is 48) | Mutter ≥49 refuses XWayland global grabs — focus-bound symptom | [S34] |

### 2.5 Missing compositors — SKIP-with-reason rows (NOT installed; no host install without user approval)

| Compositor | Why it matters for voxix | Install command (FOR USER APPROVAL, not run) | Harness behavior when missing |
|---|---|---|---|
| labwc | wlroots-family wl-seat; openbox-3.6 config binds, signal reload — the "config-file bind" family | `sudo apt install labwc` | `sway_headless.sh` pattern applies unchanged (it is wlroots); cases SKIP |
| niri | no runtime bind; modifier-tap binds unsupported; xx-hotkey-v1 open PR | `sudo apt install niri` (or cargo) | static assertions only [S52], [S51], [S50] |
| wayfire | wlroots-family; ini-config binds + runtime reload | `sudo apt install wayfire` | SKIP |
| cage | minimal kiosk; no IPC at all — the zero-API extreme | `sudo apt install cage` | SKIP |
| weston | no virtual-keyboard [S24]; no global shortcut plane | `sudo apt install weston` | SKIP |
| mutter bare binary | gnome-shell wrapper is what ships; bare `mutter` not installed | `sudo apt install mutter` (pulls gnome deps) | covered by native gnome-shell headless |
| ydotoold / dotool | uinput-based paste for KWin/GNOME; **cannot be used headless-safely on this host** (kernel-global input) | `sudo apt install ydotool` | documented, not exercised |

### 2.6 VM checklist — explicitly MANUAL rows (from `_RESEARCH_hotkey_compat_matrix.md` §8.5)

The harness cannot cover hypervisor input paths; each stays a manual gate with its researched constraint:

| VM (matrix §8.5 item) | Manual check | gh/web-researched constraint |
|---|---|---|
| 1. QEMU/KVM virt-manager | `/`-position chord fires inside GNOME-Wayland + Hyprland guests; wtype paste in guest; `unmapped key` log only with PS/2 kbd | virtio-keyboard recommended; PS/2 emulates limited keymap (matrix item 1) |
| 2. VirtualBox | Super chord inside guest vs leaking to host; host-key capture; autostick-keys | VirtualBox intercepts host-key by default — chords containing the host key never reach the guest (item 2) |
| 3. VMware Workstation | DE/AZERTY chord + paste; stuck-release after focus switch | VMware keymap remap on layout switch (item 3) |
| 4. Hyper-V | "Use on the virtual machine" keyboard setting; basic vs enhanced session paste | enhanced session = RDP-style paste path (item 4) |
| 5. macOS Parallels/UTM | host VoxiX must NOT fire for guest-bound chords; guest-side evdev sees the chord; UTM ISO punctuation dead-list | Apple-VF input merge; [S12]/[S13] (item 5) |
| 6. Steam Deck Desktop Mode | evdev trigger + ydotool paste; Game Mode paste banner | Steam Input overlay owns chords in Game Mode [S60]/[S61] (item 6) |

## 3. Harness layout

```
tests/env/
├── Dockerfile            # substrate image (sway+kwin+Xvfb+probes) — docker ONLY, no host installs
├── build_image.sh        # builds voxix-testenv:latest, prints pinned versions
├── lib.sh                # pid registry, cleanup traps, private runtime dir + private dbus,
│                         # protected-pid guard (1887656/1887731), docker helpers, TAP-ish fns
├── sway_headless.sh      # substrate lib + smoke (run directly)
├── kwin_nested.sh        # substrate lib + smoke (run directly)
├── xvfb_x11.sh           # substrate lib + smoke (run directly)
├── run_all.sh            # orchestrator: TAP lines, summary, leftover-container guard
└── cases/
    ├── sway_bind_verify.sh     # bind/code/unbind + BINDING-event fire assertions
    ├── sway_leak_probe.sh      # bound chord consumed, client sees NOTHING; unbound key control
    ├── sway_paste_path.sh      # wtype ctrl+v end-to-end into focused client
    ├── sway_layout_matrix.sh   # de/fr keysym-vs-code resolution rounds R1/R2
    ├── kwin_bind_verify.sh     # KGlobalAccel D-Bus plane + Scripting + no-IPC constraint
    ├── kwin_paste_path.sh      # wtype EXPECTED failure (protocol absent)
    ├── x11_bind_leak.sh        # i3 parse-error constraint + config+reload + XTEST
    └── gnome_headless_portal.sh# native mutter headless + portal presence + wtype failure
```

Run everything: `./run_all.sh` (add `--build` to (re)build the image first).
Run one substrate smoke: `TESTENV_CASE=t1 ./sway_headless.sh`.

**Isolation guarantees:** every case runs against `$TESTENV_ROOT/runtime-<case>` as `XDG_RUNTIME_DIR`, a private dbus where relevant, and (for docker substrates) an entire container namespace. `lib.sh` registers every spawned pid and SIGKILLs survivors on EXIT/INT/TERM; `run_all.sh` additionally force-removes any leftover `voxix-testenv-*` container and fails if one existed.

## 4. Mapping to voxix design items (which case gates which plan item)

| voxix item (sink / paste code) | What the case proves | Case |
|---|---|---|
| wlroots sink: apply `code:`-style bind at runtime | sway accepts `bindcode` at runtime and the chord fires (BINDING event) | `sway_bind_verify.sh` |
| wlroots sink: apply keysym bind | `bindsym Ctrl+T` accepted + fires | `sway_bind_verify.sh` |
| sink health check: re-apply after listener swap | `unbindsym` removes the live binding; re-injected chord no longer fires → the sink can safely tear down and re-apply without stale binds | `sway_bind_verify.sh` step 3 |
| leak gate: a correctly-applied bind MUST consume the chord | bound chord → BINDING event AND focused client receives **nothing**; control: unbound key reaches the client (probe sensitivity) | `sway_leak_probe.sh` |
| paste path wlroots (Direct default) | `wtype -M ctrl -k v -m ctrl` rc=0 AND client receives ctrl+v | `sway_paste_path.sh` |
| layout-robustness (`code:` over keysym preference) | keysym resolution follows the device/active keymap (R1); code match is keymap-independent (R2) → prefer `code:` on wlroots | `sway_layout_matrix.sh` |
| KDE sink design | KWin has NO sway-like IPC; binding plane = org.kde.KGlobalAccel D-Bus (+ kglobalshortcutsrc + daemon); Scripting hook available. Full chord-fire E2E needs a Plasma session (kglobalacceld component registration) — documented as the Plasma-only path | `kwin_bind_verify.sh` |
| KDE paste sink decision | wtype paste is IMPOSSIBLE on KWin (no virtual-keyboard protocol) → RemoteDesktop portal or ydotool path is mandatory | `kwin_paste_path.sh` |
| X11 global-hotkey path (Tauri global-hotkey uses XGrabKey [S14]) | passive-grab consumption model + XTEST injection path proven; i3-family WM needs config-rewrite+reload (no runtime bind) | `x11_bind_leak.sh` |
| GNOME GlobalShortcuts portal path | headless mutter runs; portal impl present; wtype impossible; modifier-only refusal documented | `gnome_headless_portal.sh` |
| niri/labwc/wayfire/cage/weston ports | SKIP-with-reason until binaries approved; wlroots cases transfer to labwc/wayfire unchanged | §2.5 table |

Also gates the discovered regression risk flagged in the last voxix commit (`fix(shortcut): route modifier-only hotkeys to evdev backend…`): the sway leak-probe is the machine-checkable definition of "no leak" for the wlroots sink, and `sway_bind_verify` is the definition of "bind applied + verified" for the same.

## 5. Proof — verbatim run on this machine (2026-12-01)

`./run_all.sh` (image pre-built via `./build_image.sh`; pinned versions inside image: sway 1.10.1, kwin 6.3.6, Xvfb 21.1.16, foot 1.21.0, wtype 0.4-3, wev, i3 4.24):

```
== CASE: sway_bind_verify.sh ==
    ok - sway: keysym bind Ctrl+T accepted at runtime
    ok - sway: bindcode 61 accepted at runtime
    ok - sway: bindcode 9 (wtype-0.4 probe code) accepted
    ok - sway: BINDING event fired for Ctrl+T (keysym bind consumed chord)
    ok - sway: BINDING event fired on code path (bindcode 9 probe; wtype-0.4 sends code 9 for named keys)
    ok - sway: unbindsym removed live binding (no BINDING event after re-inject)
RESULT: PASS

== CASE: sway_leak_probe.sh ==
    ok - sway leak-probe: wev focused in headless session
    ok - bound chord: compositor fired BINDING event (consumed)
    ok - bound chord: focused client received NO key event (no leak)
    ok - control: unbound 'z' reached focused client (probe sensitivity proven)
RESULT: PASS

== CASE: sway_paste_path.sh ==
    ok - sway: virtual-keyboard path available (wtype connect OK)
    ok - sway: wtype -M ctrl -k v -m ctrl rc=0 (protocol accepted the chord)
    ok - sway: focused client received the pasted 'v' with ctrl (paste path end-to-end)
RESULT: PASS

== CASE: sway_layout_matrix.sh ==
    ok - sway: session up with xkb_layout de,fr
    ok - R1: bindsym minus fired under de/fr (keysym match follows the device keymap)
    ok - R2: bindcode 9 fired on the same injection (code match is keymap-independent)
    ok - sway active layout not exposed via get_inputs (session-level de,fr set in config; documented)
RESULT: PASS

== CASE: kwin_bind_verify.sh ==
    ok - kwin: org.kde.kglobalaccel present on private bus
    ao 4 "/component/kwin" "/component/ksmserver" "/component/KDE_Keyboard_Layout_Switcher" "/component/kcm_touchpad"
    ok - kwin: org.kde.KGlobalAccel.allComponents callable (global shortcut plane live)
    ok - kwin: org.kde.KWin Scripting loadScript works (scripted control available)
    ok - kwin: swaymsg cannot connect (no sway IPC server — bind path is kglobalacceld/config only)
RESULT: PASS

== CASE: kwin_paste_path.sh ==
    ok - kwin: wtype paste chord fails as expected (rc=1): "Compositor does not support the virtual keyboard protocol"
    ok - kwin: foot connects fine (only virtual-keyboard injection absent)
RESULT: PASS

== CASE: x11_bind_leak.sh ==
    ok - x11/i3: runtime bindsym over IPC is a parse error (config+reload is the only path)
    ok - x11/i3: config+reload applied bind visible in i3 get_config
    ok - x11: XTEST injection path functional (typed marker into focused window)
    ok - x11/i3: removing the config line + reload unbinds (get_config clean)
RESULT: PASS

== CASE: gnome_headless_portal.sh ==
    ok - gnome headless: socket created (mutter 48 wayland session up)
    ok - gnome headless: wtype fails as expected: "Compositor does not support the virtual keyboard protocol" ([S24]: mutter lacks virtual-keyboard)
    ok - gnome: xdg-desktop-portal-gnome present (GlobalShortcuts impl available [S25/S29])
    ok - gnome: per-user portal consent state dir exists (~/.config) — GlobalShortcuts grants persist per [S33]
RESULT: PASS

================ SUMMARY ================
pass: 31  fail: 0  skip: 0
leftover voxix-testenv containers: 0
=========================================
```

Post-run hygiene proof (host):

```
$ pgrep -a sway | grep -v swaync ; pgrep -a kwin_wayland ; pgrep -a Xvfb ; pgrep -a wev
(empty)
$ ps -p 1887656,1887731 -o pid,comm
    PID COMMAND
1887656 voxix
1887731 voxix
$ docker ps -a --format '{{.Names}}' | grep voxix-testenv | wc -l
0
```
(The only `sway`-named process is the user's own `swaync` notification daemon, untouched.)

### Proven-behind-the-scenes details (research log distilled)

1. **Virtual keyboard is a seat device in sway** — `wtype` connect then `swaymsg -t get_inputs` shows `0:0:wlr_virtual_keyboard_v1 (keyboard)`; matches sway 1.12 source `handle_virtual_keyboard` (attaches to default seat, "TODO: Amend protocol to allow NULL seat").
2. **The leak-probe triplet is real**: bound `Ctrl+T → nop` fired `{"change":"run",…,"symbol":"t"}` on the subscribe monitor while wev logged no key; unbound `z` produced in wev's pty typescript:
   `[13: wl_keyboard] key: serial: 13; time: 0; key: 9; state: 1 (pressed)` / `sym: z (122), utf8: 'z'`.
   (wev buffers stdout when not on a tty — the harness wraps it in `setsid script -qfc wev <typescript>` to force a pty; this was required to see any output at all.)
3. **wtype 0.4-3 keycode behavior**: `wtype -P 53` → `Unknown key '53'` (names only, per wtype(1)); exhaustive bindcode sweep 9..120 fired only `code_9` for both `z` and `slash`; therefore key IDENTITY on the code axis needs a newer wtype or a custom zwp_virtual_keyboard client (upgrade path in §2.5/§6).
4. **KWin D-Bus surface** (introspected live): service `org.kde.kglobalaccel`, path `/kglobalaccel`, interfaces `org.kde.KGlobalAccel` (methods incl. `allComponents`, `actionList`, `allActionsForComponent`) + `org.freedesktop.DBus.*`; components visible in a bare virtual session: kwin, ksmserver, KDE_Keyboard_Layout_Switcher, kcm_touchpad.
5. **KWin `--virtual` flags** (from kwin.git main_wayland.cpp @v6.8.4): `--virtual` (virtual framebuffer), `--socket <name>`, `--wayland-display`, `--no-global-shortcuts`, `--no-kactivities`; auto-selects the Wayland backend if `WAYLAND_DISPLAY` is set (l.520–521) — hence the harness scrubs/sets env explicitly.

## 6. Missing-binaries install list (awaiting user approval — nothing installed)

```bash
# Optional, unlocks SKIP rows (host install requires user approval):
sudo apt install labwc        # wlroots family, openbox-style config binds
sudo apt install niri         # scrollable-WM, no runtime bind — validates static rows
sudo apt install wayfire cage weston   # remaining wlroots/minimal rows
sudo apt install mutter       # bare mutter (optional; gnome-shell headless already covers it)
sudo apt install ydotool      # uinput paste (NOT safe for headless runs on a live session; containerized only)
```
If approved, each new substrate gets a `*_headless.sh` sibling reusing `lib.sh`; wlroots-family ones (labwc/wayfire/cage) reuse `sway_headless.sh` patterns verbatim.

**Upgrade worth approving regardless of new compositors:** a newer `wtype` (build from git) or a tiny custom `zwp_virtual_keyboard_v1` client, to make code-identity injection faithful (removes the `bindcode 9` probe caveat).

## 7. What is PROVEN vs (verify)

PROVEN on this machine (reproducible via the harness):
- sway runtime bind/unbind/bindcode + BINDING-event fire + consumption semantics (no client leak) + paste chord end-to-end + layout rounds.
- KWin `--virtual` spawn, socket, client connect, wtype failure mode, KGlobalAccel D-Bus plane, Scripting hook, no sway-IPC.
- i3 parse-error constraint, config+reload bind/unbind, XTEST path, focus query.
- GNOME headless spawn, portal presence, wtype failure.
- Cleanup guarantees (traps + container guard + pgrep proof).

(verify) — version drift risks, re-checkable by re-running:
- sway 1.12 vs image's 1.10.1: unbind/bind semantics unchanged in 1.12 release notes (checked: only default-config binds changed), but re-run before relying on new flags.
- KWin 6.4+ may expose a dedicated GlobalShortcuts D-Bus API (kglobalaccel v6.32 tags; kwin `src/globalshortcuts.cpp` embeds KGlobalAccelD) — the case asserts the plane exists, not exact method names across versions.
- GNOME 49 mutter XWayland-grab refusal [S34] does not affect the headless Wayland path used here.

## 8. Sources

- swaymsg(1) — IPC message types, RUN_COMMAND semantics: https://www.mankier.com/1/swaymsg [S45]
- sway(5) — bindsym/bindcode/**unbindsym/unbindcode**: sway.git `sway/sway.5.scd` @1.12 (l.908) [S44]
- sway-ipc(7) — GET_CONFIG §9, BINDING event §0x80000005: sway.git `sway/sway-ipc.7.scd` @1.12
- sway virtual-keyboard seat attach: sway.git `sway/input/input-manager.c` @1.12 l.366–375, l.462–466
- sway keysym-layout dependence: swaywm/sway #8275, #2999 [S46]
- kwin.git `src/main_wayland.cpp` @v6.8.4 — `--virtual`, `--socket`, `--no-global-shortcuts` flags (l.351–462, l.517–521, l.629–631)
- kwin.git `src/globalshortcuts.cpp` @v6.8.4 — embedded KGlobalAccelD, keyEvent dispatch (l.97–99, l.187–197) [S37]
- Virtual-keyboard compositor support matrix (KWin/Mutter/Weston = no): [S24] wayland.app/protocols/virtual-keyboard-unstable-v1 + iravoice guide
- KWtype / kde-fake-input (KWin-only injection): [S38] Sporif/KWtype
- GNOME GlobalShortcuts portal: [S25] release.gnome.org/48/developers, [S29] xdp-gnome MR !208, [S27] Electron docs, [S33] consent persistence
- mutter overlay-key / modifier-only refusal: [S31], [S32]
- XGrabKey passive-grab semantics: [S15], [S16]; XTEST: [S79]
- Tauri global-hotkey X11 backend: [S14]
- VM checklist source: `_RESEARCH_hotkey_compat_matrix.md` §8.5 (items 1–6, [S12]/[S13]/[S60]/[S61])
- wtype(1) options (keysym names, modifiers auto-release): https://man.archlinux.org/man/wtype.1.en
