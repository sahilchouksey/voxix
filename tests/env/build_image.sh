#!/usr/bin/env bash
# tests/env/build_image.sh — build the docker substrate image for the
# simulated-environment harness. Safe to re-run (docker caches layers).
#
# Compositors (sway, kwin_wayland, Xvfb) are missing on the host and HARD RULES
# forbid apt-installing there, so they are installed INSIDE this disposable
# image. Nothing on the host system changes.
set -euo pipefail

cd "$(dirname "$0")"
IMAGE="${TESTENV_DOCKER_IMAGE:-voxix-testenv:latest}"

echo "[build_image] building $IMAGE (first build downloads ~200MB of debs)"
docker build -t "$IMAGE" . >&2

echo "[build_image] substrate versions pinned inside image:"
docker run --rm --entrypoint /bin/bash "$IMAGE" -c '
  sway --version | sed "s/^/  sway: /"
  kwin_wayland --version | sed "s/^/  kwin_wayland: /"
  Xvfb -version 2>&1 | head -2 | sed "s/^/  /"
  foot --version | head -1 | sed "s/^/  foot: /"
  wtype 2>&1 | head -1 | sed "s/^/  wtype: /"
  echo "  wev: $(which wev)"
' 2>/dev/null || true
