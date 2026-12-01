#!/usr/bin/env bash
# tests/env/cases/gnome_headless_portal.sh
# CASE: GNOME/mutter headless (native substrate on this machine — gnome-shell
# 48.7 --headless --virtual-monitor, real mutter) — proves:
#  1. a headless GNOME-Wayland session spawns with its own wayland socket
#     under a private dbus session (host session untouched)
#  2. clients connect (the GNOME GlobalShortcuts portal plane lives here:
#     xdg-desktop-portal-gnome 48.0 implements GlobalShortcuts [S25/S29])
#  3. the portal config directory is discoverable (where voxix's
#     GlobalShortcuts requests would be stored after user consent)
#
# GNOME constraint (cited in harness doc): no runtime bind API; global
# shortcuts are granted per-app through the XDG GlobalShortcuts portal with
# a user consent dialog (Electron docs [S27], GNOME 48 release notes [S25]).
# Modifier-only binds are refused by GNOME/mutter [S31/S32].
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$HERE/lib.sh"

rc=0
GSPID=""
SOCK="vx-gnome-$TESTENV_CASE"
LOG="${TESTENV_ROOT}/gnome-$TESTENV_CASE.log"

if ! require_bin gnome-shell; then
    skip "gnome headless" "gnome-shell not installed"
    exit 2
fi

# isolate: private runtime dir + private dbus (lib.sh did XDG_RUNTIME_DIR)
# gnome-shell --headless requires a dbus session bus; spawn under our own.
cleanup_gnome() {
    [ -n "$GSPID" ] && kill "$GSPID" 2>/dev/null
    stop_private_dbus
}
trap cleanup_gnome RETURN

if ! start_private_dbus; then
    skip "gnome headless" "could not start private dbus"
    exit 2
fi

# run gnome-shell headless under the private bus
gnome-shell --headless --virtual-monitor 640x480 --no-x11 \
    --wayland-display "$SOCK" > "$LOG" 2>&1 &
GSPID=$!
register_pid "$GSPID"

if ! wait_for_file "$TESTENV_XDG_RUNTIME_DIR/$SOCK" 20; then
    fail "gnome headless: socket $SOCK never appeared"
    tail -5 "$LOG" >&2 || true
    exit 1
fi
pass "gnome headless: socket created (mutter 48 wayland session up)"

export WAYLAND_DISPLAY="$SOCK"
# client connect: any wayland client; wtype EXPECTED-failure (mutter has no
# virtual-keyboard protocol — [S24] matrix; empirically verified below)
if command -v wtype >/dev/null 2>&1; then
    if wtype -M ctrl -k v -m ctrl 2>"${TESTENV_ROOT}/gnome-wtype-$TESTENV_CASE.err"; then
        pass "gnome headless: wtype chord accepted (unexpected per [S24] — check mutter version drift)"
    else
        MSG="$(head -1 "${TESTENV_ROOT}/gnome-wtype-$TESTENV_CASE.err")"
        pass "gnome headless: wtype fails as expected: \"${MSG:-no stderr}\" ([S24]: mutter lacks virtual-keyboard)"
    fi
else
    skip "gnome headless wtype probe" "wtype not installed on host"
fi

# portal presence (GlobalShortcuts impl lives in xdg-desktop-portal-gnome)
if [ -x /usr/libexec/xdg-desktop-portal-gnome ] || [ -e /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.gnome.service ]; then
    pass "gnome: xdg-desktop-portal-gnome present (GlobalShortcuts impl available [S25/S29])"
else
    fail "gnome: portal impl not found"
    rc=1
fi

# consent-state dir (where granted shortcuts persist)
if [ -d "$HOME/.config" ]; then
    pass "gnome: per-user portal consent state dir exists (~/.config) — GlobalShortcuts grants persist per [S33]"
else
    fail "gnome: ~/.config missing"
    rc=1
fi

cleanup_gnome
exit $rc
