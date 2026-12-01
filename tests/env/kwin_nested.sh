#!/usr/bin/env bash
# tests/env/kwin_nested.sh — nested/virtual KWin substrate for voxix hotkey tests.
#
# Spawn pattern (proven on this machine, docker image voxix-testenv, KWin
# 6.3.6 from Debian trixie; upstream latest is 6.8.4 — see harness doc):
#   kwin_wayland --virtual --socket <name>     (render to virtual framebuffer)
# under a PRIVATE dbus session (kglobalaccel lives on dbus).
#
# Container note: Debian's kwin_wayland ships filecap cap_sys_nice; docker
# exec of a file with filecap fails EPERM, so the image strips it
# (Dockerfile: setcap -r /usr/bin/kwin_wayland).
#
# KWin capabilities (cited in _TESTENV_harness.md):
#   - NO runtime bind API over IPC: global shortcuts live in KGlobalAccel,
#     queried/registered via D-Bus (org.kde.kglobalaccel) or kwriteconfig6 +
#     kglobalaccel5/6 config reload — config-file + daemon path, not IPC.
#   - NO zwp_virtual_keyboard_manager_v1 (proven: wtype fails with
#     "Compositor does not support the virtual keyboard protocol", rc=1)
#     -> paste-path case asserts that EXPECTED failure.
#   - D-Bus names present in the virtual session (proven): org.kde.KWin,
#     org.kde.KWin.HighlightWindow, org.kde.kglobalaccel.
#
# Exit codes: 0 pass; 1 FAIL; 2 substrate unavailable.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$HERE/lib.sh"

TESTENV_CASE="${TESTENV_CASE:-kwin_smoke}"

kwin_start() {
    if ! docker_ok || ! docker image inspect "$TESTENV_DOCKER_IMAGE" >/dev/null 2>&1; then
        echo "kwin_start: docker substrate unavailable (host has no kwin_wayland)" >&2
        return 1
    fi
    docker_case_start "$TESTENV_CASE-kwin-$$" || return 1
    docker_exec "$TESTENV_CASE-kwin-$$" mkdir -p /tmp/xdg
    # spawn kwin --virtual under a private dbus-run-session inside the
    # container; persist DBUS_SESSION_BUS_ADDRESS so later docker execs can
    # join the same private bus (dbus-run-session writes it into its env only).
    docker_exec "$TESTENV_CASE-kwin-$$" bash -c '
        export XDG_RUNTIME_DIR=/tmp/xdg LC_ALL=C.UTF-8 QT_QPA_PLATFORM=offscreen
        dbus-run-session -- bash -c "
            echo \"export DBUS_SESSION_BUS_ADDRESS=\$DBUS_SESSION_BUS_ADDRESS\" > /tmp/xdg/dbus-env.sh
            kwin_wayland --virtual --socket kwin-test > /tmp/xdg/kwin.log 2>&1 &
            echo \$! > /tmp/xdg/kwin.pid
            wait
        " &
        echo $! > /tmp/xdg/dbus-run.pid
    '
    if ! docker_wait_socket "$TESTENV_CASE-kwin-$$" kwin-test 25; then
        echo "kwin_start: socket never appeared; log:" >&2
        docker_exec "$TESTENV_CASE-kwin-$$" bash -c 'tail -15 /tmp/xdg/kwin.log' >&2 || true
        docker_case_stop "$TESTENV_CASE-kwin-$$"
        return 1
    fi
    kwin_run() { docker_exec "$TESTENV_CASE-kwin-$$" bash -c "source /tmp/xdg/dbus-env.sh 2>/dev/null; export WAYLAND_DISPLAY=kwin-test XDG_RUNTIME_DIR=/tmp/xdg QT_QPA_PLATFORM=offscreen LC_ALL=C.UTF-8; $*"; }
    return 0
}

kwin_stop() {
    docker_exec "$TESTENV_CASE-kwin-$$" bash -c '
        kill $(cat /tmp/xdg/kwin.pid 2>/dev/null) 2>/dev/null
        kill $(cat /tmp/xdg/dbus-run.pid 2>/dev/null) 2>/dev/null
    ' 2>/dev/null || true
    docker_case_stop "$TESTENV_CASE-kwin-$$"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    echo "== kwin_nested smoke ($TESTENV_CASE) =="
    if ! kwin_start; then
        skip "kwin substrate" "cannot start kwin_wayland --virtual (missing binary + no docker image)"
        exit 2
    fi
    rc=0
    # 1. wayland socket alive + a client connects
    if kwin_run 'timeout 5 foot -W 320x200 --server 2>&1 | grep -qv "failed"'; then
        pass "foot connects to kwin --virtual wayland socket"
    else
        fail "foot cannot connect to kwin --virtual"
        rc=1
    fi
    # 2. wtype EXPECTED failure (no virtual-keyboard protocol on KWin)
    WTOUT="$(kwin_run 'wtype hello > /tmp/wt.out 2>&1; echo "RC=$?"; cat /tmp/wt.out' 2>/dev/null)"
    WTRC="$(echo "$WTOUT" | grep -o 'RC=[0-9]*' | cut -d= -f2)"
    WTERR="$(echo "$WTOUT" | grep -v '^RC=' | head -1)"
    if [ "${WTRC:-1}" = "1" ] && echo "$WTERR" | grep -q "does not support the virtual keyboard protocol"; then
        pass "wtype fails as expected on KWin (rc=1): \"$WTERR\""
    else
        fail "wtype on KWin behaved unexpectedly (rc=${WTRC:-?}): $WTERR"
        rc=1
    fi
    # 3. D-Bus global-shortcut plane exists
    if kwin_run 'busctl --user list 2>/dev/null | grep -q org.kde.kglobalaccel'; then
        pass "org.kde.kglobalaccel D-Bus name present (global shortcut plane)"
    else
        fail "org.kde.kglobalaccel not present on private session bus"
        rc=1
    fi
    if kwin_run 'busctl --user list 2>/dev/null | grep -Eq "^org\.kde\.KWin[[:space:]]"'; then
        pass "org.kde.KWin D-Bus name present"
    else
        fail "org.kde.KWin not present"
        rc=1
    fi
    kwin_stop
    exit $rc
fi
