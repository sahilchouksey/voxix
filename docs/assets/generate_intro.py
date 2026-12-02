#!/usr/bin/env python3
"""
VoxiX intro card generator — renders the REAL app design system.

Tokens/geometry are consumed from the codebase, not approximated:
  - Palette + type scale: parsed from ui/voxix/theme.css (:root block,
    lines 2-47: --bg #0a0a0a, --bg-elev #171717, --surface #1f1f1f,
    --text #ededed, --text-dim #a1a1a1, --text-muted #6b6b6b; mono stack
    line 33 "JetBrains Mono"; --text-* scale lines 37-44; --space-* scale).
    A repo-relative path is resolved automatically; override with --theme.
  - VX logo reveal: the same VX_STROKES pen runs as ui/voxix/VxLogoGrid.tsx
    (lines 80-149): two pens, V down-up continuous, X backslash then slash;
    cells flip hard 0->1 (theme.css .voxix-vxgrid-cell: "flip hard 0->1, no
    alpha ramp"), one pen tip per letter (brighter, rides the newest cell).
    Stroke tables are transcribed 1:1 with a source citation below.
  - Recording overlay pill: mirrored from ui/overlay/RecordingOverlay.css
    (.voxix-pill: 24px height, radius 12px, bg var(--bg), 1px border
    rgba(255,255,255,0.08); 5 white bars width 2 rx 1 at x = i*5, bases
    [4,6,8,6,4], fill #fff @ 0.8 — RecordingOverlay.tsx lines 163, 186-198;
    recording tick = level-scaled bars, min height 2, centered vertically).

Fonts: Inter (variable, instanced at wght 400/500/600 — the --font-sans
stack's first family) + JetBrains Mono (--font-mono). The Inter woff2 comes
from the app's own vite bundle (dist/assets/inter-latin-wght-normal-*.woff2);
pass --inter to point at one, or it falls back to system fonts.

Outputs (into --out, default ./out next to this script):
  frames/f%04d.png  the rendered animation frames (posters/inputs)
  intro-card.png    static poster (final composition)
  intro.mp4         assembled by assemble_intro.sh (H.264 yuv420p faststart)
  intro.gif         assembled by assemble_intro.sh (palette two-pass)

Facts live in voxix_intro_facts.json (real log figures, citable).

Usage:
  python3 generate_intro.py [--scale 2] [--fps 30] [--seconds 4.5]
      [--variant number|statement] [--out DIR] [--theme PATH] [--inter PATH]
      [--seed 22092]

Reproducibility: deterministic — same flags in, same frames out (the logo
reveal uses the app's seeded PRNG family, mulberry32, seed 0x5648 "VX").
"""

import argparse
import json
import math
import os
import re
import shutil
import subprocess
import sys

from PIL import Image, ImageDraw, ImageFont

def _guess_repo():
    here = os.path.dirname(os.path.abspath(__file__))
    for cand in (here, os.path.join(here, "..", ".."), os.getcwd()):
        if os.path.exists(os.path.join(cand, "ui", "voxix", "theme.css")):
            return os.path.abspath(cand)
    return here


REPO = os.environ.get("VOXIX_REPO") or _guess_repo()

# ---------------------------------------------------------------- tokens
# Parsed from ui/voxix/theme.css so the card can never drift from the app.
# Fallbacks below are the same values as theme.css lines 3-44 (verified).
TOKEN_FALLBACK = {
    "--bg": "#0a0a0a",
    "--bg-elev": "#171717",
    "--surface": "#1f1f1f",
    "--border": "rgba(255,255,255,0.08)",
    "--border-soft": "rgba(255,255,255,0.04)",
    "--text": "#ededed",
    "--text-dim": "#a1a1a1",
    "--text-muted": "#6b6b6b",
    "--text-2xs": "9px",
    "--text-xs": "11px",
    "--text-sm": "12px",
    "--text-base": "13px",
    "--text-md": "14px",
    "--text-lg": "15px",
    "--text-xl": "16px",
    "--text-2xl": "17px",
    "--space-2": "8px",
    "--space-3": "12px",
    "--space-4": "16px",
    "--space-5": "20px",
    "--space-6": "24px",
    "--space-8": "32px",
    "--weight-regular": "400",
    "--weight-medium": "500",
    "--weight-semibold": "600",
}

