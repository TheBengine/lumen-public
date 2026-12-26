// URLs served by the Rust `media` protocol (WebView2 on Windows uses http://<scheme>.localhost).
const BASE = "http://media.localhost";

/** Pass `version` (the entry's `modifiedMs`) so an edited file is not served from the page's image cache. */
export function fileUrl(path: string, version?: number): string {
  // `c=2`: responses cached before the file route sent CORS headers must not be reused for the
  // viewer's cross-origin loads (they would be refused and the image would not show).
  const url = `${BASE}/file/${encodeURIComponent(path)}?c=2`;
  return version === undefined ? url : `${url}&v=${version}`;
}

/** Thumbnail render version; mirrors `RENDER_VERSION` in src-tauri/src/thumbs.rs. */
export const THUMB_RENDER = 5;

/**
 * Pass `version` (the entry's `modifiedMs`) to bust the cache after the file changed. With the
 * entry's `size` too, the URL names that exact file version: the backend answers it from its
 * cache without touching the file, and the webview keeps the bytes for good.
 */
export function thumbUrl(path: string, version?: number, size?: number): string {
  const url = `${BASE}/thumb/${encodeURIComponent(path)}`;
  if (version === undefined) return url;
  return size === undefined ? `${url}?v=${version}` : `${url}?v=${version}-${size}-r${THUMB_RENDER}`;
}

/** Edge of the normal grid thumbnails (THUMB_EDGE in src-tauri/src/thumbs.rs). */
export const THUMB_EDGE = 480;
/** Edge of the sharp thumbnails of large image tiles (LARGE_EDGE in thumbs.rs), made on request. */
export const SHARP_EDGE = 1024;

/** The sharp thumbnail of an image's exact version (`modifiedMs`, `size`), for large tiles on high-DPI screens. */
export function sharpThumbUrl(path: string, version: number, size: number): string {
  return `${thumbUrl(path, version, size)}&e=${SHARP_EDGE}`;
}

/** Whether a tile of `tile` CSS px shows more device pixels than a normal thumbnail has. */
export const wantsSharpThumb = (tile: number, devicePixelRatio: number) => tile * (devicePixelRatio || 1) > THUMB_EDGE;

/** The converted (MP4) copy of a video the webview cannot play; exists once `prepareVideo` resolved. */
export function videoUrl(path: string, version?: number): string {
  const url = `${BASE}/video/${encodeURIComponent(path)}`;
  return version === undefined ? url : `${url}?v=${version}`;
}

/** The lossless (FLAC) copy of a sound the webview cannot play; exists once `prepareAudio` resolved. */
export function audioUrl(path: string, version?: number): string {
  const url = `${BASE}/audio/${encodeURIComponent(path)}`;
  return version === undefined ? url : `${url}?v=${version}`;
}

/** A sound's cover (embedded, else the folder picture), long edge ≤ `edge` px; 404 without one. */
export function coverUrl(path: string, edge: number, version?: number): string {
  const url = `${BASE}/cover/${encodeURIComponent(path)}?edge=${Math.round(edge)}`;
  return version === undefined ? url : `${url}&v=${version}`;
}

/** A sound's spectrogram as a `w` × `h` PNG (log frequency, loud = light). */
export function spectrumUrl(path: string, w: number, h: number, version?: number): string {
  const url = `${BASE}/spectrum/${encodeURIComponent(path)}?w=${Math.round(w)}&h=${Math.round(h)}`;
  return version === undefined ? url : `${url}&v=${version}`;
}

/** Upright JPEG with long edge ≤ `edge`. Pass `version` (the entry's `modifiedMs`) to bust the cache. */
export function previewUrl(path: string, edge: number, version?: number): string {
  const url = `${BASE}/preview/${encodeURIComponent(path)}?edge=${edge}`;
  return version === undefined ? url : `${url}&v=${version}`;
}

/**
 * The viewer's picture: Rust sends the file as it is, a display preview at `edge` px, or with
 * `full` the whole image (decoded in Rust when the webview cannot). `version` busts the cache;
 * `attempt` makes a retry a new request.
 */
export function viewUrl(path: string, edge: number, version: number, full = false, attempt = 0, page = 0): string {
  let url = `${BASE}/view/${encodeURIComponent(path)}?edge=${edge}&v=${version}`;
  if (page > 0) url += `&page=${page}`;
  if (full) url += "&full=1";
  if (attempt > 0) url += `&r=${attempt}`;
  return url;
}

/**
 * The small preview of a photo shown while the user flips (`quick=1` in image_view.rs). 404 when the
 * picture itself is as cheap (small files, animations).
 */
export function quickUrl(path: string, version: number, page = 0): string {
  const url = `${BASE}/view/${encodeURIComponent(path)}?quick=1&v=${version}`;
  return page > 0 ? `${url}&page=${page}` : url;
}

/** Frame `index` (0 = first) of an animated GIF, WebP or APNG, composited, as PNG. */
export function animationFrameUrl(path: string, version: number, index: number): string {
  return `${BASE}/view/${encodeURIComponent(path)}?v=${version}&frame=${index}`;
}

/**
 * The editor's preview: keeps its alpha (PNG; `a=1` also keeps older cached JPEGs out) and is
 * converted to sRGB in Rust (`cm=1`), so a wide-gamut picture does not look dull while edited.
 */
export function editorPreviewUrl(path: string, edge: number, version?: number): string {
  return `${previewUrl(path, edge, version)}&a=1&cm=1`;
}

/**
 * Audio stream `stream` (absolute index) of `path`, decoded with all its channels; exists once
 * `prepareSound` resolved. `streamed` (what `prepareSound` answered): the WAV of a lossless track,
 * made by Rust as it is read.
 */
export function soundUrl(path: string, stream: number, version?: number, streamed = false): string {
  const url = `${BASE}/sound/${encodeURIComponent(path)}?s=${stream}${version === undefined ? "" : `&v=${version}`}`;
  return streamed ? `${url}&w=1` : url;
}

/**
 * How seek-bar preview frames are rendered (2: frames of HDR videos are tone-mapped to SDR). Part
 * of the URL, so nothing that remembers pictures by URL hands out one rendered the older way.
 */
export const FRAME_RENDER = 2;

/** A 240px-wide JPEG of the video frame at `seconds` (seek-bar preview). */
export function frameUrl(path: string, seconds: number): string {
  return `${BASE}/frame/${encodeURIComponent(path)}?t=${seconds}&r=${FRAME_RENDER}`;
}

/** Strip format version; mirrors `STRIP_VERSION` in src-tauri/src/hover_strip.rs. */
export const HOVER_STRIP_VERSION = 1;

/**
 * A video's sheet of frames for scrubbing on its grid tile, for the file version Rust named
 * when it made the strip (`hover_strip`); 404 until then.
 */
export function hoverStripUrl(path: string, modifiedMs: number, size: number): string {
  return `${BASE}/hover/${encodeURIComponent(path)}?v=${modifiedMs}-${size}-s${HOVER_STRIP_VERSION}`;
}
