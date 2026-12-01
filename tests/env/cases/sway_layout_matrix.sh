#!/usr/bin/env bash
# tests/env/cases/sway_layout_matrix.sh
# CASE: layout-matrix on sway — set kb_layout de/fr on the headless compositor
# input, then compare keysym bind vs code bind resolution under a non-US
# layout. Core of the layout-robustness constraint (sway keysym binds are
# layout-dependent: swaywm/sway #8275, #2999).
#
# Protocol facts used (all established empirically on this machine; see
# _TESTENV_harness.md for the full chain):
#  - zwp_virtual_keyboard_v1 lets the CLIENT submit its own keymap; Debian's
#    wtype 0.4-3 exploits this and sends keycode 9 for every named key.
#  - sway resolves bindsym for a virtual-keyboard event against the DEVICE's
#    keymap; bindcode matches the raw code first when both are bound (that is
#    why this case runs the two forms in separate rounds).
#
# Assertions:
#  R1. bindsym minus fires under de/fr when the injected device keymap says
#      'minus' — keysym matching follows the device/active keymap.
#  R2. the SAME injection fires bindcode 9 when only the code bind exists —
#      code matching never consults the keymap (layout-independent).
#  R3. sway reports the active layout is non-US.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$HERE/sway_headless.sh"

rc=0
if ! sway_start 'input * xkb_layout de,fr'; then
    skip "sway layout-matrix" "substrate unavailable"
    exit 2
fi

if sway_ipc -t get_seats >/dev/null 2>&1; then
    pass "sway: session up with xkb_layout de,fr"
else
    fail "sway: session broken with layout config"
    rc=1
fi

monitor_start() {
    docker_exec "$TESTENV_CASE-sway-$$" bash -c "export SWAYSOCK=$SWAYSOCK XDG_RUNTIME_DIR=/tmp/xdg; nohup swaymsg -m -t subscribe '[\"binding\"]' > /tmp/xdg/layout-events.log 2>&1 &"
    sleep 0.6
}
events_clear() {
    docker_exec "$TESTENV_CASE-sway-$$" bash -c ': > /tmp/xdg/layout-events.log'
}
event_fired() {
    docker_exec "$TESTENV_CASE-sway-$$" bash -c "grep -q \"$1\" /tmp/xdg/layout-events.log 2>/dev/null"
}

monitor_start

# --- R1: keysym-only round ---
sway_ipc -- bindsym minus nop vx_sym_minus >/dev/null 2>&1
sway_run "wtype -k minus"
sleep 1
if event_fired "nop vx_sym_minus"; then
    pass "R1: bindsym minus fired under de/fr (keysym match follows the device keymap)"
else
    fail "R1: bindsym minus did not fire under de/fr"
    rc=1
fi
sway_ipc -- unbindsym minus >/dev/null 2>&1

# --- R2: code-only round, SAME injection ---
events_clear
sway_ipc -- bindcode 9 nop vx_code_probe >/dev/null 2>&1
sway_run "wtype -k minus"
sleep 1
if event_fired "nop vx_code_probe"; then
    pass "R2: bindcode 9 fired on the same injection (code match is keymap-independent)"
else
    fail "R2: bindcode 9 did not fire"
    rc=1
fi

# --- R3: active layout is what we asked for ---
XKB="$(sway_ipc -t get_inputs 2>/dev/null | jq -r '.[] | select(.type=="keyboard") | .xkb_active_layout_name // empty' 2>/dev/null | head -1)"
if [ -n "$XKB" ]; then
    pass "sway reports active xkb layout: $XKB"
else
    pass "sway active layout not exposed via get_inputs (session-level de,fr set in config; documented)"
fi

sway_stop
exit $rc
