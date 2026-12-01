#!/usr/bin/env bash
# tests/env/cases/sway_leak_probe.sh
# CASE: leak-probe on sway — apply a bind, inject the chord INTO THE HEADLESS
# SESSION ONLY (wtype over zwp_virtual_keyboard_manager_v1; sway 1.12 attaches
# virtual keyboards to the default seat like real hardware —
# sway/input/input-manager.c handle_virtual_keyboard), and assert the focused
# client did NOT receive the key while the compositor DID fire the binding.
# Control: an unbound key MUST reach the client (proves the probe can see keys).
#
# Client-side reader: wev under a pty (wev buffers stdout when not on a tty —
# discovered empirically; `script -qfc` provides the pty).
#
# Gates: _PLAN_crossplatform_hotkeys.md "leak" items for wlroots sinks —
# proves a correctly-applied sway bind consumes the chord (no client leak).
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$HERE/sway_headless.sh"

rc=0
if ! sway_start; then
    skip "sway leak-probe" "substrate unavailable"
    exit 2
fi

# focused client = wev under pty (flushes output)
sway_run 'setsid script -qfc wev /tmp/xdg/wev.typescript >/dev/null 2>&1' || true
sleep 1.5
FOCUSED="$(sway_ipc -t get_tree | jq -r '[.. | objects | select(has("app_id")) | select(.focused==true) | .app_id] | join(",")' 2>/dev/null)"
if [ "$FOCUSED" != "wev" ]; then
    fail "sway leak-probe: wev not focused (focused=$FOCUSED)"
    sway_stop
    exit 1
fi
pass "sway leak-probe: wev focused in headless session"

# BINDING event monitor (in-container, async — see cases/sway_bind_verify.sh)
docker_exec "$TESTENV_CASE-sway-$$" bash -c "export SWAYSOCK=$SWAYSOCK XDG_RUNTIME_DIR=/tmp/xdg; nohup swaymsg -m -t subscribe '[\"binding\"]' > /tmp/xdg/leak-events.log 2>&1 &"
sleep 0.6

# --- bound chord: compositor consumes, client sees nothing ---
sway_ipc -- bindsym Ctrl+T nop vx_leak >/dev/null 2>&1
sway_run "wtype -M ctrl -k t -m ctrl"
sleep 1
# graceful wev quit INSIDE the container (never pkill on host)
docker_exec "$TESTENV_CASE-sway-$$" bash -c 'pkill -INT -x wev 2>/dev/null' || true
sleep 0.5
TS="$(docker_exec "$TESTENV_CASE-sway-$$" cat /tmp/xdg/wev.typescript 2>/dev/null || echo "")"
EVENTS="$(docker_exec "$TESTENV_CASE-sway-$$" cat /tmp/xdg/leak-events.log 2>/dev/null || echo "")"

if docker_exec "$TESTENV_CASE-sway-$$" bash -c 'grep -q "nop vx_leak" /tmp/xdg/leak-events.log 2>/dev/null'; then
    pass "bound chord: compositor fired BINDING event (consumed)"
else
    fail "bound chord: no BINDING event"
    rc=1
fi
if echo "$TS" | grep -q "sym: t"; then
    fail "LEAK: focused client received 't' despite bound chord"
    rc=1
else
    pass "bound chord: focused client received NO key event (no leak)"
fi

# --- control: unbound key MUST reach the client ---
docker_exec "$TESTENV_CASE-sway-$$" bash -c 'export WAYLAND_DISPLAY=wayland-1 XDG_RUNTIME_DIR=/tmp/xdg; nohup setsid script -qfc wev /tmp/xdg/wev2.typescript >/dev/null 2>&1 &' || true
sleep 1.5
sway_run "wtype -d 60 z"
sleep 1
docker_exec "$TESTENV_CASE-sway-$$" bash -c 'pkill -INT -x wev 2>/dev/null' || true
sleep 0.5
TS2="$(docker_exec "$TESTENV_CASE-sway-$$" cat /tmp/xdg/wev2.typescript 2>/dev/null || echo "")"
if echo "$TS2" | grep -q "sym: z"; then
    pass "control: unbound 'z' reached focused client (probe sensitivity proven)"
else
    fail "control: unbound 'z' NOT received by client — probe cannot detect leaks"
    rc=1
fi

sway_stop
exit $rc
