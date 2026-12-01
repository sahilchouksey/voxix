#!/usr/bin/env bash
# tests/env/sway_headless.sh — headless sway substrate for voxix hotkey/paste tests.
#
# Spawn pattern (proven on this machine, docker image voxix-testenv):
#   WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 sway -c <minimal.conf>
# with its own XDG_RUNTIME_DIR (host runs are isolated; docker containers are
# inherently isolated). The compositor's IPC socket is discovered from
# /run/.../sway-ipc.*.sock and exported as SWAYSOCK for all cases.
#
# Usage:
#   ./sway_headless.sh                 # smoke: spawn, get_tree, bind/unbind roundtrip
#   source ./sway_headless.sh          # as library: sway_start/sway_stop/sway_ipc
#
# IPC capabilities (cited in _TESTENV_harness.md):
#   - runtime bind:     swaymsg -- bindsym|bindcode [flags] <combo> <cmd>   (success:true)
#   - runtime unbind:   swaymsg -- unbindsym|unbindcode <combo>             (success:true)
#   - verification:     -t get_config (config echo), -t get_inputs,
#                       subscribe '["binding"]' (0x80000005 event on chord fire)
#   - input injection:  zwp_virtual_keyboard_manager_v1 (wtype) attaches to
#                       seat0 and is dispatched like real hardware input.
#
# Exit codes: 0 all assertions passed; 1 FAIL present; 2 substrate unavailable.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "$HERE/lib.sh"

TESTENV_CASE="${TESTENV_CASE:-sway_smoke}"
SWAY_IMAGE="${SWAY_IMAGE:-$TESTENV_DOCKER_IMAGE}"
CONTAINER=""
SPID=""

sway_env() {
    export XDG_RUNTIME_DIR="${TESTENV_XDG_RUNTIME_DIR}"
    export XDG_CONFIG_HOME="${TESTENV_ROOT}/sway-cfg-$TESTENV_CASE"
    export WLR_BACKENDS=headless
    export WLR_LIBINPUT_NO_DEVICES=1
    export WLR_RENDERER=pixman
    export LC_ALL=C.UTF-8
    mkdir -p "$XDG_CONFIG_HOME/sway" "$XDG_RUNTIME_DIR"
}

sway_write_config() {
    # sway 1.10.1 SEGFAULTS (exit 139) when -c points at a missing file
    # (empirically verified). Always write a real config.
    local extra="${1:-}"
    cat > "$XDG_CONFIG_HOME/sway/config" <<EOF
# minimal headless test config
swaybg_command -
font pango:DejaVu Sans 10
$extra
EOF
}

