import { useRef, type KeyboardEvent, type PointerEvent } from "react";

interface Props {
  /** Where the divider is, as a fraction of the stage width; left of it is "before". */
  split: number;
  onSplit(split: number): void;
}

const clamp01 = (v: number) => Math.min(1, Math.max(0, v));

/** Before/after split (Y): a draggable divider over the preview, with Before and After labels. */
export default function CompareSplit({ split, onSplit }: Props) {
  const layer = useRef<HTMLDivElement>(null);
  const dragging = useRef<number | null>(null);

  const at = (clientX: number) => {
    const box = layer.current?.getBoundingClientRect();
    if (!box || box.width <= 0) return split;
    return clamp01((clientX - box.left) / box.width);
  };
  const down = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    e.currentTarget.setPointerCapture(e.pointerId);
    dragging.current = e.pointerId;
  };
  const move = (e: PointerEvent<HTMLDivElement>) => {
    if (dragging.current === e.pointerId) onSplit(at(e.clientX));
  };
  const up = (e: PointerEvent<HTMLDivElement>) => {
    if (dragging.current !== e.pointerId) return;
    dragging.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
  };
  const key = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.shiftKey ? 0.1 : 0.02;
    const next =
      e.key === "ArrowLeft" ? split - step : e.key === "ArrowRight" ? split + step : e.key === "Home" ? 0 : e.key === "End" ? 1 : null;
    if (next === null) return;
    // The editor's arrows change the image; here they move the divider.
    e.preventDefault();
    e.stopPropagation();
    onSplit(clamp01(next));
  };

  return (
    <div ref={layer} className="compare-layer">
      <span className="stage-pill compare-before">Before</span>
      <span className="stage-pill compare-after">After</span>
      <div
        className="compare-divider"
        style={{ left: `${split * 100}%` }}
        role="separator"
        aria-orientation="vertical"
        aria-label="Before and after divider"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(split * 100)}
        tabIndex={0}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={up}
        onLostPointerCapture={up}
        onKeyDown={key}
      />
    </div>
  );
}
