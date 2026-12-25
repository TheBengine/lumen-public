import { useEffect, useRef, useState } from "react";
import { audioPeaks } from "../lib/api";
import type { AudioAnalysis } from "../lib/types";
import { clock, clockMs, MIN_CLIP_S, WAVEFORM_BUCKETS, type Cut, type Trim, type View } from "./audioModel";

/** Waveform columns of [start, end) seconds, as Rust folded them. */
interface Columns {
  start: number;
  end: number;
  peaks: [number, number][];
}

interface Span {
  start: number;
  end: number;
}

interface Props {
  /** The sound; its columns come from `audio_peaks` once the analysis is done. */
  path: string;
  analysis: AudioAnalysis | null;
  /** The waveform so far while the sound is read (buckets of the whole sound, from the start). */
  partial?: [number, number][] | null;
  duration: number;
  time: number;
  /** The part of the sound shown (zoom); the whole sound when left out. */
  view?: View;
  /** The part that is kept (sound editor); outside it is dimmed. */
  range?: Trim;
  /** The parts that are kept (video editor); everything between and around them is dimmed. */
  kept?: readonly Span[];
  /** Removed parts inside `range`, dimmed too. */
  cuts?: Cut[];
  /** A marked part (Shift + drag), shown behind the waveform. */
  selection?: Trim | null;
  /** The fade shape at a time, 0–1: columns are scaled by it and it is drawn as a line. */
  envelope?: (t: number) => number;
  onSeek(time: number): void;
  /** Shift + drag marks a part; a plain click clears it. */
  onSelect?(sel: Trim | null): void;
  /** A trim handle moved; `done` on release (one undo step). */
  onEdge?(edge: "start" | "end", time: number, done: boolean): void;
  /** Ctrl + wheel: zoom by `factor` around `anchor` seconds; the wheel alone scrolls by `by` seconds. */
  onZoom?(factor: number, anchor: number): void;
  onScroll?(by: number): void;
  /** Accessible name, e.g. "Seek". */
  label: string;
  disabled?: boolean;
}

/** Pixel width of one drawn column (CSS px). */
const COLUMN_PX = 2;

/** A value key for the kept spans, so a new array with the same parts does not redraw. */
export const spansKey = (spans: readonly Span[] | undefined) => (spans ? spans.map((s) => `${s.start}:${s.end}`).join(",") : "");

/** Whether `t` lies in one of `spans` (all of it when there are none). */
export const isKept = (t: number, spans: readonly Span[] | undefined) => !spans || spans.some((s) => t >= s.start && t <= s.end);

/**
 * The sound's waveform as a seek bar: the played part in the text colour, the rest muted. Click or
 * drag to seek; Shift + ← → step 5 s and Ctrl + ← → 30 s when focused (plain arrows are the page's).
 * In the editor it also has trim handles and marks a part with Shift + drag.
 *
 * The bars are drawn twice (rest and played colours) only when the sound, the view, the size or the
 * kept parts change; playing only moves the played layer's clip and the playhead.
 */
