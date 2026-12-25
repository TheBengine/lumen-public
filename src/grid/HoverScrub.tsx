import { useCallback, useEffect, useLayoutEffect, useRef, useSyncExternalStore } from "react";
import type { Entry } from "../lib/types";
import { frameAt, frameRect, hoverScrub, type LoadedStrip, type ScrubState, type StripKey } from "./hoverStrips";

type Scrubber = Pick<typeof hoverScrub, "enter" | "leave" | "subscribe"> & { stateOf(path: string): ScrubState<HTMLImageElement> };

/** Draws frame `index` of the sheet into `canvas` (which is one frame large). */
function drawFrame(canvas: HTMLCanvasElement, strip: LoadedStrip<HTMLImageElement>, index: number) {
  const ctx = canvas.getContext("2d", { alpha: false });
  if (!ctx) {
    console.error("hover preview: the canvas gave no 2D context");
    return;
  }
  const r = frameRect(strip, index);
  ctx.drawImage(strip.image, r.x, r.y, r.w, r.h, 0, 0, strip.frameWidth, strip.frameHeight);
}

/**
 * The scrubbing layer of a video tile, inside its art: while the pointer rests on the tile, the
 * frame at (pointer x / tile width) of the video replaces the poster, with a line along the top
 * showing where that is. It listens on the tile itself, never takes the pointer and never stops
 * an event, so clicks, marks and drags stay the tile's; a press ends the preview. Moving the
 * pointer only draws into the canvas: nothing re-renders.
 */
export default function HoverScrub({ entry, durationMs, scrub = hoverScrub }: { entry: Entry; durationMs: number | null; scrub?: Scrubber }) {
  const path = entry.path;
  const layer = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const fill = useRef<HTMLElement>(null);
  const subscribe = useCallback((l: () => void) => scrub.subscribe(path, l), [scrub, path]);
  const state = useSyncExternalStore(subscribe, () => scrub.stateOf(path));
  const strip = state.phase === "ready" ? state.strip : null;
  /** What the pointer handlers read: the newest values without attaching them again. */
  const live = useRef<{ key: StripKey; durationMs: number | null; strip: LoadedStrip<HTMLImageElement> | null }>(null!);
  live.current = { key: { path, modifiedMs: entry.modifiedMs, size: entry.size, online: entry.online }, durationMs, strip };
  /** The pointer's place across the tile (0 left edge, 1 right edge) and the frame last drawn. */
  const at = useRef({ fraction: 0, frame: -1 });

  const paint = useCallback(() => {
    const s = live.current.strip;
    if (!s || !canvas.current) return;
    const frame = frameAt(at.current.fraction, s.frames);
    if (frame !== at.current.frame) {
      drawFrame(canvas.current, s, frame);
      at.current.frame = frame;
    }
    if (fill.current) fill.current.style.width = `${(Math.min(1, Math.max(0, at.current.fraction)) * 100).toFixed(2)}%`;
  }, []);

  // A strip that has just arrived (or come back) shows the frame under the pointer at once.
  useLayoutEffect(() => {
    at.current.frame = -1;
    paint();
  }, [strip, paint]);

  useEffect(() => {
    const tile = layer.current?.closest(".tile");
    if (!tile) return;
    const over = (ev: Event) => {
      const e = ev as PointerEvent;
      // No hover with a finger; with a button held the pointer is clicking or dragging.
      if (e.pointerType === "touch" || e.buttons !== 0) return;
      const r = tile.getBoundingClientRect();
      at.current.fraction = r.width > 0 ? (e.clientX - r.left) / r.width : 0;
      scrub.enter(live.current.key, live.current.durationMs);
      paint();
    };
    const out = () => scrub.leave(path);
    tile.addEventListener("pointerenter", over);
    tile.addEventListener("pointermove", over);
    tile.addEventListener("pointerleave", out);
    tile.addEventListener("pointercancel", out);
    tile.addEventListener("pointerdown", out);
    return () => {
      tile.removeEventListener("pointerenter", over);
      tile.removeEventListener("pointermove", over);
      tile.removeEventListener("pointerleave", out);
      tile.removeEventListener("pointercancel", out);
      tile.removeEventListener("pointerdown", out);
      scrub.leave(path);
    };
  }, [scrub, path, paint]);

  return (
    <div ref={layer} className={strip ? "tile-scrub on" : "tile-scrub"} aria-hidden="true">
      {strip && (
        <>
          <canvas ref={canvas} className="tile-scrub-frame" width={strip.frameWidth} height={strip.frameHeight} />
          <span className="tile-scrub-pos">
            <i ref={fill} />
          </span>
        </>
      )}
      {state.phase === "waiting" && state.slow && <span className="tile-scrub-note">Loading…</span>}
    </div>
  );
}
