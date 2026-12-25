import { useRef, useState, type PointerEvent } from "react";

interface Props {
  /** A line was drawn: its direction in screen pixels. */
  onLine(dx: number, dy: number): void;
}

type Line = { x1: number; y1: number; x2: number; y2: number };

/** Straighten by drawing (L): drag along a line in the picture that should be level or upright. */
export default function LevelTool({ onLine }: Props) {
  const [line, setLine] = useState<Line | null>(null);
  const pointer = useRef<number | null>(null);

  const point = (e: PointerEvent<HTMLDivElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    return [e.clientX - box.left, e.clientY - box.top];
  };
  const down = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || pointer.current !== null) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    pointer.current = e.pointerId;
    const [x, y] = point(e);
    setLine({ x1: x, y1: y, x2: x, y2: y });
  };
  const move = (e: PointerEvent<HTMLDivElement>) => {
    if (pointer.current !== e.pointerId) return;
    const [x, y] = point(e);
    setLine((l) => l && { ...l, x2: x, y2: y });
  };
  const up = (e: PointerEvent<HTMLDivElement>) => {
    if (pointer.current !== e.pointerId) return;
    pointer.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    const [x, y] = point(e);
    const l = line;
    setLine(null);
    if (l && e.type === "pointerup") onLine(x - l.x1, y - l.y1);
  };

  return (
    <div
      className="level-layer"
      onPointerDown={down}
      onPointerMove={move}
      onPointerUp={up}
      onPointerCancel={up}
      onLostPointerCapture={up}
    >
      <span className="stage-pill level-hint" role="status">
        Drag along a line that should be level. Esc cancels.
      </span>
      {line && (
        <svg className="level-line" aria-hidden="true" focusable="false">
          <line x1={line.x1} y1={line.y1} x2={line.x2} y2={line.y2} />
        </svg>
      )}
    </div>
  );
}