THEME_SOURCE = None  # set by load_tokens() — cited in generate --verbose


def load_tokens(theme_path=None):
    """Read :root custom properties from ui/voxix/theme.css."""
    global THEME_SOURCE
    candidates = ([theme_path] if theme_path else
                  [os.path.join(REPO, "ui", "voxix", "theme.css")])
    for c in candidates:
        if os.path.exists(c):
            break
    else:
        THEME_SOURCE = "(theme.css not found — using fallback values from theme.css:3-44)"
        return dict(TOKEN_FALLBACK)
    with open(c) as f:
        css = f.read()
    m = re.search(r":root\s*\{([^}]+)\}", css)
    tokens = dict(TOKEN_FALLBACK)
    if m:
        for k, v in re.findall(r"(--[\w-]+)\s*:\s*([^;]+);", m.group(1)):
            tokens[k] = v.strip()
    THEME_SOURCE = os.path.relpath(c, REPO) + " (:root)"
    return tokens


def px(tok):
    return float(str(tok).rstrip("px"))


def rgba(css):
    """'#rrggbb' or 'rgba(...)' -> (r,g,b)."""
    if css.startswith("#"):
        css = css.lstrip("#")
        return tuple(int(css[i:i + 2], 16) for i in (0, 2, 4))
    m = re.match(r"rgba?\(([^)]+)\)", css)
    if m:
        parts = [float(p) for p in m.group(1).split(",")]
        r, g, b = (int(parts[0]), int(parts[1]), int(parts[2]))
        a = parts[3] if len(parts) > 3 else 1.0
        return (r, g, b, a)
    raise ValueError(css)


def blend(fg, bg, alpha):
    """Composite fg over bg with alpha (0..1)."""
    return tuple(int(f * alpha + b * (1 - alpha)) for f, b in zip(fg[:3], bg[:3]))


# ------------------------------------------------------- VX stroke tables
# Transcribed 1:1 from ui/voxix/VxLogoGrid.tsx lines 80-149 (VX_STROKES).
# Two pens: pen 0 draws the V as one continuous down-up stroke, pen 1 draws
# the X (backslash top->bottom, then slash bottom->top). Cell ids are
# row-major on the 16x16 mark grid: id = y*16 + x.
VX_GRID = 16

def vx_strokes():
    strokes = [[], []]

    def push(s, x, y):
        strokes[s].append(y * VX_GRID + x)

    # Pen 0 — V as one continuous down-up stroke.
    for y in range(2, 8):          # y 2..7
        push(0, 0, y); push(0, 1, y)
    for y in range(8, 10):         # y 8..9
        push(0, 1, y); push(0, 2, y)
    for y in range(10, 12):        # y 10..11
        push(0, 2, y); push(0, 3, y)
    push(0, 3, 12); push(0, 3, 13)
    push(0, 4, 11); push(0, 4, 10)
    for y in range(9, 7, -1):      # y 9..8
        push(0, 4, y); push(0, 5, y)
    for y in range(7, 1, -1):      # y 7..2
        push(0, 6, y); push(0, 5, y)
    # Pen 1 — X: backslash top->bottom, then slash bottom->top, continuous.
    for y in range(2, 4):          # y 2..3
        push(1, 8, y); push(1, 9, y)
    for y in range(4, 6):          # y 4..5
        push(1, 9, y); push(1, 10, y)
    for y in range(6, 10):         # y 6..9
        push(1, 10, y); push(1, 11, y); push(1, 12, y)
    for y in range(10, 12):        # y 10..11
        push(1, 12, y); push(1, 13, y)
    for y in range(12, 14):        # y 12..13
        push(1, 13, y); push(1, 14, y)
    for y in range(13, 11, -1):    # y 13..12
        push(1, 8, y); push(1, 9, y)
    for y in range(11, 9, -1):     # y 11..10
        push(1, 9, y); push(1, 10, y)
    for y in range(5, 3, -1):      # y 5..4
        push(1, 12, y); push(1, 13, y)
    for y in range(3, 1, -1):      # y 3..2
        push(1, 13, y); push(1, 14, y)
    return strokes


