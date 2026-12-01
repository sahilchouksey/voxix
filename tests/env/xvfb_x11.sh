#!/usr/bin/env bash
# tests/env/xvfb_x11.sh — Xvfb + i3 substrate for voxix X11-path hotkey tests.
#
# Spawn pattern (proven on this machine, docker image voxix-testenv):
#   Xvfb :N -screen 0 800x600x24
#   i3 -c <config>          (i3 4.24 in Debian trixie image)
#   xdotool for focus/query + XTEST injection INTO OUR OWN DISPLAY ONLY.
#
# i3 constraint (proven empirically, see harness doc §X11):
#   - `i3-msg 'bindsym ...'` at runtime is a PARSE ERROR: "Expected one of
#     these tokens: ..." — i3 has no runtime bind command. The only runtime
#     path is: rewrite the config file, then `i3-msg reload`, then verify
#     with `i3-msg -t get_config`. This matters for the voxix sink design:
#     on i3, re-binding must be implemented as config-rewrite+reload.
#   - sway accepts runtime bindsym (contrast, same IPC family).
#
# Exit codes: 0 pass; 1 FAIL; 2 substrate unavailable.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$HERE/lib.sh"

TESTENV_CASE="${TESTENV_CASE:-x11_smoke}"
XVFB_DISPLAY="${XVFB_DISPLAY:-:92}"

x11_start() {
    if ! docker_ok || ! docker image inspect "$TESTENV_DOCKER_IMAGE" >/dev/null 2>&1; then
        if ! require_bin Xvfb || ! require_bin i3; then
            echo "x11_start: no Xvfb/i3 on host and no docker substrate" >&2
            return 1
        fi
    fi
    docker_case_start "$TESTENV_CASE-x11-$$" || return 1
    docker_exec "$TESTENV_CASE-x11-$$" mkdir -p /tmp/xdg /tmp/cfg
    docker_exec "$TESTENV_CASE-x11-$$" bash -c '
        printf "font pango:monospace 8\n" > /tmp/cfg/i3.conf
        export DISPLAY=:92
        Xvfb :92 -screen 0 800x600x24 > /tmp/xdg/Xvfb.log 2>&1 &
        echo $! > /tmp/xdg/Xvfb.pid
        for i in $(seq 1 40); do xdpyinfo -display :92 >/dev/null 2>&1 && break; sleep 0.25; done
        i3 -c /tmp/cfg/i3.conf > /tmp/xdg/i3.log 2>&1 &
        echo $! > /tmp/xdg/i3.pid
        sleep 1
    '
    # verify X server answers
    if ! docker_exec "$TESTENV_CASE-x11-$$" bash -c 'xdpyinfo -display :92 >/dev/null 2>&1'; then
        echo "x11_start: Xvfb never answered; log:" >&2
        docker_exec "$TESTENV_CASE-x11-$$" bash -c 'tail -5 /tmp/xdg/Xvfb.log' >&2 || true
        docker_case_stop "$TESTENV_CASE-x11-$$"
        return 1
    fi
    x11_run() { docker_exec "$TESTENV_CASE-x11-$$" bash -c "export DISPLAY=:92 XDG_RUNTIME_DIR=/tmp/xdg LC_ALL=C.UTF-8; $*"; }
    return 0
}

x11_stop() {
    docker_exec "$TESTENV_CASE-x11-$$" bash -c '
        kill $(cat /tmp/xdg/i3.pid 2>/dev/null) 2>/dev/null
        kill $(cat /tmp/xdg/Xvfb.pid 2>/dev/null) 2>/dev/null
    ' 2>/dev/null || true
    docker_case_stop "$TESTENV_CASE-x11-$$"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    echo "== xvfb_x11 smoke ($TESTENV_CASE) =="
    if ! x11_start; then
        skip "xvfb+i3 substrate" "cannot start Xvfb/i3 (missing binaries + no docker image)"
        exit 2
    fi
    rc=0
    # 1. X server geometry
    if x11_run 'xdpyinfo | grep -q "dimensions:.*800x600"'; then
        pass "Xvfb :92 answers, 800x600x24"
    else
        fail "Xvfb display not answering"
        rc=1
    fi
    # 2. i3 is the window manager (query via IPC)
    if x11_run 'i3-msg -t get_version' | grep -q '"human_readable":"4\.'; then
        pass "i3 IPC alive: $(x11_run 'i3-msg -t get_version' | jq -r .human_readable 2>/dev/null)"
    else
        fail "i3 IPC not answering"
        rc=1
    fi
    # 3. probe window + focus + xdotool query
    if x11_run 'xterm -title probe-term -e sleep 30 & sleep 1.5; xdotool getactivewindow >/dev/null 2>&1'; then
        pass "xdotool getactivewindow works with a mapped probe window"
    else
        fail "xdotool getactivewindow failed"
        rc=1
    fi
    # 4. XTEST injection into OUR display (host-safe: own Xvfb)
    if x11_run 'WID=$(xdotool search --name probe-term | head -1); xdotool key --window $WID ctrl+t'; then
        pass "XTEST injection (xdotool key) into our Xvfb succeeds"
    else
        fail "XTEST injection failed"
        rc=1
    fi
    # 5. CONSTRAINT PROOF: i3-msg runtime bindsym is a parse error
    #    (i3 exits 1 with an ERROR: banner on stderr when no WM is reachable;
    #    with WM running it emits JSON parse_error on stdout and rc=2.)
    if x11_run "OUT=\$(i3-msg bindsym Mod4+slash exec /bin/true 2>/dev/null); echo \"\$OUT\" | grep -c '\"success\":false'" | grep -q '^1$'; then
        pass "CONSTRAINT: i3 runtime bindsym over IPC is a parse error (config+reload is the only path)"
    else
        fail "i3 runtime bind unexpectedly accepted (version drift?) — re-verify constraint"
        rc=1
    fi
    # 6. config+reload path works: rewrite config, reload, verify via get_config
    if x11_run '
        printf "font pango:monospace 8\nbindsym Mod4+slash exec /bin/true\n" > /tmp/cfg/i3.conf
        i3-msg reload >/dev/null 2>&1 && sleep 0.5
        i3-msg -t get_config | grep -q "Mod4+slash"
    '; then
        pass "i3 config-rewrite + reload + get_config verification works"
    else
        fail "i3 config+reload bind path failed"
        rc=1
    fi
    # 7. ...and unbind is the same dance (remove line, reload)
    if x11_run '
        printf "font pango:monospace 8\n" > /tmp/cfg/i3.conf
        i3-msg reload >/dev/null 2>&1 && sleep 0.5
        i3-msg -t get_config | grep -q "Mod4+slash" && exit 1 || exit 0
    '; then
        pass "i3 config-rewrite + reload removes the binding (get_config clean)"
    else
        fail "i3 unbind via config+reload failed"
        rc=1
    fi
    x11_stop
    exit $rc
fi
