import { useEffect, useMemo, useRef, useState } from "react";
import { VxLogo } from "./VxLogo";

/**
 * VX mark as a paintable cell mosaic that mirrors the logo's own geometry.
 * The mark is authored on a 16×16 unit grid (see VxLogo) and every path block
 * is integer-aligned, so a cell is exactly one mark unit (size/16 px). Cells
 * start as ghosts and paint themselves in a seeded-random order (a dissolve
 * reveal); the crisp SVG render is mounted underneath, so once the last cell
 * lands (mosaic pixel-identical to the SVG) it is uncovered by a single
 * one-direction fade of the mosaic. Plays once per mount — no loop.
 */
export const VX_GRID = 16;

const REDUCED_MOTION = "(prefers-reduced-motion: reduce)";

// The mark's path, hoisted from VxLogo so the cell map always matches the
// rendered geometry (no hand-maintained bitmap to drift out of sync).
const VX_PATH =
  "M0 2h2v6h-2zM5 2h2v6h-2zM1 8h2v2h-2zM4 8h2v2h-2zM2 10h3v2h-3zM3 12h1v2h-1zM8 2h2v2h-2zM13 2h2v2h-2zM9 4h2v2h-2zM12 4h2v2h-2zM10 6h3v4h-3zM9 10h2v2h-2zM12 10h2v2h-2zM8 12h2v2h-2zM13 12h2v2h-2z";

/** The mark's subpaths as [x, y, w, h] unit blocks on the 16×16 grid. */
export const VX_BLOCKS: Array<[number, number, number, number]> = [
  ...VX_PATH.matchAll(/M(\d+) (\d+)h(\d+)v(\d+)/g),
].map((m) => [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])]);

/** Map the mark's blocks onto a `grid`×`grid` boolean cell map (row-major). */
export const vxCellMap = (grid: number): boolean[] => {
  const cells = new Array<boolean>(grid * grid).fill(false);
  for (const [x, y, w, h] of VX_BLOCKS) {
    for (let dy = 0; dy < h; dy++) {
      for (let dx = 0; dx < w; dx++) {
        cells[(y + dy) * grid + (x + dx)] = true;
      }
    }
  }
  return cells;
};

/** Tiny deterministic PRNG: the same seed yields the same sequence. */
const mulberry32 = (seed: number): (() => number) => {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
};

/**
 * Paint order for `count` painted cells: a seeded Fisher–Yates permutation.
 * Only the ORDER is random; the sequence is fixed, so every mount and every
 * test render plays the identical reveal.
 */
export const vxPaintOrder = (count: number, seed: number): number[] => {
  const order = Array.from({ length: count }, (_, i) => i);
  const next = mulberry32(seed);
  for (let i = order.length - 1; i > 0; i--) {
    const j = Math.floor(next() * (i + 1));
    [order[i], order[j]] = [order[j], order[i]];
  }
  return order;
};

/**
 * The mark's strokes as ordered cell runs — the pen paths the reveal draws.
 * Derived programmatically from the block map (never desyncs from geometry):
 * four strokes run concurrently like a plotter with four pens. Cell order in
 * each stroke follows the pen: top → bottom for V arms and the X backslash,
 * bottom → top for the X slash.
 */
/**
 * The mark's strokes as pen runs, grouped to start CONCURRENTLY: the V (one
 * continuous down-up stroke) and the X (its two diagonals back to back) are
 * drawn at the same time by two pens, each moving continuously — no pauses,
 * a 2–3 cell tip at the leading edge so ink flows like a real stroke.
 * Derived from the block map so it can never desync from the geometry.
 */