export default function Waveform(props: Props) {
  const { path, analysis, partial, duration, time, range, kept, cuts, selection, envelope, onSeek, onSelect, onEdge, onZoom, onScroll, label, disabled } = props;
  const view = props.view ?? { start: 0, end: duration };
  const restCanvas = useRef<HTMLCanvasElement>(null);
  const playedCanvas = useRef<HTMLCanvasElement>(null);
  const keptKey = spansKey(kept);
  // Read by the draw effect, which runs again only when `keptKey` (the values) changes.
  const keptNow = useRef(kept);
  keptNow.current = kept;
  const box = useRef<HTMLDivElement>(null);
  const drag = useRef<"seek" | "select" | null>(null);
  const selectFrom = useRef(0);
  const [width, setWidth] = useState(0);
  const [cols, setCols] = useState<Columns | null>(null);

  useEffect(() => {
    const b = box.current;
    if (!b) return;
    const measure = () => setWidth(b.clientWidth);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(b);
    return () => ro.disconnect();
  }, []);

  // Columns for exactly what is shown, folded in Rust from the stored analysis.
  const count = Math.max(1, Math.floor(width / COLUMN_PX));
  const ready = !!analysis;
  useEffect(() => {
    if (!ready || width <= 0 || !(view.end > view.start)) return;
    let live = true;
    const { start, end } = view;
    const id = window.setTimeout(() => {
      audioPeaks(path, start, end, count).then(
        (peaks) => live && setCols({ start, end, peaks }),
        (e) => {
          // The analysis's own buckets still draw the whole sound.
          if (live) console.error("audio_peaks failed", path, e);
        },
      );
    }, 30);
    return () => {
      live = false;
      window.clearTimeout(id);
    };
  }, [ready, path, view.start, view.end, count, width]);

  useEffect(() => {
    const rc = restCanvas.current;
    const pc = playedCanvas.current;
    const b = box.current;
    if (!rc || !pc || !b) return;
    const dpr = window.devicePixelRatio || 1;
    const w = Math.max(1, Math.round(b.clientWidth * dpr));
    const h = Math.max(1, Math.round(b.clientHeight * dpr));
    const css = getComputedStyle(b);
    const played = css.getPropertyValue("--wave-played").trim();
    const rest = css.getPropertyValue("--wave-rest").trim();
    const dim = css.getPropertyValue("--wave-dim").trim();
    const line = css.getPropertyValue("--wave-envelope").trim();
    const span = view.end - view.start;
    const xOf = (t: number) => (span > 0 ? ((t - view.start) / span) * w : 0);
    const mid = h / 2;

    // What to draw: Rust's columns for the view, else the analysis's (or the partial) buckets.
    const source: Columns | null =
      cols && analysis
        ? cols
        : analysis
          ? { start: 0, end: analysis.duration, peaks: analysis.peaks }
          : partial && duration > 0
            ? { start: 0, end: (duration * partial.length) / WAVEFORM_BUCKETS, peaks: partial }
            : null;
    const spans = keptNow.current;
    const isIn = (t: number) =>
      (!range || (t >= range.start && t <= range.end)) && isKept(t, spans) && !(cuts ?? []).some(([a, b]) => t >= a && t < b);
    for (const [c, colour] of [
      [rc, rest],
      [pc, played],
    ] as const) {
      if (c.width !== w || c.height !== h) {
        c.width = w;
        c.height = h;
      }
      const ctx = c.getContext("2d");
      if (!ctx) {
        console.error("waveform: no 2D canvas context");
        return;
      }
      ctx.clearRect(0, 0, w, h);
      if (!source || source.peaks.length === 0) {
        ctx.fillStyle = colour;
        ctx.fillRect(0, mid - dpr / 2, w, dpr);
        continue;
      }
      const n = source.peaks.length;
      const step = (source.end - source.start) / n;
      const colW = span > 0 ? (step / span) * w : w;
      const gap = colW > 2 * dpr ? dpr : 0;
      source.peaks.forEach(([lo, hi], i) => {
        const t = source.start + (i + 0.5) * step;
        const x = xOf(source.start + i * step);
        if (x + colW < 0 || x > w) return;
        const inside = isIn(t);
        const scale = inside && envelope ? envelope(t) : 1;
        ctx.fillStyle = inside ? colour : dim;
        const top = mid - Math.max(hi, 0) * scale * mid * 0.95;
        const bottom = mid - Math.min(lo, 0) * scale * mid * 0.95;
        ctx.fillRect(x, top, Math.max(dpr / 2, colW - gap), Math.max(dpr, bottom - top));
      });
      if (!analysis && partial && duration > 0) {
        // The part not read yet: a flat line.
        const x = xOf(source.end);
        ctx.fillStyle = colour;
        if (x < w) ctx.fillRect(Math.max(0, x), mid - dpr / 2, w - Math.max(0, x), dpr);
      }
      if (envelope && range) {
        ctx.strokeStyle = line;
        ctx.lineWidth = 1.5 * dpr;
        ctx.beginPath();
        const stepPx = COLUMN_PX * dpr;
        let started = false;
        for (let x = Math.max(0, xOf(range.start)); x <= Math.min(w, xOf(range.end)); x += stepPx) {
          const t = view.start + (x / w) * span;
          const y = 1 + (h - 2) * (1 - (isIn(t) ? envelope(t) : 0)) * 0.5;
          if (started) ctx.lineTo(x, y);
          else ctx.moveTo(x, y);
          started = true;
        }
        ctx.stroke();
      }
    }
  }, [analysis, partial, cols, duration, range, keptKey, cuts, envelope, view.start, view.end, width]);

  const timeAt = (clientX: number) => {
    const r = box.current!.getBoundingClientRect();
    const f = Math.max(0, Math.min(1, (clientX - r.left) / Math.max(1, r.width)));
    return view.start + f * (view.end - view.start);
  };
  const pct = (t: number) => `${(((t - view.start) / Math.max(1e-9, view.end - view.start)) * 100).toFixed(3)}%`;
  // The playhead in the view, as a percentage; hidden outside it.
  const at = view.end > view.start ? ((time - view.start) / (view.end - view.start)) * 100 : 0;
  const head = at >= 0 && at <= 100 ? at : null;
  const playedTo = Math.max(0, Math.min(100, at));

  return (
    <div
      ref={box}
      className="waveform"
      role="slider"
      tabIndex={disabled ? -1 : 0}
      aria-label={label}
      aria-disabled={disabled}
      aria-valuemin={0}
      aria-valuemax={Math.round(duration)}
      aria-valuenow={Math.round(time)}
      aria-valuetext={`${clock(time)} of ${clock(duration)}`}
      // A click seeks without taking focus, so the page's keys keep working; Tab still reaches it.
      onMouseDown={(e) => e.preventDefault()}
      onPointerDown={(e) => {
        if (disabled || e.button !== 0 || duration <= 0) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        const t = timeAt(e.clientX);
        if (e.shiftKey && onSelect) {
          drag.current = "select";
          selectFrom.current = t;
          onSelect(null);
          return;
        }
        drag.current = "seek";
        onSelect?.(null);
        onSeek(t);
      }}
      onPointerMove={(e) => {
        if (!drag.current) return;
        const t = timeAt(e.clientX);
        if (drag.current === "seek") onSeek(t);
        else {
          const a = Math.min(selectFrom.current, t);
          const b = Math.max(selectFrom.current, t);
          onSelect?.(b - a >= MIN_CLIP_S ? { start: a, end: b } : null);
        }
      }}
      onPointerUp={() => (drag.current = null)}
      onPointerCancel={() => (drag.current = null)}
      onWheel={(e) => {
        if (disabled || duration <= 0) return;
        // Mice send about 100 per notch, touchpads many small steps.
        const delta = e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
        if (e.ctrlKey && onZoom) onZoom(Math.pow(1.25, delta / 100), timeAt(e.clientX));
        else if (onScroll) {
          const r = box.current!.getBoundingClientRect();
          const d = e.deltaMode === 1 ? (e.deltaX || e.deltaY) * 33 : e.deltaX || e.deltaY;
          onScroll((d / Math.max(1, r.width)) * (view.end - view.start));
        }
      }}
      onKeyDown={(e) => {
        if (disabled || (e.key !== "ArrowLeft" && e.key !== "ArrowRight") || !(e.shiftKey || e.ctrlKey) || e.altKey) return;
        e.preventDefault();
        e.stopPropagation();
        const by = (e.ctrlKey ? 30 : 5) * (e.key === "ArrowRight" ? 1 : -1);
        onSeek(Math.max(0, Math.min(duration, time + by)));
      }}
    >
      {selection && selection.end > selection.start && (
        <div className="wave-selection" style={{ left: pct(Math.max(view.start, selection.start)), right: `calc(100% - ${pct(Math.min(view.end, selection.end))})` }} />
      )}
      <canvas ref={restCanvas} />
      <canvas ref={playedCanvas} className="waveform-played" style={{ clipPath: `inset(0 ${100 - playedTo}% 0 0)` }} />
      {head !== null && <span className="waveform-head" style={{ left: `min(${head}%, calc(100% - 1px))` }} />}
      {range && onEdge && !disabled && (
        <>
          <TrimHandle edge="start" at={range.start} left={pct(range.start)} limit={[0, range.end - MIN_CLIP_S]} onEdge={onEdge} timeAt={timeAt} />
          <TrimHandle edge="end" at={range.end} left={pct(range.end)} limit={[range.start + MIN_CLIP_S, duration]} onEdge={onEdge} timeAt={timeAt} />
        </>
      )}
    </div>
  );
}

