/** Grid tile edges in px: Ctrl + wheel (or Ctrl + plus/minus, or the slider) moves between them smoothly. */
export const MIN_TILE = 80;
export const MAX_TILE = 520;
/** What views saved before sizes were free (`thumbSize` 0, 1, 2) meant. */
const LEGACY_TILES = [120, 170, 240];
/** One wheel notch scales tiles by this much (as Explorer's zoom feels). */
const ZOOM_STEP = 1.12;

/** Tile edge in px for a stored `ViewState.thumbSize`. */
export function tileSize(thumbSize: number): number {
  if (!Number.isFinite(thumbSize)) return LEGACY_TILES[1];
  if (thumbSize >= 0 && thumbSize < LEGACY_TILES.length && Number.isInteger(thumbSize)) return LEGACY_TILES[thumbSize];
  return Math.round(Math.max(MIN_TILE, Math.min(MAX_TILE, thumbSize)));
}

/** The tile edge `steps` notches bigger (positive) or smaller (negative). */
export function zoomTile(tile: number, steps: number): number {
  return Math.round(Math.max(MIN_TILE, Math.min(MAX_TILE, tile * Math.pow(ZOOM_STEP, steps))));
}
/** Grid gap in px. Mirrors `--gap`. */
export const GAP = 6;

/** Columns that fit in `width` px. Always >= 1, also before layout when the width is 0 or not finite. */
export function columnsFor(width: number, tile: number): number {
  if (!Number.isFinite(width) || width <= 0) return 1;
  return Math.max(1, Math.floor((width + GAP) / (tile + GAP)));
}

/**
 * Scroll offset to apply when restoring a view: the saved offset, unless the selected row (top `rowStart`,
 * height `rowHeight`) is not fully inside [saved, saved + viewport], then the nearest offset that shows it.
 */
export function restoreOffset(saved: number, viewport: number, rowStart: number, rowHeight: number): number {
  const rowEnd = rowStart + rowHeight;
  if (viewport <= 0 || (rowStart >= saved && rowEnd <= saved + viewport)) return saved;
  if (rowStart < saved) return Math.max(0, rowStart - GAP);
  return Math.max(0, rowEnd + GAP - viewport);
}

export interface Geometry {
  tile: number;
  columns: number;
}

/** Grid cell index at content point (x, y), or -1 in a gap, past the last column or below the end. */
export function cellAt(x: number, y: number, g: Geometry, count: number): number {
  const row = Math.floor((y - GAP) / (g.tile + GAP));
  const col = Math.floor((x - GAP) / (g.tile + GAP));
  if (row < 0 || col < 0 || col >= g.columns) return -1;
  const inX = x - GAP - col * (g.tile + GAP) < g.tile;
  const inY = y - GAP - row * (g.tile + GAP) < g.tile;
  const i = row * g.columns + col;
  return inX && inY && i < count ? i : -1;
}

/** Top of the row holding cell `index`, in content px. */
export function rowTop(index: number, g: Geometry): number {
  return GAP + Math.floor(index / Math.max(1, g.columns)) * (g.tile + GAP);
}

/**
 * What stays put when the tile size or column count changes: cell `index`, which sat `offset`
 * px below the viewport top (`fraction` of the way down its tile).
 */
export interface ZoomAnchor {
  index: number;
  /** Viewport y of the point that is kept (px from the scroll container's top). */
  viewportY: number;
  /** How far down its tile that point is, 0 at the top edge and 1 at the bottom. */
  fraction: number;
}

/**
 * The anchor to keep while zooming: the cell under the pointer (viewport y `pointerY`, content x
 * `pointerX`), else the selected cell when it is on screen, else the first row on screen.
 */
export function zoomAnchor(
  scrollTop: number,
  viewport: number,
  g: Geometry,
  count: number,
  selected: number,
  pointer: { x: number; y: number } | null,
): ZoomAnchor | null {
  if (count <= 0 || viewport <= 0) return null;
  const rowHeight = g.tile + GAP;
  if (pointer && pointer.y >= 0 && pointer.y < viewport) {
    const contentY = scrollTop + pointer.y;
    const row = Math.max(0, Math.floor((contentY - GAP) / rowHeight));
    const col = Math.min(g.columns - 1, Math.max(0, Math.floor((pointer.x - GAP) / (g.tile + GAP))));
    const index = Math.min(count - 1, row * g.columns + col);
    const top = rowTop(index, g);
    return { index, viewportY: pointer.y, fraction: Math.min(1, Math.max(0, (contentY - top) / g.tile)) };
  }
  if (selected >= 0 && selected < count) {
    const top = rowTop(selected, g);
    if (top + g.tile > scrollTop && top < scrollTop + viewport) return { index: selected, viewportY: top - scrollTop, fraction: 0 };
  }
  const row = Math.max(0, Math.floor((scrollTop - GAP) / rowHeight));
  const index = Math.min(count - 1, row * g.columns);
  return { index, viewportY: rowTop(index, g) - scrollTop, fraction: 0 };
}

/** The scroll offset that puts `anchor` back at its viewport y in the new geometry. */
export function anchoredScrollTop(anchor: ZoomAnchor, g: Geometry): number {
  return Math.max(0, Math.round(rowTop(anchor.index, g) + anchor.fraction * g.tile - anchor.viewportY));
}

/** Height of the grid's content for `count` cells (rows plus the gaps above and below). */
export function contentHeight(count: number, g: Geometry): number {
  const rows = Math.ceil(count / Math.max(1, g.columns));
  return 2 * GAP + rows * (g.tile + GAP);
}

/** Whole rows that fit in the viewport (Page Up / Page Down), at least one. */
export function rowsPerPage(viewport: number, tile: number): number {
  return Math.max(1, Math.floor(viewport / (tile + GAP)));
}
