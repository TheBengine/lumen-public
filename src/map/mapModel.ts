// Where things are on the photo map: the web map is a square, 0 to 1 from its top left corner,
// drawn as 2^zoom x 2^zoom tiles of 256 CSS px.

export const TILE = 256;
export const MAX_ZOOM = 19;
/** A single place opens at street level, not at one house. */
const FIT_ZOOM = 15;
/** Room around the photos when the map opens (markers are 48 px). */
const FIT_MARGIN = 56;

export interface MapSize {
  width: number;
  height: number;
}
/** The point in the middle of the map (0 to 1) at a whole zoom level. */
export interface MapView {
  zoom: number;
  x: number;
  y: number;
}
export interface MapBounds {
  left: number;
  top: number;
  right: number;
  bottom: number;
}
export interface TileAt {
  z: number;
  x: number;
  y: number;
  /** CSS px from the map's top left corner. */
  left: number;
  top: number;
}

export const worldSize = (zoom: number) => TILE * 2 ** zoom;

/** The world fills the longer side, so there is never more empty space than its square leaves. */
export const minZoom = (size: MapSize) => Math.min(MAX_ZOOM, Math.max(0, Math.ceil(Math.log2(Math.max(size.width, size.height, 1) / TILE) - 0.5)));

/** Keeps the zoom level in range and the world's edges out of the picture where it is large enough. */
export function clampView(view: MapView, size: MapSize): MapView {
  const zoom = Math.min(MAX_ZOOM, Math.max(minZoom(size), Math.round(view.zoom)));
  const world = worldSize(zoom);
  const axis = (v: number, length: number) => {
    const half = length / 2 / world;
    return half >= 0.5 ? 0.5 : Math.min(1 - half, Math.max(half, v));
  };
  return { zoom, x: axis(view.x, size.width), y: axis(view.y, size.height) };
}

/** The closest view that shows all of `b`. */
export function fitView(b: MapBounds, size: MapSize): MapView {
  const room = (length: number) => Math.max(TILE / 2, length - FIT_MARGIN * 2);
  const level = (span: number, length: number) => (span <= 0 ? FIT_ZOOM : Math.floor(Math.log2(room(length) / (span * TILE))));
  const zoom = Math.min(FIT_ZOOM, level(b.right - b.left, size.width), level(b.bottom - b.top, size.height));
  return clampView({ zoom, x: (b.left + b.right) / 2, y: (b.top + b.bottom) / 2 }, size);
}

/** Zooms by whole `steps`; the place `dx`, `dy` CSS px from the middle stays where it is. */
export function zoomBy(view: MapView, steps: number, size: MapSize, dx = 0, dy = 0): MapView {
  const zoom = clampView({ ...view, zoom: view.zoom + steps }, size).zoom;
  const shift = 1 / worldSize(view.zoom) - 1 / worldSize(zoom);
  return clampView({ zoom, x: view.x + dx * shift, y: view.y + dy * shift }, size);
}

/** Moves the view by CSS px (positive: towards the right and the bottom). */
export function panBy(view: MapView, dx: number, dy: number, size: MapSize): MapView {
  const world = worldSize(view.zoom);
  return clampView({ ...view, x: view.x + dx / world, y: view.y + dy / world }, size);
}

/** Where a place is on the map, in whole CSS px from its top left corner. */
export function placeOn(view: MapView, size: MapSize, x: number, y: number) {
  const world = worldSize(view.zoom);
  return { left: Math.round((x - view.x) * world + size.width / 2), top: Math.round((y - view.y) * world + size.height / 2) };
}

/** The tiles on screen and no others (the map server's rules forbid fetching ahead). */
export function tilesOn(view: MapView, size: MapSize): TileAt[] {
  const origin = placeOn(view, size, 0, 0);
  const last = 2 ** view.zoom - 1;
  const range = (start: number, length: number) => [Math.max(0, Math.floor(-start / TILE)), Math.min(last, Math.ceil((length - start) / TILE) - 1)];
  const [x0, x1] = range(origin.left, size.width);
  const [y0, y1] = range(origin.top, size.height);
  const out: TileAt[] = [];
  for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) out.push({ z: view.zoom, x, y, left: origin.left + x * TILE, top: origin.top + y * TILE });
  return out;
}

/** The area whose markers are asked for: the screen and half a screen around it, so a short pan needs no new ones. */
export function markerArea(view: MapView, size: MapSize): MapBounds {
  const world = worldSize(view.zoom);
  const [w, h] = [size.width / world, size.height / world];
  return { left: view.x - w, right: view.x + w, top: view.y - h, bottom: view.y + h };
}

export const covers = (area: MapBounds, view: MapView, size: MapSize) => {
  const world = worldSize(view.zoom);
  // A marker's picture reaches 24 px beyond its place.
  const [w, h] = [(size.width / 2 + 24) / world, (size.height / 2 + 24) / world];
  return area.left <= view.x - w && area.right >= view.x + w && area.top <= view.y - h && area.bottom >= view.y + h;
};

export const tileKey = (z: number, x: number, y: number) => `${z}/${x}/${y}`;

/** A larger tile already loaded that covers this one, shown enlarged until its own arrives. */
export function loadedParent(t: TileAt, loaded: ReadonlySet<string>): { key: string; scale: number; left: number; top: number } | null {
  for (let up = 1; up <= 5 && up <= t.z; up++) {
    const scale = 2 ** up;
    const key = tileKey(t.z - up, Math.floor(t.x / scale), Math.floor(t.y / scale));
    if (loaded.has(key)) return { key, scale, left: -(t.x % scale) * TILE, top: -(t.y % scale) * TILE };
  }
  return null;
}

/** "128 of 340 photos have a place." and what was left out. */
export function summaryText(s: { scanned: number; placed: number; capped: boolean; online: number }): string {
  const photos = (n: number) => `${n} ${n === 1 ? "photo" : "photos"}`;
  let text =
    s.scanned === 0 ? "No photos here." : s.placed === 0 ? `No place is saved in ${s.scanned === 1 ? "the photo" : `any of the ${photos(s.scanned)}`} here.` : `${s.placed} of ${photos(s.scanned)} on the map.`;
  if (s.capped) text += " Only the first 40 000 were read.";
  if (s.online > 0) text += ` ${s.online} online-only ${s.online === 1 ? "photo was" : "photos were"} left out.`;
  return text;
}