interface HandleProps {
  edge: "start" | "end";
  at: number;
  left: string;
  limit: [number, number];
  onEdge(edge: "start" | "end", time: number, done: boolean): void;
  timeAt(clientX: number): number;
}

/** A trim edge: drag it, or focus it and use ← → (10 ms; Shift 100 ms, Ctrl 1 s). */
function TrimHandle({ edge, at, left, limit, onEdge, timeAt }: HandleProps) {
  const dragging = useRef(false);
  const clamp = (t: number) => Math.max(limit[0], Math.min(limit[1], t));
  return (
    <div
      className={`wave-handle ${edge}`}
      style={{ left }}
      role="slider"
      tabIndex={0}
      aria-label={edge === "start" ? "Start of kept part" : "End of kept part"}
      aria-valuemin={Math.floor(limit[0])}
      aria-valuemax={Math.ceil(limit[1])}
      aria-valuenow={Math.round(at)}
      aria-valuetext={clockMs(at)}
      onMouseDown={(e) => e.stopPropagation()}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.stopPropagation();
        e.currentTarget.setPointerCapture(e.pointerId);
        dragging.current = true;
      }}
      onPointerMove={(e) => {
        if (dragging.current) onEdge(edge, clamp(timeAt(e.clientX)), false);
      }}
      onPointerUp={(e) => {
        if (!dragging.current) return;
        dragging.current = false;
        onEdge(edge, clamp(timeAt(e.clientX)), true);
      }}
      onPointerCancel={() => (dragging.current = false)}
      onKeyDown={(e) => {
        if ((e.key !== "ArrowLeft" && e.key !== "ArrowRight") || e.altKey) return;
        e.preventDefault();
        e.stopPropagation();
        const by = (e.ctrlKey ? 1 : e.shiftKey ? 0.1 : 0.01) * (e.key === "ArrowRight" ? 1 : -1);
        onEdge(edge, clamp(at + by), true);
      }}
    />
  );
}