# The mark's blocks — VxLogo.tsx path split into [x, y, w, h] unit blocks
# (VxLogoGrid.tsx VX_BLOCKS, parsed from the same path).
VX_BLOCKS = [
    (0, 2, 2, 6), (5, 2, 2, 6), (1, 8, 2, 2), (4, 8, 2, 2),
    (2, 10, 3, 2), (3, 12, 1, 2),
    (8, 2, 2, 2), (13, 2, 2, 2), (9, 4, 2, 2), (12, 4, 2, 2),
    (10, 6, 3, 4), (9, 10, 2, 2), (12, 10, 2, 2), (8, 12, 2, 2),
    (13, 12, 2, 2),
]

# mulberry32 — the app's seeded PRNG (VxLogoGrid.tsx lines 41-49).
def mulberry32(seed):
    state = seed & 0xFFFFFFFF

    def next():
        nonlocal state
        state = (state + 0x6D2B79F5) & 0xFFFFFFFF
        t = state
        t = ((t ^ (t >> 15)) * (t | 1)) & 0xFFFFFFFF
        t ^= (t + ((t ^ (t >> 7)) * (t | 61))) & 0xFFFFFFFF
        return ((t ^ (t >> 14)) & 0xFFFFFFFF) / 4294967296.0

    return next


def vx_random_queues(seed):
    """vxRandomQueues (VxLogoGrid.tsx lines 157-167): each pen's run shuffled
    with seed + letter*0x9e37; both letters paint concurrently."""
    queues = []
    for letter, run in enumerate(vx_strokes()):
        q = list(run)
        nxt = mulberry32(seed + letter * 0x9E37)
        for i in range(len(q) - 1, 0, -1):
            j = math.floor(nxt() * (i + 1))
            q[i], q[j] = q[j], q[i]
        queues.append(q)
    return queues


def vx_laid_cells(queues, progress):
    """Which cells each pen has laid at 0..1 progress (both letters
    concurrently, rate-scaled so both finish together, per the component's
    rAF loop). Returns (set_of_laid, tip_cells)."""
    longest = max(len(q) for q in queues)
    laid, tips = set(), []
    for q in queues:
        target = min(len(q), math.floor(progress * longest))
        laid.update(q[:target])
        tips.append(q[target - 1] if target > 0 else None)
    return laid, tips


# ---------------------------------------------------------------- fonts
def find_fonts(args):
    fonts = {}
    # JetBrains Mono from the system (theme.css --font-mono stack names it).
    jbm = "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf"
    jbm_md = "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Medium.ttf"
    fonts["mono"] = jbm if os.path.exists(jbm) else "JetBrains Mono"
    fonts["mono_md"] = jbm_md if os.path.exists(jbm_md) else fonts["mono"]
    # Inter instanced from the app's own bundle woff2 when available.
    inter_reg = os.path.expanduser(args.inter) if args.inter else None
    if not inter_reg:
        import glob
        cands = glob.glob(os.path.join(
            REPO, "dist", "assets", "inter-latin-wght-normal-*.woff2"))
        if cands:
            inter_reg = cands[0]
    if inter_reg and os.path.exists(inter_reg):
        from fontTools.ttLib import TTFont
        from fontTools.varLib.instancer import instantiateVariableFont
        os.makedirs("/tmp/voxix-intro-fonts", exist_ok=True)
        for wght, name in ((400, "reg"), (500, "med"), (600, "semi")):
            out = f"/tmp/voxix-intro-fonts/Inter-{name}.ttf"
            if not os.path.exists(out):
                f = TTFont(inter_reg)
                instantiateVariableFont(f, {"wght": wght}, inplace=True)
                f.save(out)
            fonts[f"inter_{name}"] = out
    else:
        fonts["inter_reg"] = "Inter"
        fonts["inter_med"] = "Inter"
        fonts["inter_semi"] = "Inter"
    return fonts


