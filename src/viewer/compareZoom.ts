// Linked zoom for comparing two photos of possibly different sizes: one zoom factor over each
// pane's own fit, and a pan in fractions of the displayed picture, so both show the same part.
import type { Size } from "./zoom";

export interface LinkedZoom {
  /** Times the fit size (1 = whole picture). */
  k: number;
  /** Picture centre offset from the pane centre, as a fraction of the displayed picture size. */
  fx: number;
  fy: number;
}

export const LINKED_FIT: LinkedZoom = { k: 1, fx: 0, fy: 0 };
export const MAX_K = 40;

export function fitOf(view: Size, nat: Size): number {
  if (view.w <= 0 || view.h <= 0 || nat.w <= 0 || nat.h <= 0) return 1;
  return Math.min(view.w / nat.w, view.h / nat.h);
}

/** Largest pan fraction that still keeps the picture over the pane on that axis. */
function limit(viewLen: number, shownLen: number): number {
  return Math.max(0, (1 - viewLen / shownLen) / 2);
}

export function clampLinked(z: LinkedZoom, view: Size, nat: Size): LinkedZoom {
  const k = Math.max(1, Math.min(MAX_K, z.k));
  const scale = fitOf(view, nat) * k;
  const lx = limit(view.w, nat.w * scale);
  const ly = limit(view.h, nat.h * scale);
  return { k, fx: Math.max(-lx, Math.min(lx, z.fx)), fy: Math.max(-ly, Math.min(ly, z.fy)) };
}

/** Where the picture sits in a pane: CSS scale and centre offset in px. */
export function placement(z: LinkedZoom, view: Size, nat: Size): { scale: number; x: number; y: number } {
  const c = clampLinked(z, view, nat);
  const scale = fitOf(view, nat) * c.k;
  return { scale, x: c.fx * nat.w * scale, y: c.fy * nat.h * scale };
}

/** Zooms to `k` keeping the picture point under `cursor` (px from the pane centre) in place. */
export function zoomLinkedAt(z: LinkedZoom, k: number, cursor: { x: number; y: number }, view: Size, nat: Size): LinkedZoom {
  const before = placement(z, view, nat);
  const nextK = Math.max(1, Math.min(MAX_K, k));
  const scale = fitOf(view, nat) * nextK;
  // The point under the cursor, as a fraction of the picture from its centre.
  const rx = (cursor.x - before.x) / (nat.w * before.scale);
  const ry = (cursor.y - before.y) / (nat.h * before.scale);
  return clampLinked({ k: nextK, fx: cursor.x / (nat.w * scale) - rx, fy: cursor.y / (nat.h * scale) - ry }, view, nat);
}

/** Drags the picture by (dx, dy) px. */
export function panLinked(z: LinkedZoom, dx: number, dy: number, view: Size, nat: Size): LinkedZoom {
  const { scale } = placement(z, view, nat);
  return clampLinked({ ...z, fx: z.fx + dx / (nat.w * scale), fy: z.fy + dy / (nat.h * scale) }, view, nat);
}
