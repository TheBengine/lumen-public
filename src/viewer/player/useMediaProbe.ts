// FFmpeg's reading of a media file, shared by the player, the info panel and the movie-mode bar.
import { useEffect, useState } from "react";
import { ffmpegStatus, mediaProbe, type MediaProbe } from "../../lib/api";

export type ProbeState =
  | { state: "loading" }
  | { state: "ready"; probe: MediaProbe }
  /** FFmpeg isn't installed: Windows' own reading (`videoInfo`) is the fallback. */
  | { state: "missing" }
  | { state: "failed" };

let status: Promise<boolean> | null = null;
/** Whether FFmpeg is available (asked once per run; a failed question is asked again next time). */
export function ffmpegAvailable(): Promise<boolean> {
  if (!status) {
    status = ffmpegStatus().then(
      (s) => s.available,
      (e) => {
        console.error("ffmpeg_status failed", e);
        status = null;
        return false;
      },
    );
  }
  return status;
}

const isMissing = (e: unknown) => typeof e === "object" && e !== null && (e as { message?: unknown }).message === "ffmpeg_missing";

const CAPACITY = 20;
const probes = new Map<string, Promise<ProbeState>>();
/** Probes a file once per version; the last `CAPACITY` results are kept. */
export function probeFile(path: string, version: number): Promise<ProbeState> {
  const key = `${version}|${path}`;
  const hit = probes.get(key);
  if (hit) {
    probes.delete(key);
    probes.set(key, hit);
    return hit;
  }
  const p: Promise<ProbeState> = ffmpegAvailable().then((ok) =>
    !ok
      ? { state: "missing" as const }
      : mediaProbe(path).then(
          (probe) => ({ state: "ready" as const, probe }),
          (e) => {
            console.error("media_probe failed", path, e);
            probes.delete(key);
            return isMissing(e) ? { state: "missing" as const } : { state: "failed" as const };
          },
        ),
  );
  probes.set(key, p);
  while (probes.size > CAPACITY) probes.delete(probes.keys().next().value as string);
  return p;
}

/** The probe of `entry` (null: nothing to probe). */
export function useMediaProbe(entry: { path: string; modifiedMs: number } | null): ProbeState {
  const [result, setResult] = useState<{ key: string; value: ProbeState } | null>(null);
  const key = entry ? `${entry.modifiedMs}|${entry.path}` : "";
  useEffect(() => {
    if (!entry) return;
    let live = true;
    probeFile(entry.path, entry.modifiedMs).then((value) => live && setResult({ key, value }));
    return () => {
      live = false;
    };
    // The key covers the entry's path and version.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  return result && result.key === key ? result.value : { state: "loading" };
}
