#!/usr/bin/env bash
# Assemble docs/assets/intro.mp4 + intro.gif from the PNG frames rendered
# by generate_intro.py. Same frame sequence, two encodes:
#   mp4: H.264 yuv420p +faststart (GitHub/web embedding)
#   gif: ffmpeg two-pass palette (palettegen/paletteuse, bayer dither)
# Usage: ./assemble_intro.sh [frames_dir] [width] [fps]
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
FRAMES="${1:-$HERE/out/frames}"
WIDTH="${2:-880}"
FPS="${3:-30}"

PAL="$HERE/out/palette.png"
MP4="$HERE/out/intro.mp4"
GIF="$HERE/out/intro.gif"

FILTER="scale=${WIDTH}:-2:flags=lanczos"

rm -f "$PAL" "$MP4" "$GIF"

# mp4: H.264, yuv420p (universal compat), faststart for streaming
ffmpeg -y -loglevel error -framerate "$FPS" -i "$FRAMES/f%04d.png" \
  -vf "$FILTER" -c:v libx264 -preset slow -crf 20 -pix_fmt yuv420p \
  -movflags +faststart "$MP4"

# gif pass 1: palette from all frames (diff-weighted: motion is where the
# palette matters)
ffmpeg -y -loglevel error -framerate "$FPS" -i "$FRAMES/f%04d.png" \
  -vf "$FILTER,palettegen=max_colors=128:stats_mode=diff" "$PAL"

# gif pass 2: apply palette (bayer dither keeps flat fills clean)
ffmpeg -y -loglevel error -framerate "$FPS" -i "$FRAMES/f%04d.png" -i "$PAL" \
  -filter_complex "[0:v]${FILTER}[v0];[v0][1:v]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle" \
  -loop 0 "$GIF"

echo "--- outputs ---"
ls -la "$MP4" "$GIF"
ffprobe -v error -select_streams v:0 -show_entries stream=width,height,avg_frame_rate,nb_frames,pix_fmt,codec_name -of default=noprint_wrappers=1 "$MP4"
