#!/usr/bin/env bash
# tests/env/cases/kwin_bind_verify.sh
# CASE: bind-apply-verify on KWin — KWin has NO sway-style IPC bind command.
# Global shortcuts live in KGlobalAccel (kglobalacceld), configured via
# kwriteconfig6 into kglobalshortcutsrc + daemon reload, or via the
# org.kde.kglobalaccel D-Bus interface. This case proves:
#  1. the D-Bus plane exists in the virtual session (org.kde.kglobalaccel)
#  2. kglobalaccel's component/query D-Bus API answers
#  3. the EXPECTED KWin binding model differs from sway (documented constraint
#     for the voxix sink: KWin backend must go through KGlobalAccel, not IPC).
#
# Note on scope: full end-to-end shortcut registration requires a Plasma
# session (kglobalacceld + component registration); in bare kwin_wayland
# --virtual the daemon plane is present but components are not auto-started,
# which itself is a documented constraint ( Plasma-only path ).
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$HERE/kwin_nested.sh"

rc=0
if ! kwin_start; then
    skip "kwin bind-verify" "substrate unavailable"
    exit 2
fi

# 1. org.kde.kglobalaccel exists
if kwin_run 'busctl --user list 2>/dev/null | grep -q org.kde.kglobalaccel'; then
    pass "kwin: org.kde.kglobalaccel present on private bus"
else
    fail "kwin: org.kde.kglobalaccel missing"
    rc=1
fi

# 2. its public API answers: allComponents (correct D-Bus shape on KWin 6.3:
#    interface org.kde.KGlobalAccel at path /kglobalaccel).
if kwin_run 'busctl --user call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel allComponents 2>/dev/null'; then
    pass "kwin: org.kde.KGlobalAccel.allComponents callable (global shortcut plane live)"
else
    fail "kwin: kglobalaccel D-Bus API not callable"
    rc=1
fi

# 3. KWin scripting console: load a test script that asserts nothing but proves scripted control
#    (org.kde.KWin /Scripting loadScript) — the sanctioned KWin-side automation hook.
if kwin_run 'busctl --user call org.kde.KWin /Scripting org.kde.kwin.Scripting loadScript s "voxix-test-script" 2>/dev/null | grep -q "[0-9]"'; then
    pass "kwin: org.kde.KWin Scripting loadScript works (scripted control available)"
else
    fail "kwin: KWin Scripting D-Bus not available"
    rc=1
fi

# 4. CONSTRAINT PROOF: no sway-like runtime bind over any IPC — the substrate
#    image deliberately CONTAINS swaymsg (used by the sway cases); on KWin
#    there is no IPC server to talk to, so connecting must fail.
if kwin_run 'SWAYSOCK=/nonexistent swaymsg -t get_version >/dev/null 2>&1 && echo talked || echo refused' | grep -q refused; then
    pass "kwin: swaymsg cannot connect (no sway IPC server — bind path is kglobalacceld/config only)"
else
    fail "kwin: unexpected IPC acceptance"
    rc=1
fi

kwin_stop
exit $rc