def font_loader(fonts):
    cache = {}

    def get(kind, size):
        key = (kind, size)
        if key not in cache:
            path = fonts[kind if kind in fonts else "mono"]
            cache[key] = ImageFont.truetype(path, size)
        return cache[key]

    return get


# ---------------------------------------------------------------- facts
def load_facts(path):
    with open(path) as f:
        return json.load(f)


# ---------------------------------------------------------------- render
# Card design space (logical px; rendered at --scale).
W, H = 880, 560
MARGIN = 48  # --space-12


def render(facts, T, fonts, *, logo_progress=1.0, bars_progress=1.0,
           number_progress=1.0, type_progress=1.0, pill_progress=1.0,
           pill_t=0.0, scale=2):
    """
    logo_progress: 0..1 VX mosaic pen reveal (VxLogoGrid.vxRandomQueues)
    bars_progress: 0..1 waveform sweep across the chart
    number_progress: 0..1 big-number count-up (number variant)
    type_progress: 0..1 statement typing (statement variant)
    pill_progress: 0..1 overlay pill entrance (rise + settle)
    pill_t: 0..1 phase for the pill's live waveform (busy-style sine,
      RecordingOverlay.tsx busy tick: bases [4,8,12,8,4] — the transcribing
      state — which is the "model producing text" moment)
    """
    t = load_tokens()  # cheap (re-reads css; deterministic)

    bg = rgba(t["--bg"])
    elev = rgba(t["--bg-elev"])
    surface = rgba(t["--surface"])
    border = rgba(t["--border"])
    text = rgba(t["--text"])
    text_dim = rgba(t["--text-dim"])
    text_muted = rgba(t["--text-muted"])
    red = (255, 69, 58)  # --danger / overlay --red #ff453a

    get = font_loader(fonts)
    s = scale
    w, h = W * s, H * s
    img = Image.new("RGB", (w, h), bg[:3])
    d = ImageDraw.Draw(img)

    m = int(MARGIN * s)

    def txt(x, y, string, kind, size, color):
        d.text((x, y), string, font=get(kind, int(size * s)), fill=color[:3])

    def tracked(x, y, string, kind, size, color, tracking):
        for ch in string:
            d.text((x, y), ch, font=get(kind, int(size * s)), fill=color[:3])
            x += d.textlength(ch, font=get(kind, int(size * s))) + tracking * s
        return x

    # ---- window chrome: an "app window" is implied by the elevated sidebar
    # strip (bg-elev, the app's left rail) behind the card content.
    sidebar_w = int(56 * s)  # collapsed sidebar width, theme.css :536
    d.rectangle((0, 0, sidebar_w, h), fill=elev[:3])
    d.line((sidebar_w, 0, sidebar_w, h), fill=blend(border[:3], bg[:3], 1.0)[:3])

    # sidebar: the VX mark centered, top — mirrors the app's collapsed rail
    cell = int(2.2 * s)
    vx_w = VX_GRID * cell
    vx_x = (sidebar_w - vx_w) // 2
    vx_y = int(14 * s)
    if logo_progress < 1.0:
        queues = vx_random_queues(0x5648)  # seed 0x5648 "VX", VxLogoGrid.tsx:179
        laid, tips = vx_laid_cells(queues, logo_progress)
        # pen tips: brighter white squares riding the newest cell (the
        # .voxix-vxgrid-tip element, theme.css:2054)
        for snum, tip in enumerate(tips):
            if tip is not None:
                cx, cy = tip % VX_GRID, tip // VX_GRID
                x0 = vx_x + cx * cell
                y0 = vx_y + cy * cell
                d.rectangle((x0, y0, x0 + cell, y0 + cell), fill=(255, 255, 255))
        # laid ink — text color, hard flip (no alpha ramp per theme.css:2044)
        for c in laid:
            cx, cy = c % VX_GRID, c // VX_GRID
            x0 = vx_x + cx * cell
            y0 = vx_y + cy * cell
            d.rectangle((x0, y0, x0 + cell, y0 + cell), fill=text[:3])
    else:
        for (gx, gy, gw, gh) in VX_BLOCKS:
            x0 = vx_x + gx * cell
            y0 = vx_y + gy * cell
            d.rectangle((x0, y0, x0 + gw * cell, y0 + gh * cell), fill=text[:3])

    # ---- content column
    cx0 = sidebar_w + int(40 * s)

    # microlabel (mono, --text-muted, wide tracking — the app's .voxix-cap
    # voice at --text-lg, echoing the reference's micro-label scale)
    tracked(cx0, int(54 * s), facts["micro_label"], "mono", px(t["--text-lg"]),
            text_muted, 2.5)

    # headline block
    if facts["variant"] == "number":
        big_size = 76
        n_final = float(facts["big_number"].rstrip("×"))
        shown = n_final * number_progress
        if number_progress >= 1.0:
            big_txt = facts["big_number"]
        elif shown >= 10:
            big_txt = f"{shown:.0f}×"
        elif shown >= 1:
            big_txt = f"{shown:.1f}×"
        else:
            big_txt = f"{shown:.2f}×"
        # The number itself is white (--text, the app's --accent) — the ONE
        # accent moment is the magenta "×" glyph, tying the stat card to the
        # chart's single-accent rule.
        ty = int(88 * s)
        # measure the numeric part so the × lands right after it
        f_big = get("inter_semi", int(big_size * s))
        num_part = big_txt[:-1]
        num_w = d.textlength(num_part, font=f_big)
        d.text((cx0, ty * s if False else ty), big_txt[:-1], font=f_big, fill=text[:3])
        # × in accent
        xglyph_x = cx0 + num_w + int(4 * s)
        f_x = get("inter_semi", int(big_size * 0.8 * s))
        xw = d.textlength("×", font=f_x)
        d.text((xglyph_x, ty + int(big_size * 0.12) * s), "×", font=f_x,
               fill=ACCENT)
        ty += int(80 * s)
        for line in facts["explainer_lines"]:
            txt(cx0, ty, line, "inter_reg", px(t["--text-xl"]), text_dim)
            ty += int(26 * s)
    else:
        ty = int(88 * s)
        for i, line in enumerate(facts["statement_lines"]):
            frac = min(1.0, max(0.0, type_progress * len(facts["statement_lines"]) - i))
            if frac > 0:
                txt(cx0, ty, line[: int(len(line) * frac)], "inter_semi",
                    32, text)
            ty += int(42 * s)

    # ---- chart: waveform of REAL per-utterance real-time factors
    chart_base = int(452 * s)
    chart_top = int(330 * s)
    series = facts["rtf_series"]
    n = len(series)
    x0, x1 = cx0, (W - MARGIN) * s
    step = (x1 - x0) / n
    bar_w = max(2, int(step * 0.55))
    vmax = max(series)
    span = chart_base - chart_top
    nbars_vis = max(1, int(round(n * bars_progress)))
    for i, v in enumerate(series):
        bx = int(x0 + i * step + (step - bar_w) / 2)
        if i >= nbars_vis:
            # ghost baseline dot for not-yet-revealed bars
            d.rectangle((bx, chart_base - s, bx + bar_w, chart_base),
                        fill=blend(text_muted[:3], bg[:3], 0.25))
            continue
        bh = max(int(3 * s), int(span * (v / vmax) ** 0.72))
        color = ACCENT
        d.rectangle((bx, chart_base - bh, bx + bar_w, chart_base), fill=color)

    # axis labels (log dates)
    txt(cx0, chart_base + int(10 * s), "Dec 1", "mono", px(t["--text-sm"]),
        text_muted)
    lbl = "Dec 2"
    lw = d.textlength(lbl, font=get("mono", int(px(t["--text-sm"]) * s)))
    d.text((x1 - lw, chart_base + int(10 * s)), lbl,
           font=get("mono", int(px(t["--text-sm"]) * s)),
           fill=text_muted[:3])

    # ---- legend row (mono, --text-sm weight-semibold voice)
    ly = chart_base + int(36 * s)
    sw = int(10 * s)
    d.rectangle((cx0, ly + int(3 * s), cx0 + sw, ly + int(3 * s) + sw),
                fill=ACCENT)
    txt(cx0 + sw + int(9 * s), ly, facts["legend_left"], "mono_md",
        px(t["--text-sm"]), text)
    rt = facts["legend_right"]
    rw = d.textlength(rt, font=get("mono_md", int(px(t["--text-sm"]) * s)))
    d.text((x1 - rw, ly), rt, font=get("mono_md", int(px(t["--text-sm"]) * s)),
           fill=text[:3])

    # ---- overlay pill: the REAL recording overlay look (mirrored 1:1)
    # .voxix-pill: 24px tall, radius 12, bg --bg, border rgba(255,255,255,.08);
    # 5 bars w2 rx1 x=i*5, bases busy [4,8,12,8,4], fill #fff @0.8
    # Placed in the open right zone (right-aligned, above the chart's peak
    # area) so it never collides with the headline text.
    if pill_progress > 0:
        pill_w, pill_h = int(56 * s), int(24 * s)
        # entrance: rise 6px + fade over first 20% of pill_progress
        e = min(1.0, pill_progress / 0.2)
        py = int(96 * s + (1 - e) * 6 * s)
        px_ = int((W - MARGIN) * s) - pill_w - int(6 * s)
        d.rounded_rectangle((px_, py, px_ + pill_w, py + pill_h),
                            radius=int(12 * s), fill=bg[:3],
                            outline=blend(rgba(t["--border"])[:3], bg[:3],
                                          rgba(t["--border"])[3] if len(rgba(t["--border"])) > 3 else 1.0),
                            width=s)
        # subtle outer ring: 0 0 0 1px --line-soft (RecordingOverlay.css:69)
        d.rounded_rectangle((px_ - s, py - s, px_ + pill_w + s, py + pill_h + s),
                            radius=int(13 * s),
                            outline=blend(rgba(t["--border-soft"])[:3], bg[:3],
                                          rgba(t["--border-soft"])[3] if len(rgba(t["--border-soft"])) > 3 else 1.0),
                            width=s)
        # waveform bars (busy variant): bases [4,8,12,8,4], x=i*5, w=2, rx=1
        bases = [4, 8, 12, 8, 4]
        svg_w, svg_h = 22, 12
        # scale svg into pill: center it (inset 0 flex-center per css)
        ox = px_ + (pill_w - int(svg_w * s)) // 2
        oy = py + (pill_h - int(svg_h * s)) // 2
        for i in range(5):
            phase = (i * 0.12) / 0.8
            v = (math.sin((pill_t - phase) * math.pi * 2) + 1) / 2
            bh = bases[i] * (0.35 + v * 0.65)
            bh = max(2.0, bh) * s
            bx = ox + int(i * 5 * s)
            by_top = oy + (12 - bh / s) / 2 * s
            d.rounded_rectangle((bx, by_top, bx + 2 * s, by_top + bh),
                                radius=s, fill=blend((255, 255, 255), bg[:3], 0.8))
        # pill caption (under the pill, right-aligned to the pill block)
        if pill_progress > 0.4:
            cap = facts["pill_caption"]
            cfont = get("mono", int(px(t["--text-sm"]) * s))
            alpha = min(1.0, (pill_progress - 0.4) / 0.3)
            col = blend(text_dim[:3], bg[:3], alpha)
            cw = d.textlength(cap, font=cfont)
            d.text((px_ + pill_w - cw, py + pill_h + int(8 * s)),
                   cap, font=cfont, fill=col)

    # ---- footer: domain bold left, updated gray right (stat-card voice)
    fy = h - int(30 * s)
    txt(cx0, fy, facts["footer_left"], "inter_semi", px(t["--text-md"]), text)
    fr = facts["footer_right"]
    ffw = d.textlength(fr, font=get("inter_reg", int(px(t["--text-sm"]) * s)))
    d.text((x1 - ffw, fy + s), fr, font=get("inter_reg", int(px(t["--text-sm"]) * s)),
           fill=text_muted[:3])

    # ---- outer border (thin card edge)
    d.rectangle((0, 0, w - 1, h - 1), outline=blend(border[:3], bg[:3], 1.0))
    return img