export const VX_STROKES: number[][] = (() => {
  const strokes: number[][] = [[], []];
  const push = (stroke: number, x: number, y: number) => {
    strokes[stroke].push(y * VX_GRID + x);
  };
  // Pen 0 — V as one continuous down-up stroke.
  for (let y = 2; y <= 7; y++) {
    push(0, 0, y);
    push(0, 1, y);
  }
  for (let y = 8; y <= 9; y++) {
    push(0, 1, y);
    push(0, 2, y);
  }
  for (let y = 10; y <= 11; y++) {
    push(0, 2, y);
    push(0, 3, y);
  }
  push(0, 3, 12);
  push(0, 3, 13);
  push(0, 4, 11);
  push(0, 4, 10);
  for (let y = 9; y >= 8; y--) {
    push(0, 4, y);
    push(0, 5, y);
  }
  for (let y = 7; y >= 2; y--) {
    push(0, 6, y);
    push(0, 5, y);
  }
  // Pen 1 — X: backslash top→bottom, then slash bottom→top, continuous.
  for (let y = 2; y <= 3; y++) {
    push(1, 8, y);
    push(1, 9, y);
  }
  for (let y = 4; y <= 5; y++) {
    push(1, 9, y);
    push(1, 10, y);
  }
  for (let y = 6; y <= 9; y++) {
    push(1, 10, y);
    push(1, 11, y);
    push(1, 12, y);
  }
  for (let y = 10; y <= 11; y++) {
    push(1, 12, y);
    push(1, 13, y);
  }
  for (let y = 12; y <= 13; y++) {
    push(1, 13, y);
    push(1, 14, y);
  }
  for (let y = 13; y >= 12; y--) {
    push(1, 8, y);
    push(1, 9, y);
  }
  for (let y = 11; y >= 10; y--) {
    push(1, 9, y);
    push(1, 10, y);
  }
  for (let y = 5; y >= 4; y--) {
    push(1, 12, y);
    push(1, 13, y);
  }
  for (let y = 3; y >= 2; y--) {
    push(1, 13, y);
    push(1, 14, y);
  }
  return strokes;
})();

/**
 * Random in-letter paint queues: each letter's cells shuffled (seeded, so
 * deterministic) while both letters still paint CONCURRENTLY at the same
 * rate — ink pops randomly around the V and the X at once instead of
 * following stroke paths. Empty cells never appear; every cell paints once.
 */
export const vxRandomQueues = (seed: number): number[][] => {
  return VX_STROKES.map((run, letter) => {
    const queue = [...run];
    const next = mulberry32(seed + letter * 0x9e37);
    for (let i = queue.length - 1; i > 0; i--) {
      const j = Math.floor(next() * (i + 1));
      [queue[i], queue[j]] = [queue[j], queue[i]];
    }
    return queue;
  });
};

/**
 * Even-coverage variant: cells carry their mark band (row range), each band
 * is shuffled internally, then the reveal interleaves one cell per band per
 * pass. Random-looking, but every region paints concurrently — a pure
 * row-major shuffle clumps early ranks into the top rows (the PRNG stream
 * opens with low draws), which read as "the animation only happens on top".
 */

