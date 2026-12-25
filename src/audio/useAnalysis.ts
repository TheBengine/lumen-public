import { useEffect, useState } from "react";
import { analyzeAudio, cancelAnalysis, onAudioAnalysisProgress } from "../lib/api";
import type { AudioAnalysis } from "../lib/types";

export interface AnalysisState {
  analysis: AudioAnalysis | null;
  /** The waveform read so far (whole-sound buckets from the start), until the analysis is done. */
  partial: [number, number][] | null;
  percent: number;
  failed: boolean;
}

const START: AnalysisState = { analysis: null, partial: null, percent: 0, failed: false };

/**
 * The analysis of `path` (waveform, loudness), drawn as it is read. Leaving before it is done tells
 * Rust, which stops reading unless another view (the editor) asks for the same sound within a moment.
 */
export function useAnalysis(path: string): AnalysisState {
  const [state, setState] = useState<AnalysisState & { path: string }>({ ...START, path });
  useEffect(() => {
    let live = true;
    let done = false;
    let unlisten: (() => void) | undefined;
    setState({ ...START, path });
    onAudioAnalysisProgress((e) => {
      if (!live || done || e.path !== path) return;
      setState((s) => (s.path !== path || s.analysis ? s : { ...s, percent: e.percent, partial: e.peaks ?? s.partial }));
    }).then(
      (u) => (live ? (unlisten = u) : u()),
      (e) => console.error("audio analysis progress listener failed", e),
    );
    analyzeAudio(path).then(
      (analysis) => {
        done = true;
        if (live) setState({ analysis, partial: null, percent: 100, failed: false, path });
      },
      (e) => {
        done = true;
        if (!live) return;
        console.error("analyze_audio failed", path, e);
        setState((s) => ({ ...s, failed: true }));
      },
    );
    return () => {
      live = false;
      unlisten?.();
      if (!done) cancelAnalysis(path).catch((e) => console.error("cancel_analysis failed", path, e));
    };
  }, [path]);
  return state.path === path ? state : START;
}
