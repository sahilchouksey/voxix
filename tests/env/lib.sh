#!/usr/bin/env bash
# tests/env/lib.sh — shared helpers for voxix simulated-environment tests.
#
# Rules honored by every consumer:
#   - NEVER inject input into the user's running Hyprland session. All synthetic
#     input happens inside headless/nested sessions we spawn ourselves, using a
#     private $XDG_RUNTIME_DIR and a private dbus session when possible.
#   - Every spawned process is recorded and torn down on EXIT (and INT/TERM).
#
# TAP-ish result lines: "ok N - desc" / "not ok N - desc" / "ok N # SKIP - desc"

set -euo pipefail

# ---------------------------------------------------------------------------
# guards
# ---------------------------------------------------------------------------

# Pids that must never be touched (user's live voxix app + daemon, Hyprland).
_VOXX_PROTECTED_PIDS=(1887656 1887731)

TESTENV_ROOT="${TESTENV_ROOT:-/tmp/opencode/testenv/work}"
mkdir -p "$TESTENV_ROOT"

# Private runtime dir so sockets never collide with the user's session and
# nothing we spawn can reach the user's WAYLAND_DISPLAY by accident.
_setup_private_runtime() {
    local tag="$1"
    TESTENV_XDG_RUNTIME_DIR="${TESTENV_ROOT}/runtime-$tag"
    mkdir -p "$TESTENV_XDG_RUNTIME_DIR"
    chmod 700 "$TESTENV_XDG_RUNTIME_DIR"
    export XDG_RUNTIME_DIR="$TESTENV_XDG_RUNTIME_DIR"
}
_setup_private_runtime "default"

# Cleanup registry. register_pid marks pids; cleanup_all kills them (except
# protected ones) in reverse spawn order.
_TESTENV_PIDS=()
register_pid() { _TESTENV_PIDS+=("$1"); }

cleanup_all() {
    local pid
    for pid in "${_TESTENV_PIDS[@]:-}"; do
        [ -n "$pid" ] || continue
        # never touch protected pids
        local protected=0
        for p in "${_VOXX_PROTECTED_PIDS[@]}"; do
            [ "$pid" = "$p" ] && protected=1
        done
        [ "$protected" = 1 ] && continue
        kill "$pid" 2>/dev/null || true
    done
    # grace, then SIGKILL any survivors
    sleep 0.4
    for pid in "${_TESTENV_PIDS[@]:-}"; do
        [ -n "$pid" ] || continue
        local protected=0
        for p in "${_VOXX_PROTECTED_PIDS[@]}"; do
            [ "$pid" = "$p" ] && protected=1
        done
        [ "$protected" = 1 ] && continue
        kill -9 "$pid" 2>/dev/null || true
    done
    rm -rf "$TESTENV_XDG_RUNTIME_DIR" 2>/dev/null || true
}
trap cleanup_all EXIT
trap 'cleanup_all; exit 143' INT TERM

# ---------------------------------------------------------------------------
# TAP-ish reporting (used by run_all.sh; a case run standalone prints too)
# ---------------------------------------------------------------------------

TESTENV_FAILURES=0
TESTENV_PASSNAME=""

pass()  { printf 'ok - %s\n' "$*"; }
fail()  { TESTENV_FAILURES=$((TESTENV_FAILURES+1)); printf 'not ok - %s\n' "$*"; }
skip()  { printf 'ok - %s # SKIP - %s\n' "$1" "${2:-reason unspecified}"; }
check() { if "$@" >/dev/null 2>&1; then pass "check: $*"; else fail "check: $*"; fi; }

require_bin() {
    # require_bin <binary> <what-for>  -> returns 1 if missing (caller SKIPs)
    command -v "$1" >/dev/null 2>&1
}

# Wait for a file to exist, up to N seconds (0.1s steps).
wait_for_file() {
    local path="$1" timeout="${2:-10}" i
    for ((i = 0; i < timeout * 10; i++)); do
        [ -e "$path" ] && return 0
        sleep 0.1
    done
    return 1
}

# Wait until a predicate command succeeds, up to N seconds (0.25s steps).
wait_for() {
    local timeout="${1:-15}"; shift
    local i
    for ((i = 0; i < timeout * 4; i++)); do
        if "$@" >/dev/null 2>&1; then return 0; fi
        sleep 0.25
    done
    return 1
}

# Private dbus session. On the host we use dbus-run-session-style isolation by
# exporting DBUS_SESSION_BUS_ADDRESS to a fresh dbus-daemon (dbus-broker on
# this host ignores --fork; use dbus-daemon from dbus-x11 which is installed).
TESTENV_DBUS_PID=""
start_private_dbus() {
    local conf
    conf="$(mktemp "$TESTENV_ROOT/dbus-conf.XXXXXX.xml")"
    cat > "$conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=$TESTENV_XDG_RUNTIME_DIR</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
    local addrfile
    addrfile="$(mktemp "$TESTENV_ROOT/dbus-addr.XXXXXX")"
    dbus-daemon --nopidfile --address="unix:path=$TESTENV_XDG_RUNTIME_DIR/dbus-bus" \
        --config-file="$conf" --print-address=1 --print-pid=1 > "$addrfile" 2>/dev/null &
    TESTENV_DBUS_PID=$!
    register_pid "$TESTENV_DBUS_PID"
    wait_for_file "$TESTENV_XDG_RUNTIME_DIR/dbus-bus" 5 || return 1
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$TESTENV_XDG_RUNTIME_DIR/dbus-bus"
    rm -f "$conf" "$addrfile"
    return 0
}

stop_private_dbus() {
    [ -n "$TESTENV_DBUS_PID" ] || return 0
    kill "$TESTENV_DBUS_PID" 2>/dev/null || true
    TESTENV_DBUS_PID=""
}

# ---------------------------------------------------------------------------
# Docker substrate for compositors missing on the host (sway, kwin_wayland,
# Xvfb). Requires: docker daemon reachable, image built by build_image.sh.
# ---------------------------------------------------------------------------
TESTENV_DOCKER_IMAGE="${TESTENV_DOCKER_IMAGE:-voxix-testenv:latest}"

docker_ok() {
    docker info >/dev/null 2>&1
}

# docker_exec <case-id> <cmd...>  — run inside container "voxix-testenv-<case-id>"
docker_exec() {
    local cid="$1"; shift
    docker exec "voxix-testenv-$cid" "$@"
}

docker_case_start() {
    local cid="$1"; shift
    # shared memory for compositor shm buffers; --rm for auto-cleanup
    docker run -d --rm --name "voxix-testenv-$cid" --shm-size=64m \
        -e XDG_RUNTIME_DIR=/tmp/xdg \
        "$TESTENV_DOCKER_IMAGE" sleep infinity >/dev/null
}

docker_case_stop() {
    local cid="$1"
    docker rm -f "voxix-testenv-$cid" >/dev/null 2>&1 || true
}

# Docker containers cannot see host $TESTENV_XDG_RUNTIME_DIR; compositor
# sockets live inside the container, clients join via docker exec. Helper to
# wait for a wayland socket inside a container.
docker_wait_socket() {
    local cid="$1" name="$2" timeout="${3:-15}"
    docker_exec "$cid" bash -c "for i in \$(seq 1 $((timeout * 4))); do [ -S /tmp/xdg/$name ] && exit 0; sleep 0.25; done; exit 1"
}
