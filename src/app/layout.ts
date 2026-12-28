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
/** Grid gap in px. Mirrors `--grid-gap`. */
export const GAP = 10;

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

/**
 * Scroll offset after the viewport changed height (the window left fullscreen, the small player or
 * was resized): a row (top `rowStart`, height `rowHeight`) that was on screen at `scrollTop` in the
 * old viewport stays fully on screen; one the user had scrolled away from moves nothing.
 */
export function resizedOffset(scrollTop: number, before: number, after: number, rowStart: number, rowHeight: number): number {
  const wasOnScreen = rowStart + rowHeight > scrollTop && rowStart < scrollTop + before;
  return wasOnScreen ? restoreOffset(scrollTop, after, rowStart, rowHeight) : scrollTop;
}

export interface Geometry {
  tile: number;
  columns: number;
  /** The rows of a grid with date headings; without it every row is full and one step high. */
  rows?: SectionRows;
}

/** Room a date heading takes above the first row of its section. */
export const HEADING = 40;

/** Rows when a list is split in sections: each section starts a new row, under its heading. */
export interface SectionRows {
  /** The first cell of each row. */
  starts: number[];
  /** The top of each row's tiles, in content px (its heading is above that). */
  tops: number[];
  /** Per row: which section starts there (its heading is drawn), else -1. */
  headings: number[];
  /** Height of the whole content. */
  height: number;
}

/** Lays `count` cells out in rows; `sections` are the cells that start a section, ascending. */
export function sectionRows(count: number, sections: readonly number[], tile: number, columns: number): SectionRows {
  const cols = Math.max(1, columns);
  const out: SectionRows = { starts: [], tops: [], headings: [], height: 0 };
  let y = GAP;
  let next = 0;
  for (let cell = 0; cell < count; ) {
    while (next < sections.length && sections[next] < cell) next++;
    const heading = sections[next] === cell ? next++ : -1;
    if (heading >= 0) y += HEADING;
    out.starts.push(cell);
    out.tops.push(y);
    out.headings.push(heading);
    y += tile + GAP;
    cell = Math.min(cell + cols, sections[next] ?? count, count);
  }
  out.height = y + GAP;
  return out;
}

/** The last index in ascending `list` whose value is at most `v`, or 0. */
function lastAtMost(list: readonly number[], v: number): number {
  let lo = 0;
  let hi = list.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (list[mid] <= v) lo = mid;
    else hi = mid - 1;
  }
  return lo;
}

/** The row that holds cell `index`. */
export function rowOf(index: number, g: Geometry): number {
  return g.rows ? lastAtMost(g.rows.starts, index) : Math.floor(index / Math.max(1, g.columns));
}

/** How many rows `count` cells take. */
export function rowTotal(count: number, g: Geometry): number {
  return g.rows ? g.rows.starts.length : Math.ceil(count / Math.max(1, g.columns));
}

/** The cells of `row`: from the first up to (not including) the second. */
export function rowCells(row: number, g: Geometry, count: number): [number, number] {
  if (!g.rows) return [Math.min(count, row * g.columns), Math.min(count, (row + 1) * g.columns)];
  return [g.rows.starts[row] ?? count, g.rows.starts[row + 1] ?? count];
}

/** Top of `row`'s tiles, in content px. */
export function tilesTop(row: number, g: Geometry): number {
  return g.rows ? (g.rows.tops[row] ?? GAP) : GAP + row * (g.tile + GAP);
}

/** The row at content `y`: the last one whose tiles start at or above it, or 0. */
export function rowAt(y: number, g: Geometry): number {
  return g.rows ? lastAtMost(g.rows.tops, y) : Math.max(0, Math.floor((y - GAP) / (g.tile + GAP)));
}

/** Grid cell index at content point (x, y), or -1 in a gap, past the last column or below the end. */
export function cellAt(x: number, y: number, g: Geometry, count: number): number {
  const row = rowAt(y, g);
  const col = Math.floor((x - GAP) / (g.tile + GAP));
  if (col < 0 || col >= g.columns) return -1;
  const inX = x - GAP - col * (g.tile + GAP) < g.tile;
  const inRow = y - tilesTop(row, g);
  const [first, end] = rowCells(row, g, count);
  return inX && inRow >= 0 && inRow < g.tile && first + col < end ? first + col : -1;
}

/** Top of the row holding cell `index`, in content px. */
export function rowTop(index: number, g: Geometry): number {
  return tilesTop(rowOf(index, g), g);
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
  if (pointer && pointer.y >= 0 && pointer.y < viewport) {
    const contentY = scrollTop + pointer.y;
    const [first, end] = rowCells(rowAt(contentY, g), g, count);
    const col = Math.min(g.columns - 1, Math.max(0, Math.floor((pointer.x - GAP) / (g.tile + GAP))));
    const index = Math.min(count - 1, first + col, Math.max(first, end - 1));
    const top = rowTop(index, g);
    return { index, viewportY: pointer.y, fraction: Math.min(1, Math.max(0, (contentY - top) / g.tile)) };
  }
  if (selected >= 0 && selected < count) {
    const top = rowTop(selected, g);
    if (top + g.tile > scrollTop && top < scrollTop + viewport) return { index: selected, viewportY: top - scrollTop, fraction: 0 };
  }
  const index = Math.min(count - 1, rowCells(rowAt(scrollTop, g), g, count)[0]);
  return { index, viewportY: rowTop(index, g) - scrollTop, fraction: 0 };
}

/** The scroll offset that puts `anchor` back at its viewport y in the new geometry. */
export function anchoredScrollTop(anchor: ZoomAnchor, g: Geometry): number {
  return Math.max(0, Math.round(rowTop(anchor.index, g) + anchor.fraction * g.tile - anchor.viewportY));
}

/** Height of the grid's content for `count` cells (rows plus the gaps above and below). */
export function contentHeight(count: number, g: Geometry): number {
  return g.rows ? g.rows.height : 2 * GAP + rowTotal(count, g) * (g.tile + GAP);
}

/** Whole rows that fit in the viewport (Page Up / Page Down), at least one. */
export function rowsPerPage(viewport: number, tile: number): number {
  return Math.max(1, Math.floor(viewport / (tile + GAP)));
}