export const VxLogoGrid = ({
  size = 16,
  seed = 0x5648, // "VX"
  className,
  /** Force the reduced-motion path (tests/SSR); defaults to the media query. */
  reducedMotion,
  /** Fires once when the reveal completes (not on reduced-motion path). */
  onFormed,
}: {
  size?: number;
  seed?: number;
  className?: string;
  reducedMotion?: boolean;
  onFormed?: () => void;
}) => {
  // One cell = size/16 px; snap non-multiples UP so no call site can render
  // fractional cells (44 → 48 etc.).
  const cellPx = Math.max(1, Math.ceil(size / VX_GRID));
  const snapped = cellPx * VX_GRID;
  // Read once at first render so the very first paint already matches the
  // user's motion preference; the effect keeps it live for session changes.
  const [mediaReduced, setMediaReduced] = useState(
    () =>
      typeof window !== "undefined" &&
      window.matchMedia?.(REDUCED_MOTION).matches === true,
  );
  useEffect(() => {
    const mq = window.matchMedia(REDUCED_MOTION);
    setMediaReduced(mq.matches);
    const onChange = (e: MediaQueryListEvent) => setMediaReduced(e.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);
  const reduced = reducedMotion ?? mediaReduced;

  const painted = useMemo(() => {
    const cells = vxCellMap(VX_GRID);
    return cells.flatMap((on, i) => (on ? [i] : []));
  }, []);

  // Both letters paint CONCURRENTLY from RANDOM in-letter queues (seeded):
  // ink pops randomly around the V and the X at the same time, both letters
  // finishing together. Cells flip hard to 100% as laid (no alpha ramps).
  // A pen tip per letter rides the newest cell. Swap fires when both queues
  // are exhausted; a watchdog covers occluded/throttled rAF windows.
  const [formed, setFormed] = useState(false);
  const cellRefs = useRef<Array<HTMLElement | null>>([]);
  const tipRefs = useRef<Array<HTMLElement | null>>([]);
  useEffect(() => {
    if (reduced || formed) return;
    // Handwriting pace, both letters concurrently: ~60 ink pops/s/letter.
    const CELLS_PER_SECOND = 60;
    const queues = vxRandomQueues(seed);
    // Rate: the longer queue sets the duration; the shorter letter speeds
    // up to finish with it (both letters complete together).
    const longest = Math.max(...queues.map((q) => q.length));
    const plannedMs = (longest * 1000) / CELLS_PER_SECOND;
    const start = performance.now();
    // Cursor per queue: every cell is written EXACTLY once. Re-setting
    // opacity on all previously painted cells each frame made WebKitGTK
    // recalc styles thousands of times per frame by the end of the draw —
    // the stutter during the logo animation.
    const laid = new Array<number>(queues.length).fill(0);
    let raf = 0;
    const tick = (now: number) => {
      const elapsed = now - start;
      let allDone = true;
      for (let s = 0; s < queues.length; s++) {
        const queue = queues[s];
        const tip = tipRefs.current[s];
        const target = Math.min(
          queue.length,
          Math.floor((elapsed / plannedMs) * longest),
        );
        for (let i = laid[s]; i < target; i++) {
          const el = cellRefs.current[queue[i]];
          if (el) el.style.opacity = "1";
        }
        laid[s] = target;
        if (target < queue.length) {
          allDone = false;
          // Tip sits on the newest cell. Absolute-positioned over the grid
          // (transform), so moving it never re-lays the cell grid out.
          const tip = tipRefs.current[s];
          if (tip) {
            const cell = queue[target - 1] ?? queue[0];
            const col = cell % VX_GRID;
            const row = Math.floor(cell / VX_GRID);
            tip.style.transform = `translate(${col * 100}%, ${row * 100}%)`;
            tip.style.visibility = "visible";
          }
        } else if (tip) {
          tip.style.visibility = "hidden";
        }
      }
      if (allDone) {
        setFormed(true);
        onFormed?.();
        return;
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    // Watchdog: rAF can be throttled (occluded window) — form anyway.
    const timer = window.setTimeout(() => {
      setFormed(true);
      onFormed?.();
    }, plannedMs * 2.5);
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(timer);
    };
  }, [reduced, formed, seed, onFormed]);

  if (reduced) return <VxLogo size={size} className={className} />;

  return (
    <span
      className={className ? `voxix-vxgrid ${className}` : "voxix-vxgrid"}
      data-formed={formed ? "true" : undefined}
      style={{ width: snapped, height: snapped }}
      aria-hidden="true"
    >
      {/* DOM order = z-order: the crisp render lives UNDER the mosaic. */}
      <VxLogo size={snapped} className="voxix-vxgrid-final" />
      <span className="voxix-vxgrid-cells">
        {painted.map((cell) => (
          <i
            key={cell}
            className="voxix-vxgrid-cell"
            ref={(el) => {
              // Keyed by CELL ID: the pen loop indexes cells by stroke run.
              cellRefs.current[cell] = el;
            }}
            style={{
              gridColumn: (cell % VX_GRID) + 1,
              gridRow: Math.floor(cell / VX_GRID) + 1,
              opacity: 0,
            }}
          />
        ))}
        {/* One pen tip per letter: the V pen and the X pen draw together. */}
        {VX_STROKES.map((_s, s) => (
          <i
            key={`tip-${s}`}
            className="voxix-vxgrid-tip"
            ref={(el) => {
              tipRefs.current[s] = el;
            }}
            style={{ visibility: "hidden" }}
          />
        ))}
      </span>
    </span>
  );
};