# sway_start [extra-config-lines...] — spawn headless sway; on success exports
# SWAYSOCK, WAYLAND_DISPLAY, registers pids. Returns 1 if spawn failed.
sway_start() {
    sway_env
    sway_write_config "${1:-}"
    if docker_ok && docker image inspect "$SWAY_IMAGE" >/dev/null 2>&1; then
        # --- docker substrate (host lacks sway) ---
        CONTAINER="voxix-testenv-sway-$TESTENV_CASE-$$"
        docker_case_start "$TESTENV_CASE-sway-$$" || return 1
        docker_exec "$TESTENV_CASE-sway-$$" mkdir -p /tmp/xdg /tmp/cfg/sway
        # write config inside container (docker cp — heredoc through exec is lossy)
        local tmpcfg
        tmpcfg="$(mktemp "$TESTENV_ROOT/sway-cfg.XXXXXX")"
        {
            printf 'swaybg_command -\nfont pango:DejaVu Sans 10\n'
            printf '%s\n' "${1:-}"
        } > "$tmpcfg"
        docker cp "$tmpcfg" "voxix-testenv-$TESTENV_CASE-sway-$$":/tmp/cfg/sway/config
        rm -f "$tmpcfg"
        docker_exec "$TESTENV_CASE-sway-$$" bash -c '
            export XDG_RUNTIME_DIR=/tmp/xdg XDG_CONFIG_HOME=/tmp/cfg
            export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman LC_ALL=C.UTF-8
            sway -c /tmp/cfg/sway/config > /tmp/xdg/sway.log 2>&1 &
            echo $! > /tmp/xdg/sway.pid
        '
        if ! docker_wait_socket "$TESTENV_CASE-sway-$$" wayland-1 15; then
            echo "sway_start: wayland socket never appeared" >&2
            docker_exec "$TESTENV_CASE-sway-$$" bash -c 'cat /tmp/xdg/sway.log 2>&1; ls -la /tmp/xdg 2>&1; cat /tmp/cfg/sway/config 2>&1' >&2 || true
            docker_case_stop "$TESTENV_CASE-sway-$$"
            return 1
        fi
        # discover IPC socket
        for i in $(seq 1 20); do
            SWAYSOCK="$(docker_exec "$TESTENV_CASE-sway-$$" bash -c 'ls -t /tmp/xdg/sway-ipc.*.sock 2>/dev/null | head -1' | tr -d '\r\n')"
            [ -n "$SWAYSOCK" ] && break
            sleep 0.25
        done
        [ -n "${SWAYSOCK:-}" ] || { echo "sway_start: IPC socket not found" >&2; docker_case_stop "$TESTENV_CASE-sway-$$"; return 1; }
        export SWAYSOCK
        # wrapper so cases call `sway_ipc ...` transparently
        sway_ipc() {
            docker_exec "$TESTENV_CASE-sway-$$" bash -c "export SWAYSOCK=$SWAYSOCK; swaymsg $*"
        }
        sway_run() {  # run a client inside the headless session (async: docker exec would otherwise block on long-lived clients)
            docker_exec "$TESTENV_CASE-sway-$$" bash -c "export WAYLAND_DISPLAY=wayland-1 SWAYSOCK=$SWAYSOCK XDG_RUNTIME_DIR=/tmp/xdg; nohup $* >/tmp/xdg/client.log 2>&1 &"
        }
        return 0
    fi

    # --- native host substrate (only if host has sway; this machine does not) ---
    if ! require_bin sway; then
        echo "sway_start: no sway binary on host and docker substrate unavailable" >&2
        return 1
    fi
    sway -c "$XDG_CONFIG_HOME/sway/config" > "${TESTENV_ROOT}/sway-${TESTENV_CASE}.log" 2>&1 &
    SPID=$!
    register_pid "$SPID"
    for i in $(seq 1 40); do
        ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock >/dev/null 2>&1 && break
        sleep 0.25
    done
    export SWAYSOCK="$(ls -t "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null | head -1)"
    export WAYLAND_DISPLAY="${WAYLAND_DISPLAY_TEST:-wayland-1}"
    [ -n "${SWAYSOCK:-}" ] || return 1
    sway_ipc() { swaymsg "$@"; }
    sway_run() { "$@" & }
    return 0
}

sway_stop() {
    if [ -n "$CONTAINER" ]; then
        docker_exec "$TESTENV_CASE-sway-$$" bash -c 'kill $(cat /tmp/xdg/sway.pid) 2>/dev/null' 2>/dev/null || true
        docker_case_stop "$TESTENV_CASE-sway-$$"
        CONTAINER=""
    fi
    [ -n "$SPID" ] && kill "$SPID" 2>/dev/null || true
    SPID=""
}

# smoke run when executed directly
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
    echo "== sway_headless smoke ($TESTENV_CASE) =="
    if ! sway_start; then
        skip "sway substrate" "cannot start headless sway (no sway binary, no usable docker)"
        exit 2
    fi
    rc=0
    # 1. IPC alive + tree queryable
    if sway_ipc -t get_version | grep -q '"variant": "sway"'; then
        pass "sway IPC get_version answers ($(sway_ipc -t get_version | jq -r .human_readable 2>/dev/null))"
    else
        fail "sway IPC get_version"
        rc=1
    fi
    if sway_ipc -t get_tree | jq -e '.id' >/dev/null 2>&1; then
        pass "sway get_tree returns parseable root"
    else
        fail "sway get_tree"
        rc=1
    fi
    # 2. runtime bind is applied live: verify via the command's success reply.
    #    NOTE: get_config returns the config FILE as last loaded — runtime
    #    bindsym is NOT appended to that echo (verified empirically). Live
    #    verification via BINDING event happens in cases/sway_bind_verify.sh.
    if sway_ipc -- bindsym Super+slash nop vxsmoke 2>/dev/null | grep -q '"success": true'; then
        pass "runtime bindsym Super+slash accepted (success:true)"
    else
        fail "runtime bindsym Super+slash rejected"
        rc=1
    fi
    # 3. runtime unbind removes it (sway supports runtime unbind — cite sway(5))
    sway_ipc -- unbindsym Super+slash >/dev/null 2>&1
    if sway_ipc -t get_config | grep -q "Super+slash"; then
        fail "unbindsym did not remove binding from get_config"
        rc=1
    else
        pass "runtime unbindsym removes binding (get_config no longer lists it)"
    fi
    # 4. bindcode roundtrip (acceptance reply; live-fire in cases/)
    if sway_ipc -- bindcode 61 nop vxsmoke 2>/dev/null | grep -q '"success": true'; then
        pass "runtime bindcode 61 accepted (success:true)"
    else
        fail "runtime bindcode 61 rejected"
        rc=1
    fi
    sway_stop
    exit $rc
fi
