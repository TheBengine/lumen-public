import { useCallback, useEffect, useRef, useState } from "react";
import type { ProbeChapter } from "../../lib/api";
import { frameUrl } from "../../lib/mediaUrl";
import { formatDuration } from "../../grid/duration";
import type { AB } from "./abRepeat";
import { chapterIndexAt, chapterLabel } from "./chapters";
import { previewStep } from "./time";

/** The pointer rests this long before a frame that isn't loaded yet is asked for. */
const PREVIEW_DEBOUNCE_MS = 180;
/** Half the range thumb: the track starts and ends this far in from the input's edges. */
const THUMB_HALF = 8;

/** Where a time sits on the track, as a CSS length (the thumb's half width is kept free at both ends). */
const at = (t: number, duration: number) => `calc(${THUMB_HALF}px + (100% - ${THUMB_HALF * 2}px) * ${Math.max(0, Math.min(1, t / duration))})`;

interface Props {
  time: number;
  duration: number;
  onSeek(t: number): void;
  chapters: ProbeChapter[];
  ab: AB;
  /** The video file whose frames the preview shows; null for sound. */
  previewPath: string | null;
}

/** The seek slider with chapter ticks, A-B markers and a frame preview on hover. */
export default function SeekBar({ time, duration, onSeek, chapters, ab, previewPath }: Props) {
  const wrap = useRef<HTMLDivElement>(null);
  const [hover, setHover] = useState<{ x: number; t: number } | null>(null);
  const [frame, setFrame] = useState<string | null>(null);
  const loaded = useRef(new Set<string>());
  const failed = useRef(new Set<string>());
  // At most one frame is being fetched: each one is a seek and a decode in Rust that runs to the
  // end even when the page no longer wants it. When it arrives, the newest wanted frame is next.
  const busy = useRef<HTMLImageElement | null>(null);
  const next = useRef<string | null>(null);
  const wanted = useRef<string | null>(null);
  const fetchFrame = useCallback((url: string) => {
    if (busy.current) {
      next.current = url;
      return;
    }
    const img = new Image();
    busy.current = img;
    const done = (ok: boolean) => {
      if (busy.current !== img) return; // the seek bar is gone
      busy.current = null;
      if (ok) {
        loaded.current.add(url);
        if (wanted.current === url) setFrame(url);
      } else {
        console.error("the seek preview frame failed to load", url);
        failed.current.add(url);
      }
      const queued = next.current;
      next.current = null;
      if (queued !== null && !loaded.current.has(queued) && !failed.current.has(queued)) fetchFrame(queued);
    };
    img.onload = () => done(true);
    img.onerror = () => done(false);
    img.src = url;
  }, []);
  useEffect(
    () => () => {
      const img = busy.current;
      busy.current = null;
      next.current = null;
      if (img) img.src = "";
    },
    [],
  );

  const step = previewStep(duration);
  const want = hover && previewPath ? frameUrl(previewPath, Math.round(hover.t / step) * step) : null;
  useEffect(() => {
    wanted.current = want;
    if (!want || failed.current.has(want)) return;
    if (loaded.current.has(want)) {
      setFrame(want);
      return;
    }
    const id = window.setTimeout(() => fetchFrame(want), PREVIEW_DEBOUNCE_MS);
    return () => window.clearTimeout(id);
  }, [want, fetchFrame]);

  const onMove = (e: React.PointerEvent) => {
    const el = wrap.current;
    if (!el || !(duration > 0)) return;
    const r = el.getBoundingClientRect();
    const p = Math.max(0, Math.min(1, (e.clientX - r.left - THUMB_HALF) / Math.max(1, r.width - THUMB_HALF * 2)));
    setHover({ x: e.clientX - r.left, t: p * duration });
  };

  const chapter = hover && chapters.length > 0 ? chapterIndexAt(chapters, hover.t) : -1;
  const width = wrap.current?.clientWidth ?? 0;
  const boxW = previewPath ? 240 : 160;
  const left = hover ? Math.max(0, Math.min(width - boxW, hover.x - boxW / 2)) : 0;

  return (
    <div className="seek-wrap" ref={wrap} onPointerMove={onMove} onPointerLeave={() => setHover(null)}>
      <input
        type="range"
        className="seek"
        aria-label="Seek"
        aria-valuetext={`${formatDuration(time)} of ${formatDuration(duration)}`}
        min={0}
        max={duration}
        step={0.1}
        value={Math.min(time, duration)}
        onChange={(e) => onSeek(Number(e.target.value))}
        onPointerUp={(e) => e.currentTarget.blur()}
      />
      {duration > 0 &&
        chapters.slice(1).map((c, i) => <span key={i} className="seek-tick" style={{ left: at(c.start, duration) }} aria-hidden="true" />)}
      {duration > 0 && ab.a !== null && ab.b !== null && (
        <span className="seek-ab-range" style={{ left: at(ab.a, duration), width: `calc((100% - ${THUMB_HALF * 2}px) * ${(ab.b - ab.a) / duration})` }} aria-hidden="true" />
      )}
      {duration > 0 && ab.a !== null && (
        <span className="seek-ab" style={{ left: at(ab.a, duration) }} aria-hidden="true">
          A
        </span>
      )}
      {duration > 0 && ab.b !== null && (
        <span className="seek-ab" style={{ left: at(ab.b, duration) }} aria-hidden="true">
          B
        </span>
      )}
      {hover && (
        <div className="seek-preview" style={{ left, width: boxW }} aria-hidden="true">
          {previewPath && frame && !failed.current.has(frame) && <img src={frame} alt="" width={240} />}
          <span className="seek-preview-time">{formatDuration(hover.t) || "0:00"}</span>
          {chapter >= 0 && <span className="seek-preview-chapter">{chapterLabel(chapters, chapter)}</span>}
        </div>
      )}
    </div>
  );
}
