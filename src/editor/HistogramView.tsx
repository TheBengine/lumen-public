import { useEffect, useMemo, useRef, useState } from "react";
import { editHistogram } from "../lib/api";
import type { Histogram } from "../lib/types";
import { keepFocus } from "./EditPanel";
import type { Recipe } from "./recipe";

const H = 48;

/**
 * The histogram of `path` edited by `recipe`, computed in Rust on a 512 px proxy. One request at
 * a time: changes during a request are coalesced into one more request when it returns.
 */
export function useHistogram(path: string | undefined, recipe: Recipe, enabled: boolean): Histogram | null {
  const [hist, setHist] = useState<{ path: string; hist: Histogram } | null>(null);
  const want = useRef<{ path: string; recipe: Recipe } | null>(null);
  const busy = useRef(false);
  const live = useRef(true);
  useEffect(() => {
    live.current = true; // also after React's development double mount
    return () => {
      live.current = false;
    };
  }, []);

  // No settle timer: a drag changes the recipe every frame, so a timer restarted on each change
  // never fired until the pointer rested and the histogram stood still during the drag. One
  // request in flight and the latest change waiting keeps it as fast as Rust answers.
  useEffect(() => {
    if (!enabled || path === undefined) return;
    want.current = { path, recipe };
    const pump = () => {
      const job = want.current;
      if (busy.current || !job) return;
      want.current = null;
      busy.current = true;
      editHistogram(job.path, job.recipe)
        .then(
          (h) => {
            if (live.current) setHist({ path: job.path, hist: h });
          },
          (e: unknown) => console.error("lumen: edit_histogram failed", e),
        )
        .finally(() => {
          busy.current = false;
          if (live.current) pump();
        });
    };
    pump();
  }, [path, recipe, enabled]);

  return hist && hist.path === path ? hist.hist : null;
}

/** SVG path of 256 bins in a 256 × H box: square-root heights, scaled to the tallest inner bin. */
export function histogramPath(bins: number[]): string {
  if (bins.length !== 256) return "";
  // The end bins often hold a spike (clipped pixels); they are shown, but do not set the scale.
  let max = 0;
  for (let i = 1; i < 255; i++) max = Math.max(max, bins[i]);
  if (max === 0) max = Math.max(bins[0], bins[255], 1);
  const top = Math.sqrt(max);
  let d = `M0 ${H}`;
  for (let i = 0; i < 256; i++) {
    const y = H - Math.min(1, Math.sqrt(bins[i]) / top) * H;
    d += `L${i} ${Math.round(y * 10) / 10}L${i + 1} ${Math.round(y * 10) / 10}`;
  }
  return `${d}L256 ${H}Z`;
}

/** "0.4 %" for a share of the pixels, or null below 0.05 %. */
export function clippedShare(n: number, total: number): string | null {
  if (total <= 0 || n / total < 0.0005) return null;
  const pct = (100 * n) / total;
  return `${pct < 10 ? pct.toFixed(1) : Math.round(pct)} %`;
}

interface Props {
  histogram: Histogram | null;
  clip: boolean;
  onClip(): void;
  disabled?: boolean;
}

/** Luma histogram with the share of clipped pixels and the clipping-warning toggle (J). */
export default function HistogramView({ histogram: h, clip, onClip, disabled }: Props) {
  // Rebuilt only when the histogram changes, not on every render of the editor.
  const plot = useMemo(() => (h ? histogramPath(h.l) : ""), [h]);
  const high = h ? clippedShare(h.clippedHigh, h.total) : null;
  const low = h ? clippedShare(h.clippedLow, h.total) : null;
  return (
    <section className="panel-section histogram">
      <div className="panel-section-head">
        <h2>Histogram</h2>
        <button
          type="button"
          className="chip section-action"
          aria-pressed={clip}
          disabled={disabled}
          title="Show clipping on the picture (J)"
          onClick={onClip}
          {...keepFocus}
        >
          Clipping
        </button>
      </div>
      <svg className="histogram-plot" viewBox={`0 0 256 ${H}`} preserveAspectRatio="none" role="img" aria-label="Brightness histogram">
        {h && <path d={plot} />}
      </svg>
      <p className="histogram-note">
        {!h ? (
          " "
        ) : low || high ? (
          <>
            {low && <span>Shadows clipped {low}</span>}
            {low && high && " · "}
            {high && <span>Highlights clipped {high}</span>}
          </>
        ) : (
          "No clipping"
        )}
      </p>
    </section>
  );
}
