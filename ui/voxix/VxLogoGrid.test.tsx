import { test, expect } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { VxLogo } from "./VxLogo";
import {
  VX_BLOCKS,
  VX_GRID,
  VX_STROKES,
  VxLogoGrid,
  vxCellMap,
  vxPaintOrder,
} from "./VxLogoGrid";

// The blocks must stay in lockstep with VxLogo's path: the mosaic is derived
// from them, so a desync would paint a logo that no longer matches the SVG.
const pathFromMarkup = () =>
  renderToStaticMarkup(createElement(VxLogo, { size: 16 })).match(
    / d="([^"]+)"/,
  )?.[1];

test("VX_BLOCKS mirrors the VxLogo path geometry", () => {
  const parsed = [
    ...(pathFromMarkup() ?? "").matchAll(/M(\d+) (\d+)h(\d+)v(\d+)h/g),
  ].map(
    (m) =>
      [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])] as [
        number,
        number,
        number,
        number,
      ],
  );
  expect(parsed).toEqual(VX_BLOCKS);
  // Everything stays on the 16-unit mark grid the SVG viewBox is built on.
  const within = VX_BLOCKS.every(([x, y, w, h]) => x + w <= 16 && y + h <= 16);
  expect(within).toBe(true);
});

test("vxCellMap paints every block cell and nothing else", () => {
  const cells = vxCellMap(VX_GRID);
  expect(cells.length).toBe(VX_GRID * VX_GRID);
  const paintedCells = cells.filter(Boolean).length;
  const blockArea = VX_BLOCKS.reduce((sum, [, , w, h]) => sum + w * h, 0);
  expect(paintedCells).toBe(blockArea);
  // Mark starts at row 2 (y=2): the first two rows are never painted.
  expect(cells.slice(0, 2 * VX_GRID).some(Boolean)).toBe(false);
});

test("vxPaintOrder is a seeded permutation (deterministic, bijective)", () => {
  const all = Array.from({ length: 64 }, (_, i) => i);
  const a = vxPaintOrder(64, 0x5648);
  const b = vxPaintOrder(64, 0x5648);
  expect(a).toEqual(b);
  expect([...a].sort((x, y) => x - y)).toEqual(all);
  // A different seed yields a different (still complete) order.
  const c = vxPaintOrder(64, 0x1234);
  expect(JSON.stringify(c) === JSON.stringify(a)).toBe(false);
  expect([...c].sort((x, y) => x - y)).toEqual(all);
});

test("grid render: one cell per painted map cell, stroke pens, swap layer", () => {
  const markup = renderToStaticMarkup(createElement(VxLogoGrid, { size: 44 }));
  const painted = vxCellMap(VX_GRID).filter(Boolean).length;
  expect(markup.match(/voxix-vxgrid-cell\b/g)?.length ?? 0).toBe(painted);
  expect(markup).toContain("voxix-vxgrid-final");
  // The final SVG mounts UNDER the mosaic (DOM order = z-order): on formed
  // it is uncovered by fading the mosaic alone — never a two-way crossfade.
  expect(
    markup.indexOf("voxix-vxgrid-final") < markup.indexOf("voxix-vxgrid-cells"),
  ).toBe(true);
  // Two pen tips — one per letter, both drawing concurrently.
  expect(markup.match(/voxix-vxgrid-tip\b/g)?.length ?? 0).toBe(2);
  // The drawing is pure geometry (stroke order): seed does not change it.
  const again = renderToStaticMarkup(createElement(VxLogoGrid, { size: 44 }));
  expect(again).toBe(markup);
  const otherSeed = renderToStaticMarkup(
    createElement(VxLogoGrid, { size: 44, seed: 9999 }),
  );
  expect(otherSeed === markup).toBe(true);
});

test("VX_STROKES tile the painted map exactly (every cell, once, pen-ordered)", () => {
  const seen = new Set<number>();
  for (const stroke of VX_STROKES) {
    // Non-empty stroke: the pen always lays ink.
    expect(stroke.length === 0).toBe(false);
    for (const cell of stroke) seen.add(cell);
  }
  const painted = vxCellMap(VX_GRID).flatMap((on, i) => (on ? [i] : []));
  expect(seen.size).toBe(painted.length);
  expect([...seen].sort((a, b) => a - b)).toEqual(
    [...painted].sort((a, b) => a - b),
  );
});

test("reduced motion renders the final logo immediately", () => {
  const markup = renderToStaticMarkup(
    createElement(VxLogoGrid, { size: 44, reducedMotion: true }),
  );
  expect(markup.includes("voxix-vxgrid-cell")).toBe(false);
  expect(markup.includes("voxix-vxgrid-final")).toBe(false);
  // Same crisp SVG the static brand renders, viewBox included.
  expect(renderToStaticMarkup(createElement(VxLogo, { size: 44 }))).toBe(
    markup,
  );
});