ACCENT = (232, 121, 249)  # single accent, carried over from the reference
# card style; the app itself is white-accent (theme.css --accent: #ffffff),
# so the magenta stays OUT of any element that mirrors a real component —
# it only appears on the abstract chart + legend swatch.


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[1])
    ap.add_argument("--scale", type=int, default=2, help="render multiplier (2 = 1760x1120)")
    ap.add_argument("--fps", type=int, default=30, help="mp4 frame rate")
    ap.add_argument("--seconds", type=float, default=4.5, help="animation length")
    ap.add_argument("--variant", choices=["number", "statement"], default="number")
    ap.add_argument("--out", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "out"))
    ap.add_argument("--theme", default=None, help="path to theme.css override")
    ap.add_argument("--inter", default=None, help="path to Inter variable woff2 override")
    ap.add_argument("--seed", type=int, default=0x5648, help="VX mosaic seed")
    args = ap.parse_args()

    here = os.path.dirname(os.path.abspath(__file__))
    facts = load_facts(os.path.join(here, "voxix_intro_facts.json"))
    facts["variant"] = args.variant
    tokens = load_tokens(args.theme)
    print(f"tokens: {THEME_SOURCE}")

    fonts = find_fonts(args)
    print(f"fonts: mono={os.path.basename(fonts['mono'])}, "
          f"inter={'bundle' if fonts['inter_semi'].endswith('.ttf') else 'system'}")

    out = args.out
    frames_dir = os.path.join(out, "frames")
    if os.path.exists(frames_dir):
        shutil.rmtree(frames_dir)
    os.makedirs(frames_dir)

    fps = args.fps
    total = int(fps * args.seconds)
    hold = int(fps * 1.0)
    anim = total - hold

    # Phase plan (deterministic):
    #   0.00-0.42  VX mosaic pen reveal (both letters concurrently)
    #   0.10-0.62  waveform sweep + number count-up / typing
    #   0.30-0.70  overlay pill rises, waveform pulses through the rest
    #   0.62-1.00  final composition settles (labels/legend already in)
    def logo_p(t):
        return min(1.0, t / 0.42)

    def bars_p(t):
        return min(1.0, max(0.0, (t - 0.10) / 0.52))

    def num_p(t):
        return min(1.0, max(0.0, (t - 0.12) / 0.50))

    def typ_p(t):
        return min(1.0, max(0.0, (t - 0.12) / 0.55))

    def pill_p(t):
        return min(1.0, max(0.0, (t - 0.30) / 0.25))

    frames = []
    for i in range(anim):
        tnorm = i / max(1, anim - 1)
        pp = pill_p(tnorm)
        # pill waveform phase: busy tick period 0.8s (RecordingOverlay.tsx:75)
        pill_t = (i / fps) / 0.8
        img = render(facts, tokens, fonts,
                     logo_progress=1 - (1 - logo_p(tnorm)) ** 2.2,
                     bars_progress=1 - (1 - bars_p(tnorm)) ** 2.0,
                     number_progress=1 - (1 - num_p(tnorm)) ** 2.5,
                     type_progress=typ_p(tnorm),
                     pill_progress=pp,
                     pill_t=pill_t,
                     scale=args.scale)
        frames.append(img)
    for _ in range(hold):
        img = render(facts, tokens, fonts, logo_progress=1.0,
                     bars_progress=1.0, number_progress=1.0,
                     type_progress=1.0, pill_progress=1.0,
                     pill_t=(anim / fps) / 0.8, scale=args.scale)
        frames.append(img)

    for i, img in enumerate(frames):
        img.save(os.path.join(frames_dir, f"f{i:04d}.png"))

    # static poster = final composition at the same scale as the animation
    poster = render(facts, tokens, fonts, logo_progress=1.0, bars_progress=1.0,
                    number_progress=1.0, type_progress=1.0, pill_progress=1.0,
                    pill_t=0.0, scale=2)
    poster.save(os.path.join(out, "intro-card.png"))
    print(f"frames: {len(frames)} @ {fps}fps -> {frames_dir}")


if __name__ == "__main__":
    main()
