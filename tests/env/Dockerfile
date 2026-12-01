# tests/env/Dockerfile — substrate image for voxix simulated-environment tests.
#
# The host machine does NOT have sway/swaymsg/kwin_wayland/Xvfb installed and
# the HARD RULES forbid apt-installing anything on the host. This image installs
# those compositors INSIDE a disposable container instead. Nothing here touches
# the user's running Hyprland session.
#
# Built once by build_image.sh; reused by sway_headless.sh, kwin_nested.sh,
# xvfb_x11.sh. No /dev/uinput is ever passed into containers: uinput events are
# kernel-global and would leak into the user's real session.
FROM debian:trixie-slim

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
    # --- wlroots stack (sway substrate) ---
    sway \
    xwayland \
    # --- kwin stack (KWin substrate) ---
    kwin-wayland \
    kwin-x11 \
    kglobalacceld \
    dbus dbus-x11 \
    # --- X11 stack (Xvfb substrate) ---
    xvfb \
    x11-utils \
    xdotool \
    xterm \
    i3-wm \
    libxrandr2 \
    # --- clients & probes (shared) ---
    foot \
    wev \
    wtype \
    fonts-dejavu-core \
    # --- software rendering (KWin --virtual needs EGL; llvmpipe suffices) ---
    libegl-mesa0 \
    libgl1-mesa-dri \
    mesa-utils \
    # --- plumbing ---
    bash procps curl ca-certificates jq \
    && rm -rf /var/lib/apt/lists/*

# kwin_wayland ships with filecap cap_sys_nice; docker (no CAP_SETFCAP at
# exec time) makes any exec of such a file fail with EPERM ("Operation not
# permitted"). Stripping the cap inside the image is required to run it in a
# container. KWin uses the cap for real-time scheduling only; the harness
# does not need it.
RUN setcap -r /usr/bin/kwin_wayland 2>/dev/null || true; \
    setpriv --reuid=0 --regid=0 --clear-groups true 2>/dev/null || true

# Versions for the constraints table (printed by build_image.sh):
#   sway --version, kwin_wayland --version, Xvfb -version, foot, wtype, wev
