// Rubber-band marking in the grid: which cells a dragged rectangle touches (geometry only, no
// DOM queries) and the marks that gives (pure; tested).
import { GAP, type Geometry } from "../app/layout";
import type { Marks } from "./marks";

export interface Point {
  x: number;
  y: number;
}

/** Content-space rectangle spanned by two points. */
export function bandRect(a: Point, b: Point) {
  return { left: Math.min(a.x, b.x), top: Math.min(a.y, b.y), right: Math.max(a.x, b.x), bottom: Math.max(a.y, b.y) };
}

/**
 * Indexes of the cells whose tile overlaps the band from `a` to `b` (content px), in list order.
 * Work is proportional to the cells under the band, not to the list.
 */
export function bandCells(a: Point, b: Point, g: Geometry, count: number): number[] {
  const r = bandRect(a, b);
  const step = g.tile + GAP;
  const rows = Math.ceil(count / Math.max(1, g.columns));
  const firstRow = Math.max(0, Math.floor((r.top - GAP) / step));
  const lastRow = Math.min(rows - 1, Math.floor((r.bottom - GAP) / step));
  const firstCol = Math.max(0, Math.floor((r.left - GAP) / step));
  const lastCol = Math.min(g.columns - 1, Math.floor((r.right - GAP) / step));
  const out: number[] = [];
  for (let row = firstRow; row <= lastRow; row++) {
    const top = GAP + row * step;
    // In the gap below a row, or above the next one: that row is not touched.
    if (top > r.bottom || top + g.tile < r.top) continue;
    for (let col = firstCol; col <= lastCol; col++) {
      const left = GAP + col * step;
      if (left > r.right || left + g.tile < r.left) continue;
      const i = row * g.columns + col;
      if (i < count) out.push(i);
    }
  }
  return out;
}

/** The marks while a band covers `hits`: those alone, or added to the marks before the band (Ctrl). */
export function bandMarks(before: Marks, hits: string[], additive: boolean): Marks {
  const set = new Set(additive ? before.set : []);
  for (const p of hits) set.add(p);
  return { set, anchor: hits.length > 0 ? hits[hits.length - 1] : additive ? before.anchor : null };
}

/** Pixels per frame the grid scrolls while the pointer is within `edge` px of its top or bottom. */
export function edgeScroll(y: number, height: number, edge = 32, max = 24): number {
  if (height <= 0) return 0;
  if (y < edge) return -Math.ceil(max * Math.min(1, (edge - y) / edge));
  if (y > height - edge) return Math.ceil(max * Math.min(1, (y - (height - edge)) / edge));
  return 0;
}
