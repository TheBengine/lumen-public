import { useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { dragCrop, drawCrop, overlayLines, type Handle, type Overlay } from "./cropDrag";
import type { PreviewLayout } from "./GlPreview";
import type { Rect } from "./recipe";

interface Props {
  /** The constrained crop, fractions of the oriented size W′×H′. */
  crop: Rect;
  /** Output-pixel aspect (w/h) to keep, or null for free. */
  aspect: number | null;
  /** From GlPreview's onLayout: oriented crop pixels → container CSS pixels. */
  layout: PreviewLayout;
  /** W′×H′ (after rotate) and the straighten angle, for the drag constraints. */
  orientedSize: [number, number];
  straighten: number;
  /** The overlay shown while dragging (O cycles it). */
  overlay?: Overlay;
  /** Show the overlay now, not only while dragging (just picked with O). */
  showOverlay?: boolean;
  /** A fine 1/8 grid instead of the overlay (while straightening). */
  fineGrid?: boolean;
  /** The output size in pixels, shown while dragging. */
  pixelSize?: [number, number] | null;
  onChange(crop: Rect): void;
  /** Once per finished gesture that changed the crop (one undo step). */
  onCommit(): void;
}

const HANDLES: Exclude<Handle, "move">[] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];

interface Drag {
  /** "draw": a new frame from the anchor (fractions of W′×H′). */
  handle: Handle | "draw";
  anchor?: [number, number];
  pointerId: number;
  x: number;
  y: number;
  start: Rect;
  changed: boolean;
}

/**
 * Draggable crop frame overlaid on GlPreview (place both in the same positioned container).
 * The dimming outside the crop is drawn by the preview shader; this draws only the frame.
 */
export default function CropFrame(p: Props) {
  const { crop, aspect, layout, orientedSize, straighten, overlay = "thirds", showOverlay, fineGrid, pixelSize, onChange, onCommit } = p;
  const [wp, hp] = orientedSize;
  const drag = useRef<Drag | null>(null);
  const [dragging, setDragging] = useState(false);
  const keyMoved = useRef(false);

  const begin = (handle: Handle) => (e: PointerEvent<HTMLElement>) => {
    if (e.button !== 0 || drag.current) return;
    e.preventDefault();
    e.stopPropagation();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { handle, pointerId: e.pointerId, x: e.clientX, y: e.clientY, start: crop, changed: false };
    setDragging(true);
  };

  /** A press on the picture outside the frame starts a new frame there. */
  const beginDraw = (e: PointerEvent<HTMLElement>) => {
    if (e.button !== 0 || drag.current || layout.scale <= 0) return;
    const box = e.currentTarget.getBoundingClientRect();
    const ax = (e.clientX - box.left - layout.offsetX) / (layout.scale * wp);
    const ay = (e.clientY - box.top - layout.offsetY) / (layout.scale * hp);
    if (ax < 0 || ax > 1 || ay < 0 || ay > 1) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { handle: "draw", anchor: [ax, ay], pointerId: e.pointerId, x: e.clientX, y: e.clientY, start: crop, changed: false };
    setDragging(true);
  };

  const move = (e: PointerEvent<HTMLElement>) => {
    const d = drag.current;
    if (!d || d.pointerId !== e.pointerId || layout.scale <= 0) return;
    const dx = (e.clientX - d.x) / (layout.scale * wp);
    const dy = (e.clientY - d.y) / (layout.scale * hp);
    if (d.handle === "draw") {
      // A click without a drag leaves the frame alone.
      if (!d.changed && Math.hypot(e.clientX - d.x, e.clientY - d.y) < 4) return;
      d.changed = true;
      onChange(drawCrop(d.anchor![0], d.anchor![1], dx, dy, aspect, wp, hp, straighten));
      return;
    }
    d.changed = true;
    onChange(dragCrop(d.start, d.handle, dx, dy, aspect, wp, hp, straighten));
  };

  const end = (e: PointerEvent<HTMLElement>) => {
    const d = drag.current;
    if (!d || d.pointerId !== e.pointerId) return;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    drag.current = null;
    setDragging(false);
    if (d.changed) onCommit();
  };

  // Keyboard: arrows move the frame 1 % (Shift 10 %), Alt+arrows move its bottom-right corner
  // (resize); committed when the key is released.
  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    const step = e.shiftKey ? 0.1 : 0.01;
    const dir: Record<string, [number, number]> = {
      ArrowLeft: [-step, 0],
      ArrowRight: [step, 0],
      ArrowUp: [0, -step],
      ArrowDown: [0, step],
    };
    const v = dir[e.key];
    if (!v || drag.current) return;
    e.preventDefault();
    e.stopPropagation();
    keyMoved.current = true;
    onChange(dragCrop(crop, e.altKey ? "se" : "move", v[0], v[1], aspect, wp, hp, straighten));
  };
  const onKeyUp = () => {
    if (!keyMoved.current) return;
    keyMoved.current = false;
    onCommit();
  };

  const left = layout.offsetX + crop.x * wp * layout.scale;
  const top = layout.offsetY + crop.y * hp * layout.scale;
  const width = crop.w * wp * layout.scale;
  const height = crop.h * hp * layout.scale;
  const handlers = { onPointerMove: move, onPointerUp: end, onPointerCancel: end, onLostPointerCapture: end };
  const lines = fineGrid ? overlayLines("fine") : dragging || showOverlay ? overlayLines(overlay) : [];

  return (
    <div className="crop-layer">
      <div className="crop-draw" aria-hidden="true" onPointerDown={beginDraw} {...handlers} />
      <div
        className={dragging ? "crop-frame dragging" : "crop-frame"}
        style={{ left, top, width, height }}
        role="group"
        aria-label="Crop frame"
      >
        <div
          className="crop-move"
          tabIndex={0}
          aria-label="Crop frame: arrow keys move it, Alt+arrow keys resize it"
          onPointerDown={begin("move")}
          onKeyDown={onKeyDown}
          onKeyUp={onKeyUp}
          {...handlers}
        />
        {lines.length > 0 && (
          <svg className="crop-overlay" viewBox="0 0 1 1" preserveAspectRatio="none" aria-hidden="true" focusable="false">
            {lines.map(([x1, y1, x2, y2], i) => (
              <line key={i} x1={x1} y1={y1} x2={x2} y2={y2} vectorEffect="non-scaling-stroke" />
            ))}
          </svg>
        )}
        {dragging && pixelSize && (
          <span className="crop-size" aria-hidden="true">
            {pixelSize[0]} × {pixelSize[1]} px
          </span>
        )}
        {HANDLES.map((h) => (
          <div
            key={h}
            className={`crop-handle crop-handle-${h}`}
            aria-hidden="true"
            onPointerDown={begin(h)}
            {...handlers}
          />
        ))}
      </div>
    </div>
  );
}
