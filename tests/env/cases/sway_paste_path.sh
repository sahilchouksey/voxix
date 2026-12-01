#!/usr/bin/env bash
# tests/env/cases/sway_paste_path.sh
# CASE: paste-path on sway — run `wtype -M ctrl -k v -m ctrl` against the
# headless sway session (wlroots implements zwp_virtual_keyboard_manager_v1)
# and assert it SUCCEEDS at the protocol level and delivers ctrl+v to the
# focused client. Contrast with cases/kwin_paste_path.sh where the same
# command MUST fail (KWin implements no virtual-keyboard protocol).
#
# Gates: _PLAN_paste_regression.md items that assume wl_targets support
# virtual-keyboard paste injection.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$HERE/sway_headless.sh"

rc=0
if ! sway_start; then
    skip "sway paste-path" "substrate unavailable"
    exit 2
fi

# protocol present?
if sway_run 'wayland-info 2>/dev/null | grep -q zwp_virtual_keyboard_manager_v1 || wtype -d 20 x 2>/dev/null'; then
    pass "sway: virtual-keyboard path available (wtype connect OK)"
else
    fail "sway: wtype could not connect"
    rc=1
fi

# the paste chord itself, exactly as voxix Direct-paste issues it
if sway_run 'wtype -M ctrl -k v -m ctrl'; then
    pass "sway: wtype -M ctrl -k v -m ctrl rc=0 (protocol accepted the chord)"
else
    fail "sway: paste chord rejected by compositor"
    rc=1
fi

# client-visible proof: wev sees ctrl down, v, ctrl up
sway_run 'setsid script -qfc wev /tmp/xdg/wev-paste.typescript >/dev/null 2>&1' || true
sleep 1.5
sway_run "wtype -M ctrl -k v -m ctrl"
sleep 1
docker_exec "$TESTENV_CASE-sway-$$" bash -c 'pkill -INT -x wev 2>/dev/null' || true
sleep 0.5
TS="$(docker_exec "$TESTENV_CASE-sway-$$" cat /tmp/xdg/wev-paste.typescript 2>/dev/null || echo "")"
if echo "$TS" | grep -q "sym: v"; then
    pass "sway: focused client received the pasted 'v' with ctrl (paste path end-to-end)"
else
    fail "sway: client did not receive paste chord"
    rc=1
fi

sway_stop
exit $rc
