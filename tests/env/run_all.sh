#!/usr/bin/env bash
# tests/env/run_all.sh — orchestrator: runs every case, emits TAP-ish
# PASS/SKIP/FAIL lines plus a summary, exits nonzero on any FAIL.
#
# Substrates:
#   sway (docker: sway 1.10.1)      — cases/sway_*.sh
#   kwin (docker: KWin 6.3.6)       — cases/kwin_*.sh
#   Xvfb+i3 (docker: i3 4.24)       — cases/x11_bind_leak.sh
#   gnome headless (native mutter)  — cases/gnome_headless_portal.sh
#
# Requires the substrate image: ./build_image.sh (docker missing/absent image
# => those cases SKIP with reason; the gnome native case still runs).
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$HERE"

if [ "${1:-}" = "--build" ]; then
    ./build_image.sh
fi

# make sure lib.sh's protected-pid guard and cleanup are used by all cases
export TESTENV_ROOT="${TESTENV_ROOT:-/tmp/opencode/testenv/work}"
mkdir -p "$TESTENV_ROOT"

SUMMARY_PASS=0
SUMMARY_FAIL=0
SUMMARY_SKIP=0
declare -a FAILED_CASES=()

run_case() {
    local script="$1"
    echo "== CASE: $(basename "$script") =="
    local out
    out="$(TESTENV_CASE="$(basename "$script" .sh)-$$" timeout 300 bash "$script" 2>&1)"
    local crc=$?
    echo "$out" | sed 's/^/    /'
    # tally TAP-ish lines from the case output
    local p f s
    p=$(echo "$out" | grep -c '^ok -' || true)
    f=$(echo "$out" | grep -c '^not ok -' || true)
    s=$(echo "$out" | grep -c '# SKIP -' || true)
    SUMMARY_PASS=$((SUMMARY_PASS + p))
    SUMMARY_FAIL=$((SUMMARY_FAIL + f))
    SUMMARY_SKIP=$((SUMMARY_SKIP + s))
    if [ $f -gt 0 ] || { [ $crc -ne 0 ] && [ $crc -ne 2 ]; }; then
        FAILED_CASES+=("$(basename "$script") (rc=$crc)")
        echo "RESULT: FAIL"
    elif [ $crc -eq 2 ]; then
        echo "RESULT: SKIP (substrate unavailable)"
    else
        echo "RESULT: PASS"
    fi
    echo
}

# substrate image present?
if docker info >/dev/null 2>&1 && docker image inspect "${TESTENV_DOCKER_IMAGE:-voxix-testenv:latest}" >/dev/null 2>&1; then
    HAVE_DOCKER_SUBSTRATE=1
else
    HAVE_DOCKER_SUBSTRATE=0
    echo "NOTE: docker substrate image missing — docker-backed cases will SKIP"
    echo "      (build with: $0 --build)"
    echo
fi

if [ "$HAVE_DOCKER_SUBSTRATE" = 1 ]; then
    run_case cases/sway_bind_verify.sh
    run_case cases/sway_leak_probe.sh
    run_case cases/sway_paste_path.sh
    run_case cases/sway_layout_matrix.sh
    run_case cases/kwin_bind_verify.sh
    run_case cases/kwin_paste_path.sh
    run_case cases/x11_bind_leak.sh
fi
run_case cases/gnome_headless_portal.sh

echo "================ SUMMARY ================"
echo "pass: $SUMMARY_PASS  fail: $SUMMARY_FAIL  skip: $SUMMARY_SKIP"
if [ ${#FAILED_CASES[@]} -gt 0 ]; then
    echo "failed cases: ${FAILED_CASES[*]}"
fi

# leftover-process guard: no voxix-testenv containers may remain
LEFTOVER="$(docker ps -a --format '{{.Names}}' 2>/dev/null | grep -c '^voxix-testenv-' || true)"
echo "leftover voxix-testenv containers: $LEFTOVER"
if [ "$LEFTOVER" != "0" ]; then
    echo "CLEANUP FAILURE — force removing:"
    docker ps -a --format '{{.Names}}' | grep '^voxix-testenv-' | while read -r c; do
        echo "  docker rm -f $c"
        docker rm -f "$c" >/dev/null 2>&1 || true
    done
    SUMMARY_FAIL=$((SUMMARY_FAIL + 1))
fi

echo "========================================="
[ "$SUMMARY_FAIL" -eq 0 ] && exit 0 || exit 1
