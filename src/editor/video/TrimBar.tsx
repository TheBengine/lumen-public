import { useEffect, useRef, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from "react";
import { clock, clockMs, endMark, gaps, setPartEdge, startMark, type Trim } from "../videoEdit";

interface Props {
  duration: number;
  time: number;
  /** The kept parts, cleaned (inside the video, sorted, apart). */
  parts: Trim[];
  /** Frames per second when known: handles and marks then sit on frame edges. */
  fps: number | null;
  disabled: boolean;
  onSeek(time: number): void;
  /** A handle moved (while dragging, or by a key). */
  onPartsLive(parts: Trim[]): void;
  /** The move is done: one undo step. */
  onPartsCommit(): void;
  /** Frames along the video (an image URL), drawn under the parts. */
  strip?: string | null;
  /** The lane's width in pixels, when it changes (to choose how many frames the strip has). */
  onLaneWidth?(width: number): void;
}

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));

/**
 * The video's timeline: the kept parts over the whole length, the playhead, and a pair of
 * handles per part. Click or drag the lane to seek; drag a handle (or focus it and press the
 * arrows, one frame, Shift one second) to move that edge, seeing the frame under it.
 */
export default function TrimBar({ duration, time, parts, fps, disabled, onSeek, onPartsLive, onPartsCommit, strip, onLaneWidth }: Props) {
  const lane = useRef<HTMLDivElement>(null);
  const widthRef = useRef(onLaneWidth);
  widthRef.current = onLaneWidth;
  useEffect(() => {
    const el = lane.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => widthRef.current?.(el.clientWidth));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const drag = useRef<{ i: number; edge: "start" | "end"; moved: boolean } | null>(null);
  const seeking = useRef(false);
  const latest = useRef(parts);
  latest.current = parts;
  const frame = fps && fps > 0 ? 1 / fps : 1 / 30;
  const pct = (t: number) => `${duration > 0 ? clamp(t / duration, 0, 1) * 100 : 0}%`;

  const timeAt = (clientX: number) => {
    const r = lane.current?.getBoundingClientRect();
    if (!r || r.width <= 0) return 0;
    return clamp((clientX - r.left) / r.width, 0, 1) * duration;
  };
  // The frame to show for an edge: the first kept one at a start, the last kept one at an end.
  const shownAt = (p: Trim, edge: "start" | "end") => (edge === "start" ? p.start : Math.max(p.start, p.end - frame / 2));

  const moveEdge = (i: number, edge: "start" | "end", t: number) => {
    const snapped = edge === "start" ? startMark(t, fps) : endMark(t, fps, duration);
    const next = setPartEdge(latest.current, i, edge, snapped, duration);
    latest.current = next;
    onPartsLive(next);
    onSeek(shownAt(next[i], edge));
  };

  const laneDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (disabled || e.button !== 0 || duration <= 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    seeking.current = true;
    onSeek(timeAt(e.clientX));
  };
  const laneKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (disabled) return;
    const step = e.shiftKey ? 5 : 1;
    const to =
      e.key === "ArrowLeft" || e.key === "ArrowDown"
        ? time - step
        : e.key === "ArrowRight" || e.key === "ArrowUp"
          ? time + step
          : e.key === "PageUp"
            ? time - 10
            : e.key === "PageDown"
              ? time + 10
              : e.key === "Home"
                ? 0
                : e.key === "End"
                  ? duration
                  : null;
    if (to === null) return;
    e.preventDefault();
    onSeek(clamp(to, 0, duration));
  };

  const handleDown = (e: ReactPointerEvent<HTMLDivElement>, i: number, edge: "start" | "end") => {
    if (disabled || e.button !== 0 || duration <= 0) return;
    e.preventDefault();
    e.currentTarget.focus();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { i, edge, moved: false };
    onSeek(shownAt(latest.current[i], edge));
  };
  const handleMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    d.moved = true;
    moveEdge(d.i, d.edge, timeAt(e.clientX));
  };
  const handleUp = () => {
    const d = drag.current;
    drag.current = null;
    if (d?.moved) onPartsCommit();
  };
  const handleKey = (e: ReactKeyboardEvent<HTMLDivElement>, i: number, edge: "start" | "end") => {
    if (disabled || (e.key !== "ArrowLeft" && e.key !== "ArrowRight")) return;
    e.preventDefault();
    const p = latest.current[i];
    if (!p) return;
    const dir = e.key === "ArrowRight" ? 1 : -1;
    const step = e.shiftKey ? 1 : frame;
    // From the frame edge the handle sits on, one frame (or a second) along.
    moveEdge(i, edge, (edge === "start" ? p.start : p.end - frame / 2) + dir * step + (edge === "start" ? frame / 2 : 0));
    onPartsCommit();
  };

  const several = parts.length > 1;
  const name = (i: number, edge: "start" | "end") =>
    several
      ? `${edge === "start" ? "Start" : "End"} of part ${i + 1}`
      : edge === "start"
        ? "Start of the kept part"
        : "End of the kept part";

  return (
    <div className="trim-bar" data-disabled={disabled || undefined}>
      <div
        ref={lane}
        className="trim-lane"
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-label="Position"
        aria-disabled={disabled}
        aria-valuemin={0}
        aria-valuemax={Math.round(duration)}
        aria-valuenow={Math.round(time)}
        aria-valuetext={`${clock(time)} of ${clock(duration)}`}
        onPointerDown={laneDown}
        onPointerMove={(e) => {
          if (seeking.current) onSeek(timeAt(e.clientX));
        }}
        onPointerUp={() => (seeking.current = false)}
        onPointerCancel={() => (seeking.current = false)}
        onKeyDown={laneKey}
        style={strip ? { backgroundImage: `url("${strip}")` } : undefined}
        data-strip={strip ? "" : undefined}
      >
        {gaps(parts, duration).map((g, i) => (
          <div key={`gap-${i}`} className="trim-gap" style={{ left: pct(g.start), width: `calc(${pct(g.end)} - ${pct(g.start)})` }} />
        ))}
        {parts.map((p, i) => (
          <div key={i} className="trim-part" style={{ left: pct(p.start), width: `calc(${pct(p.end)} - ${pct(p.start)})` }} />
        ))}
        <div className="trim-playhead" style={{ left: pct(time) }} />
      </div>
      {parts.flatMap((p, i) =>
        (["start", "end"] as const).map((edge) => {
          const v = edge === "start" ? p.start : p.end;
          return (
            <div
              key={`${i}-${edge}`}
              className="trim-handle"
              data-edge={edge}
              role="slider"
              tabIndex={disabled ? -1 : 0}
              aria-label={name(i, edge)}
              aria-disabled={disabled}
              aria-valuemin={0}
              aria-valuemax={Math.round(duration * 1000) / 1000}
              aria-valuenow={Math.round(v * 1000) / 1000}
              aria-valuetext={clockMs(v)}
              title={`${name(i, edge)}: ${clockMs(v)}`}
              style={{ left: pct(v) }}
              onPointerDown={(e) => handleDown(e, i, edge)}
              onPointerMove={handleMove}
              onPointerUp={handleUp}
              onPointerCancel={handleUp}
              onKeyDown={(e) => handleKey(e, i, edge)}
            />
          );
        }),
      )}
    </div>
  );
}
