// Where the film engine draws the picture, from the player's own picture modes.
import type { AspectMode, Box, Size } from "../player/picture";
import { forcedRatio } from "../player/picture";

export type Quarter = 0 | 90 | 180 | 270;
export const nextQuarter = (q: Quarter, dir: 1 | -1): Quarter => ((((q + dir * 90) % 360) + 360) % 360) as Quarter;
export const sideways = (degrees: number) => Math.abs(degrees) % 180 === 90;

/** The shown size of a `w` x `h` video turned by `degrees`. */
export const turned = (s: Size, degrees: number): Size => (sideways(degrees) ? { w: s.h, h: s.w } : s);

/**
 * mpv's settings for a picture that should fill `box` of a `view`: mpv fits it in the view by
 * itself, then scales by 2^zoom and moves by a share of the scaled size.
 */
export function enginePlace(view: Size, box: Box, mode: AspectMode, degrees: number): [string, string][] {
  const ratio = box.width / box.height;
  const fitted = Math.min(view.w, view.h * ratio);
  const zoom = Math.log2(box.width / fitted);
  const panX = (box.left + box.width / 2 - view.w / 2) / box.width;
  const panY = (box.top + box.height / 2 - view.h / 2) / box.height;
  const forced = forcedRatio(mode);
  // The forced shape is the one seen; mpv applies it before it turns the picture.
  const aspect = forced === null ? "no" : String(Number((sideways(degrees) ? 1 / forced : forced).toFixed(5)));
  const n = (v: number) => (Math.abs(v) < 1e-5 ? "0" : v.toFixed(5));
  return [
    ["video-aspect-override", aspect],
    ["video-zoom", n(zoom)],
    ["video-pan-x", n(panX)],
    ["video-pan-y", n(panY)],
  ];
}

/** mpv's volume is cubic, Lumen's slider linear: the same slider position sounds the same in both players. */
export const engineVolume = (v: number) => (100 * Math.cbrt(Math.max(0, Math.min(1, v)))).toFixed(2);
