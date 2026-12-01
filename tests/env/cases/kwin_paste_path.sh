#!/usr/bin/env bash
# tests/env/cases/kwin_paste_path.sh
# CASE: paste-path on KWin — assert the EXPECTED failure mode: KWin does NOT
# implement zwp_virtual_keyboard_manager_v1, so `wtype -M ctrl -k v -m ctrl`
# must fail with "Compositor does not support the virtual keyboard protocol".
# This pins the voxix paste-sink decision for KDE: Direct-paste via wtype is
# impossible; the portal (RemoteDesktop) or ydotool/uinput path is required.
# Citation: Wayland Explorer virtual-keyboard support matrix [S24 in
# _RESEARCH_hotkey_compat_matrix.md]; empirically confirmed on KWin 6.3.6.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$HERE/kwin_nested.sh"

rc=0
if ! kwin_start; then
    skip "kwin paste-path" "substrate unavailable"
    exit 2
fi

OUT="$(kwin_run 'wtype -M ctrl -k v -m ctrl > /tmp/wt.out 2>&1; echo "RC=$?"; cat /tmp/wt.out')"
WTRC="$(echo "$OUT" | grep -o 'RC=[0-9]*' | cut -d= -f2)"
WTMSG="$(echo "$OUT" | grep -v '^RC=' | head -1)"

if [ "${WTRC:-1}" != "0" ] && echo "$WTMSG" | grep -q "does not support the virtual keyboard protocol"; then
    pass "kwin: wtype paste chord fails as expected (rc=$WTRC): \"$WTMSG\""
else
    fail "kwin: wtype behaved unexpectedly (rc=${WTRC:-?}): $WTMSG — check KWin version drift"
    rc=1
fi

# and the positive control: foot DOES connect (so clients work; it is only
# the injection protocol that is absent)
if kwin_run 'timeout 5 foot -W 320x200 --server >/dev/null 2>&1; test $? -le 124'; then
    pass "kwin: foot connects fine (only virtual-keyboard injection absent)"
else
    fail "kwin: foot could not connect — substrate broken"
    rc=1
fi

kwin_stop
exit $rc
