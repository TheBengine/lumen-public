import { useEffect, useImperativeHandle, useRef, useState } from "react";
import type { Ref, PointerEvent as ReactPointerEvent, WheelEvent as ReactWheelEvent } from "react";
import type { ImageRegion } from "../lib/api";
import type { Entry } from "../lib/types";
import { animationFrameUrl } from "../lib/mediaUrl";
import { thumbFailureText } from "../app/messages";
import { visibleRect } from "./capture";
import { checkerBox, isBackgroundClick, layerStyle, needsFull, screenRect } from "./imageLayers";
import { useBoxSize, usePicture } from "./Picture";
import TextLayer from "./TextLayer";
import type { TextLayerHandle } from "./TextLayer";
import ViewerError from "./ViewerError";
import {
  clampPan,
  fitScale,
  isPixelated,
  maxScale,
  panBy,
  rotatedSize,
  snapToPixels,
  stepScale,
  toggleTarget,
  wheelIntent,
  wheelScale,
  zoomAt,
  zoomPercent,
} from "./zoom";
import type { FitMode, Size, Zoom } from "./zoom";

export type ImageAction = "zoomIn" | "zoomOut" | "zoomFit" | "zoomActual" | "panUp" | "panDown" | "panLeft" | "panRight";

export interface ImageHandle {
  /** The visible part in real image pixels (after the view rotation); null until the size is known. */
  region(): { region: ImageRegion; quarter: number; page: number } | null;
  /** Keyboard zoom and pan; false when there is nothing to do (the key keeps its other meaning). */
  act(action: ImageAction): boolean;
}

interface Props {
  entry: Entry;
  /** A click on the empty area around the image. */
  onBackgroundClick(): void;
  handle?: Ref<ImageHandle>;
  /** Something of this file is on screen (thumbnail or picture). */
  onReady?(path: string): void;
  /** The picture itself is on screen, or it failed (a slideshow's time starts). */
  onSettled?(path: string): void;
  /** The user is flipping fast: wait a moment before asking for the picture. */
  defer?: boolean;
  /** View rotation in quarter turns clockwise (R). */
  quarter?: number;
  fitMode?: FitMode;
  /** Kept under the next photo until that one shows: no input, hidden from assistive tech. */
  below?: boolean;
  /** TIFF page (0 = first). Remount per page. */
  page?: number;
  /** A paused animation's frame (0 = first) shown instead of the playing picture; null plays. */
  frame?: number | null;
  /** That frame could not be made. */
  onFrameError?(): void;
  /** Given while the picture's text can be selected (W); called when that ends. */
  onTextEnd?(): void;
  onMessage?(text: string, error?: boolean): void;
}

const NO_MESSAGE = () => {};

/** Share of the view one arrow-key pan moves. */
const PAN_STEP = 0.15;

/**
 * One image: fit to window, wheel and keyboard zoom in real pixels, double-click fit/100%, drag to
 * pan. Remount per file.
 */
