import { useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { keepFocus } from "./EditPanel";
import { addPoint, CHANNELS, IDENTITY, movePoint, pointsOf, removePoint, spline, withChannel, type Channel, type Curves, type Point } from "./curve";

/** viewBox side: points are drawn in 0..S with y up. */
const S = 256;
/** Visible point radius and hit radius, in viewBox units (the plot is about as wide in CSS px). */
const DOT = 4;
const HIT = 14;
const SAMPLES = 64;

const NAMES: Record<Channel, string> = { rgb: "RGB", r: "Red", g: "Green", b: "Blue" };

interface Props {
  curve: Curves;
  /** A drag or key step in progress (not yet an undo step). */
  onLive(curve: Curves): void;
  /** Ends a gesture (one undo step). */
  onCommit(): void;
  /** Live change and commit in one (adding or removing a point, reset). */
  onChange(curve: Curves): void;
  /**
   * The image cannot be edited (still loading, failed, no WebGL): the curve is shown but takes no
   * pointer or key input. The panel's `<fieldset disabled>` reaches only form controls, not the plot.
   */
  disabled?: boolean;
}

const toView = ([x, y]: Point): [number, number] => [x * S, (1 - y) * S];

/** SVG path of a channel's curve: 64 samples (drawing only; the pixels are curved in GLSL and Rust). */
export function curvePath(points: Point[]): string {
  const f = spline(points);
  let d = "";
  for (let i = 0; i <= SAMPLES; i++) {
    const x = i / SAMPLES;
    const [vx, vy] = toView([x, f(x)]);
    d += `${i === 0 ? "M" : "L"}${vx.toFixed(1)} ${vy.toFixed(1)}`;
  }
  return d;
}

/**
 * Tone curve editor: channel chips, a square plot where a press on the line adds a point and
 * drags it, points dragged with the pointer or moved with the arrow keys (Shift: 5×), Delete or
 * a double-click removes one. The ends move only up and down.
 */
export default function CurveEditor({ curve, onLive, onCommit, onChange, disabled = false }: Props) {
  const [channel, setChannel] = useState<Channel>("rgb");
  const svg = useRef<SVGSVGElement>(null);
  const drag = useRef<{ index: number; pointer: number; moved: boolean } | null>(null);
  const keyMoved = useRef(false);
  const points = pointsOf(curve, channel);

  const at = (e: PointerEvent): Point | null => {
    const box = svg.current?.getBoundingClientRect();
    if (!box || box.width <= 0 || box.height <= 0) return null;
    return [(e.clientX - box.left) / box.width, 1 - (e.clientY - box.top) / box.height];
  };
  const set = (pts: Point[], live: boolean) => (live ? onLive : onChange)(withChannel(curve, channel, pts));

  const downOnPoint = (index: number) => (e: PointerEvent<SVGCircleElement>) => {
    if (disabled || e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    svg.current?.setPointerCapture(e.pointerId);
    drag.current = { index, pointer: e.pointerId, moved: false };
  };
  const downOnPlot = (e: PointerEvent<SVGSVGElement>) => {
    if (disabled || e.button !== 0 || drag.current) return;
    const p = at(e);
    if (!p) return;
    const added = addPoint(points, p[0], p[1]);
    if (!added) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { index: added.index, pointer: e.pointerId, moved: true };
    set(added.points, true);
  };
  const move = (e: PointerEvent<SVGSVGElement>) => {
    const d = drag.current;
    if (!d || d.pointer !== e.pointerId) return;
    const p = at(e);
    if (!p) return;
    d.moved = true;
    set(movePoint(points, d.index, p[0], p[1]), true);
  };
  const up = (e: PointerEvent<SVGSVGElement>) => {
    const d = drag.current;
    if (!d || d.pointer !== e.pointerId) return;
    drag.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    if (d.moved) onCommit();
  };

  const key = (index: number) => (e: KeyboardEvent<SVGCircleElement>) => {
    if (disabled) return;
    const step = e.shiftKey ? 0.05 : 0.01;
    const [x, y] = points[index];
    const next: Record<string, Point> = {
      ArrowLeft: [x - step, y],
      ArrowRight: [x + step, y],
      ArrowUp: [x, y + step],
      ArrowDown: [x, y - step],
    };
    if (e.key === "Delete" || e.key === "Backspace") {
      e.preventDefault();
      e.stopPropagation();
      if (index > 0 && index < points.length - 1) set(removePoint(points, index), false);
      return;
    }
    const to = next[e.key];
    if (!to) return;
    // The editor's arrows change the image; on a point they move it.
    e.preventDefault();
    e.stopPropagation();
    keyMoved.current = true;
    set(movePoint(points, index, to[0], to[1]), true);
  };
  const keyUp = () => {
    if (!keyMoved.current) return;
    keyMoved.current = false;
    onCommit();
  };

  const edited = points !== IDENTITY;
  return (
    <div className="curve-editor">
      <div className="chips" role="group" aria-label="Curve channel">
        {CHANNELS.map((c) => (
          <button key={c} type="button" className="chip" aria-pressed={channel === c} onClick={() => setChannel(c)} {...keepFocus}>
            {NAMES[c]}
          </button>
        ))}
        <button type="button" className="chip" disabled={disabled || !edited} onClick={() => onChange(withChannel(curve, channel, []))} {...keepFocus}>
          Reset
        </button>
      </div>
      <svg
        ref={svg}
        className={disabled ? "curve-plot is-disabled" : "curve-plot"}
        viewBox={`0 0 ${S} ${S}`}
        role="group"
        aria-label={disabled ? `${NAMES[channel]} curve` : `${NAMES[channel]} curve: press on the plot to add a point`}
        aria-disabled={disabled || undefined}
        onPointerDown={downOnPlot}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={up}
        onLostPointerCapture={up}
      >
        {[0.25, 0.5, 0.75].map((t) => (
          <g key={t} className="curve-grid">
            <line x1={t * S} y1={0} x2={t * S} y2={S} />
            <line x1={0} y1={t * S} x2={S} y2={t * S} />
          </g>
        ))}
        <line className="curve-diagonal" x1={0} y1={S} x2={S} y2={0} />
        <path className="curve-line" d={curvePath(points)} />
        {points.map((p, i) => {
          const [cx, cy] = toView(p);
          const end = i === 0 || i === points.length - 1;
          return (
            <g key={i}>
              <circle
                className="curve-hit"
                cx={cx}
                cy={cy}
                r={HIT}
                tabIndex={disabled ? undefined : 0}
                role="button"
                aria-disabled={disabled || undefined}
                aria-label={`Point ${i + 1}: in ${Math.round(p[0] * 100)}, out ${Math.round(p[1] * 100)}${end ? "" : " (Delete removes it)"}`}
                onPointerDown={downOnPoint(i)}
                onDoubleClick={() => !disabled && !end && set(removePoint(points, i), false)}
                onKeyDown={key(i)}
                onKeyUp={keyUp}
              />
              <circle className="curve-dot" cx={cx} cy={cy} r={DOT} />
            </g>
          );
        })}
      </svg>
    </div>
  );
}
