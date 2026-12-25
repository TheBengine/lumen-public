import type { Size, Zoom } from "./zoom";

/** Frame length assumed until playback has shown the video's real one. */
export const DEFAULT_FRAME_S = 1 / 30;

/** Time after stepping one frame back (-1) or forward (+1), kept inside the video. */
export function frameStepTime(current: number, dir: -1 | 1, frame: number, duration: number): number {
  const f = frame > 0 && Number.isFinite(frame) ? frame : DEFAULT_FRAME_S;
  const end = Number.isFinite(duration) && duration > 0 ? duration : Infinity;
  return Math.max(0, Math.min(end, current + dir * f));
}

/**
 * Updates the measured frame length from two consecutive presented frames' media times: the
 * smallest plausible gap seen so far (pauses and seeks give larger or negative gaps).
 */
export function observeFrame(best: number | null, prevTime: number, time: number): number | null {
  const gap = time - prevTime;
  if (!(gap > 1 / 240 && gap < 0.25)) return best;
  return best === null ? gap : Math.min(best, gap);
}

/** "00-01-23.456": a video time as a file-name label (hours-minutes-seconds.milliseconds). */
export function shotLabel(seconds: number): string {
  const ms = Math.max(0, Math.round((Number.isFinite(seconds) ? seconds : 0) * 1000));
  const p = (n: number, w = 2) => String(n).padStart(w, "0");
  return `${p(Math.floor(ms / 3600000))}-${p(Math.floor(ms / 60000) % 60)}-${p(Math.floor(ms / 1000) % 60)}.${p(ms % 1000, 3)}`;
}

/** The part of the image (natural pixels) visible in the view at zoom `z`; the whole image when it fits. */
export function visibleRect(view: Size, nat: Size, z: Zoom): { x: number; y: number; w: number; h: number } {
  const axis = (viewLen: number, natLen: number, offset: number) => {
    const a = Math.max(0, natLen / 2 + (-viewLen / 2 - offset) / z.scale);
    const b = Math.min(natLen, natLen / 2 + (viewLen / 2 - offset) / z.scale);
    return [Math.floor(a), Math.max(1, Math.ceil(b) - Math.floor(a))] as const;
  };
  const [x, w] = axis(view.w, nat.w, z.x);
  const [y, h] = axis(view.h, nat.h, z.y);
  return { x, y, w: Math.min(w, nat.w - x), h: Math.min(h, nat.h - y) };
}

export interface Shot {
  png: Uint8Array;
  /** Goes into the file name; empty for a still image. */
  label: string;
}

/** A w x h PNG of the region of `source` that starts at (x, y), in the source's own pixels. */
export function grabPng(source: CanvasImageSource, x: number, y: number, w: number, h: number): Promise<Uint8Array> {
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) return Promise.reject(new Error("no 2d canvas"));
  ctx.drawImage(source, x, y, w, h, 0, 0, w, h);
  return new Promise((resolve, reject) =>
    canvas.toBlob((blob) => {
      if (!blob) reject(new Error("could not encode the screenshot"));
      else blob.arrayBuffer().then((b) => resolve(new Uint8Array(b)), reject);
    }, "image/png"),
  );
}

/** The media-element parts a [`createSeeker`] drives. */
export interface Seekable {
  readonly seeking: boolean;
  currentTime: number;
}

/**
 * Seeks without piling up: while the element is still busy with a seek, only the newest target is
 * kept and started the moment that seek ends. Holding a key down (frame steps, jumps) or dragging
 * the slider then always moves at the speed the decoder can show frames, never behind a queue.
 */
export function createSeeker(media: () => Seekable | null) {
  let pending: number | null = null;
  return {
    /** Where the video is heading: the waiting target, else the current time. */
    target(): number {
      return pending ?? media()?.currentTime ?? 0;
    },
    seek(time: number) {
      const m = media();
      if (!m) return;
      if (m.seeking) pending = time;
      else m.currentTime = time;
    },
    /** Call from the element's `seeked` event. */
    seeked() {
      const m = media();
      if (pending === null || !m) return;
      const time = pending;
      pending = null;
      m.currentTime = time;
    },
  };
}

/**
 * Whether the point (x, y) inside a `boxW` x `boxH` element lies on the picture of a `w` x `h`
 * video shown in it with `object-fit: contain` (false: on the bars around it).
 */
export function onPicture(x: number, y: number, boxW: number, boxH: number, w: number, h: number): boolean {
  if (w <= 0 || h <= 0 || boxW <= 0 || boxH <= 0) return true;
  const scale = Math.min(boxW / w, boxH / h);
  const [pw, ph] = [w * scale, h * scale];
  const [left, top] = [(boxW - pw) / 2, (boxH - ph) / 2];
  return x >= left && x <= left + pw && y >= top && y <= top + ph;
}
