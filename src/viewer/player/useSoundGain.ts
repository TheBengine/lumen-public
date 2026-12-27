// Even loudness: the gain Rust finds for a sound (`sound_gain`), and how long playing waits for it.
import { useEffect, useRef, useState } from "react";
import { soundGain } from "../../lib/api";

/** A sound starts without its gain when measuring takes longer than this. */
export const GAIN_WAIT_MS = 900;

interface Args {
  path: string | null;
  /** The play order around it when albums play in order; [] when shuffled; null while it isn't known. */
  order: string[] | null;
  what: "now" | "next";
  on: boolean;
  /** The gain it was queued with. */
  known?: number | null;
}

/**
 * `gain`: dB, 0 with even loudness off, null until it is known. `waiting`: hold the start back for it.
 */
export function useSoundGain({ path, order, what, on, known = null }: Args): { gain: number | null; waiting: boolean } {
  const [found, setFound] = useState<{ path: string | null; gain: number | null }>({ path, gain: known });
  const [late, setLate] = useState(false);
  const orderKey = order?.join("\n");
  const latest = useRef(order);
  latest.current = order;
  useEffect(() => {
    if (!on || path === null || orderKey === undefined) return;
    let live = true;
    soundGain(path, latest.current ?? [], what).then(
      // Null: a newer question took over.
      (gain) => live && gain !== null && setFound({ path, gain }),
      (e) => {
        console.error("sound_gain failed", path, e);
        if (live) setFound({ path, gain: 0 });
      },
    );
    return () => {
      live = false;
    };
  }, [path, orderKey, what, on]);
  const gain = !on ? 0 : found.path === path ? found.gain : null;
  const missing = gain === null;
  useEffect(() => {
    if (!missing) return;
    const id = window.setTimeout(() => setLate(true), GAIN_WAIT_MS);
    return () => window.clearTimeout(id);
  }, [missing]);
  return { gain, waiting: missing && !late };
}
