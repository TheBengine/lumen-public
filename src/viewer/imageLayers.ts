// Pure helpers of the photo viewer's layers: which picture stays under the next one while it
// loads, when the full-resolution source is needed, and where everything sits on screen.
import type { Size, Zoom } from "./zoom";

/** The shown photo and the last picture that was on screen, kept under it until it is ready. */
export interface Stack {
  shown: string;
  below: string | null;
  ready: boolean;
}

/** The viewer moved to `path` (or stayed). */
export function stackShow(s: Stack | null, path: string): Stack {
  if (!s) return { shown: path, below: null, ready: false };
  if (s.shown === path) return s;
  // Keep whatever was really on screen: the old photo if it was ready, else what was under it.
  const below = s.ready ? s.shown : s.below;
  return { shown: path, below: below === path ? null : below, ready: false };
}

/** `path` has something on screen (its thumbnail or its picture): the one under it can go. */
export function stackReady(s: Stack, path: string): Stack {
  if (s.shown !== path || (s.ready && s.below === null)) return s;
  return { shown: s.shown, below: null, ready: true };
}

/**
 * Whether a click closes the viewer: it started on the empty area around the picture and did not
 * turn into a pan. (With pointer capture the click itself reports the view box as its target,
 * so where it started decides.)
 */
export function isBackgroundClick(downOnBackground: boolean, moved: boolean): boolean {
  return downOnBackground && !moved;
}

/**
 * The loaded source is too coarse: at this zoom one of its pixels covers more than one device
 * pixel of the real image (`realW` image pixels wide, `sourceW` source pixels wide).
 */
export function needsFull(scale: number, dpr: number, sourceW: number, realW: number): boolean {
  if (sourceW <= 0 || realW <= 0 || sourceW >= realW) return false;
  return scale * dpr > (sourceW / realW) * 1.02;
}

/** The picture's rectangle on screen (CSS px from the view's top-left) for the rotated size `nat`. */
export function screenRect(view: Size, nat: Size, z: Zoom): { left: number; top: number; width: number; height: number } {
  const width = nat.w * z.scale;
  const height = nat.h * z.scale;
  return { left: view.w / 2 + z.x - width / 2, top: view.h / 2 + z.y - height / 2, width, height };
}

/**
 * CSS of each picture layer: laid out at the unrotated size `natU` in image pixels (whatever the
 * source's own size), centred on the zoom's centre, then rotated and scaled about its centre.
 */
export function layerStyle(view: Size, natU: Size, quarter: number, z: Zoom): { width: number; height: number; transform: string } {
  const cx = view.w / 2 + z.x;
  const cy = view.h / 2 + z.y;
  const rotate = quarter % 4 ? ` rotate(${(quarter % 4) * 90}deg)` : "";
  return {
    width: natU.w,
    height: natU.h,
    transform: `translate(${cx - natU.w / 2}px, ${cy - natU.h / 2}px)${rotate} scale(${z.scale})`,
  };
}

/** One checkerboard tile (two squares each way), CSS px; matches `.picture-checker`. */
export const CHECKER_PX = 16;

/**
 * The checkerboard under a transparent picture: the picture's screen rectangle clipped to the
 * view (so a deep zoom never makes a huge element), with the squares anchored to the picture's
 * corner and always the same CSS size.
 */
export function checkerBox(view: Size, rect: { left: number; top: number; width: number; height: number }) {
  const left = Math.max(0, rect.left);
  const top = Math.max(0, rect.top);
  const right = Math.min(view.w, rect.left + rect.width);
  const bottom = Math.min(view.h, rect.top + rect.height);
  if (right <= left || bottom <= top) return null;
  const mod = (v: number) => ((v % CHECKER_PX) + CHECKER_PX) % CHECKER_PX;
  return {
    left,
    top,
    width: right - left,
    height: bottom - top,
    backgroundPosition: `${mod(rect.left - left)}px ${mod(rect.top - top)}px`,
  };
}

/** The header read's outcome: still running, done, or the reason it failed. */
export type HeaderState<E> = "pending" | "ok" | { error: E };

/**
 * What to do after the picture failed to load: wait for the header (it tells why), try once more
 * (a request dropped while the user flipped fast, a file still being written), or give up with the
 * header's reason, else as undecodable.
 */
export function afterLoadError<E>(attempt: number, header: HeaderState<E>, undecodable: E): { type: "wait" } | { type: "retry" } | { type: "fail"; error: E } {
  if (header === "pending") return { type: "wait" };
  if (header !== "ok") return { type: "fail", error: header.error };
  if (attempt < 1) return { type: "retry" };
  return { type: "fail", error: undecodable };
}