export default function ImageView({
  entry,
  onBackgroundClick,
  handle,
  onReady,
  onSettled,
  defer = false,
  quarter = 0,
  fitMode = "fill",
  below = false,
  page = 0,
  frame = null,
  onFrameError,
  onTextEnd,
  onMessage = NO_MESSAGE,
}: Props) {
  const box = useRef<HTMLDivElement>(null);
  const view = useBoxSize(box);
  const pic = usePicture(entry, defer, page);
  /** null: fit, the whole picture on screen; every photo opens so, whatever its size or shape. */
  const [zoom, setZoom] = useState<Zoom | null>(null);
  const drag = useRef<{ px: number; py: number; zx: number; zy: number } | null>(null);
  const moved = useRef(false); // the press turned into a pan: its click must not close the viewer
  const downOnBackground = useRef(false);
  const textLayer = useRef<TextLayerHandle>(null);
  const [panning, setPanning] = useState(false);
  /** A paused frame is on screen (the playing picture is hidden under it until playback resumes). */
  const [frameShown, setFrameShown] = useState(false);
  useEffect(() => {
    if (frame === null) setFrameShown(false);
  }, [frame]);

  // A new rotation or fit mode starts again from fit.
  useEffect(() => {
    setZoom(null);
  }, [quarter, fitMode]);

  // A failure counts: its message replaces the photo that was kept under this one.
  const ready = pic.ready || pic.failure !== null;
  useEffect(() => {
    if (ready) onReady?.(entry.path);
  }, [ready, onReady, entry.path]);
  const settled = pic.shown || pic.failure !== null;
  useEffect(() => {
    if (settled) onSettled?.(entry.path);
  }, [settled, onSettled, entry.path]);

  const dpr = window.devicePixelRatio || 1;
  const actual = 1 / dpr;
  const natU = pic.natU;
  const nat: Size | null = natU ? rotatedSize(natU, quarter) : null;
  const fit = nat ? fitScale(view, nat, actual, fitMode) : 1;
  const max = maxScale(fit, actual);
  let z: Zoom = { scale: fit, x: 0, y: 0 };
  if (nat && zoom) z = clampPan({ ...zoom, scale: Math.max(fit, Math.min(max, zoom.scale)) }, view, nat);
  if (nat) z = snapToPixels(z, view, nat, dpr);
  const zoomed = z.scale > fit * 1.001;

  // Past what the fit picture can show, the whole image is loaded (and swapped in invisibly).
  const { header, sourceW, requestFull } = pic;
  const coarse = !!header && natU !== null && needsFull(z.scale, dpr, sourceW, natU.w);
  useEffect(() => {
    if (coarse) requestFull();
  }, [coarse, requestFull]);

  const latest = useRef({ z, fit, max, nat, actual, zoomed });
  latest.current = { z, fit, max, nat, actual, zoomed };

  /** A zoom change (not a pan): fit becomes the explicit null. */
  const zoomTo = (next: Zoom) => {
    setZoom(next.scale <= latest.current.fit * 1.001 ? null : next);
  };

  useImperativeHandle(handle, () => ({
    region() {
      const s = latest.current;
      // Only from the real size: a size taken from a preview would crop the wrong pixels.
      if (!header || !s.nat) return null;
      return { region: visibleRect(view, s.nat, s.z), quarter, page };
    },
    act(action) {
      const s = latest.current;
      if (!s.nat) return false;
      const limits = { fit: s.fit, max: s.max };
      const centre = { x: 0, y: 0 };
      switch (action) {
        case "zoomIn":
        case "zoomOut":
          zoomTo(zoomAt(s.z, stepScale(s.z.scale, action === "zoomIn" ? 1 : -1, limits, s.actual), centre, limits, view, s.nat));
          return true;
        case "zoomFit":
          setZoom(null);
          return true;
        case "zoomActual":
          zoomTo(zoomAt(s.z, s.actual, centre, limits, view, s.nat));
          return true;
        default: {
          if (!s.zoomed) return false;
          const dx = action === "panLeft" ? 1 : action === "panRight" ? -1 : 0;
          const dy = action === "panUp" ? 1 : action === "panDown" ? -1 : 0;
          setZoom(panBy(s.z, dx * view.w * PAN_STEP, dy * view.h * PAN_STEP, view, s.nat));
          return true;
        }
      }
    },
  }));

  if (pic.failure) {
    const { text, storeUrl } = thumbFailureText(pic.failure);
    return (
      <div className={below ? "image-view failed below" : "image-view failed"} ref={box} aria-hidden={below || undefined}>
        <ViewerError text={text} storeUrl={storeUrl} />
      </div>
    );
  }

  const cursorOf = (clientX: number, clientY: number) => {
    const r = box.current!.getBoundingClientRect();
    return { x: clientX - r.left - r.width / 2, y: clientY - r.top - r.height / 2 };
  };

  const onWheel = (e: ReactWheelEvent) => {
    if (!nat) return;
    const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? view.h : 1;
    if (wheelIntent(e, zoomed) === "pan") {
      setZoom(panBy(z, -e.deltaX * unit, -e.deltaY * unit, view, nat));
      return;
    }
    const target = wheelScale(z.scale, e.deltaY * unit, actual);
    zoomTo(zoomAt(z, target, cursorOf(e.clientX, e.clientY), { fit, max }, view, nat));
  };
  const onDoubleClick = (e: React.MouseEvent) => {
    if (!nat) return;
    const target = toggleTarget(z.scale, fit, actual, max);
    zoomTo(zoomAt(z, target, cursorOf(e.clientX, e.clientY), { fit, max }, view, nat));
  };
  const onPointerDown = (e: ReactPointerEvent) => {
    downOnBackground.current = e.target === e.currentTarget;
    moved.current = false;
    if (!zoomed || e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { px: e.clientX, py: e.clientY, zx: z.x, zy: z.y };
    setPanning(true);
  };
  const onPointerMove = (e: ReactPointerEvent) => {
    const d = drag.current;
    if (!d || !nat) return;
    if (Math.hypot(e.clientX - d.px, e.clientY - d.py) > 3) moved.current = true;
    setZoom(clampPan({ scale: z.scale, x: d.zx + e.clientX - d.px, y: d.zy + e.clientY - d.py }, view, nat));
  };
  const endDrag = (e: ReactPointerEvent) => {
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    drag.current = null;
    setPanning(false);
  };

  const style = natU && nat && view.w > 0 ? layerStyle(view, natU, quarter, z) : null;
  const checker = nat && view.w > 0 ? checkerBox(view, screenRect(view, nat, z)) : null;
  const pixelated = isPixelated(z.scale, dpr);
  const layers = pic.layers(style, { pixelated, checker, covered: frame !== null && frameShown });
  // The last frame stays on screen while the next one loads (an <img> keeps its picture until then).
  const frameLayer = frame !== null && style && (
    <img
      className={pixelated ? "picture-layer pixelated" : "picture-layer"}
      src={animationFrameUrl(entry.path, entry.modifiedMs, frame)}
      alt=""
      aria-hidden="true"
      draggable={false}
      onLoad={() => setFrameShown(true)}
      onError={() => {
        console.error("animation frame failed to load", entry.path, frame);
        setFrameShown(false);
        onFrameError?.();
      }}
      style={frameShown ? style : { ...style, opacity: 0 }}
    />
  );

  if (below) {
    return (
      <div className="image-view below" ref={box} aria-hidden="true">
        {layers}
      </div>
    );
  }
  return (
    <div
      className={`image-view${zoomed ? " zoomed" : ""}${panning ? " panning" : ""}`}
      ref={box}
      onWheel={onWheel}
      onClick={() => {
        if (isBackgroundClick(downOnBackground.current, moved.current)) (onTextEnd ?? onBackgroundClick)();
        else if (!moved.current) textLayer.current?.clear();
        moved.current = false;
        downOnBackground.current = false;
      }}
      onDoubleClick={onDoubleClick}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
    >
      {layers}
      {frameLayer}
      {/* A playing animation is paused first (its frame then arrives here). */}
      {onTextEnd && nat && header && view.w > 0 && !(header.animated && frame === null) && (
        <TextLayer
          path={entry.path}
          page={page}
          frame={frame}
          quarter={quarter}
          view={view}
          nat={nat}
          z={z}
          handle={textLayer}
          onEnd={onTextEnd}
          onMessage={onMessage}
        />
      )}
      {nat && pic.shown && !onTextEnd && (
        <span className="zoom-readout" aria-label={`Zoom ${zoomPercent(z.scale, dpr)}`}>
          {zoomPercent(z.scale, dpr)}
        </span>
      )}
    </div>
  );
}
