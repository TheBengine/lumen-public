// Long videos remember where they were left and start there next time.
import { useEffect, useRef, useState, type RefObject } from "react";
import { getPosition, setPosition } from "../../lib/api";
import type { MediaLike } from "./mediaLike";
import { onStart, takeStart } from "../../lib/launchStart";

/** Videos at least this long remember where they were left. */
export const RESUME_MIN_S = 120;

export function useResume(path: string, enabled: boolean, media: RefObject<MediaLike | null>, seekTo: (t: number) => void) {
  const lastPos = useRef({ time: 0, duration: 0 });
  const tried = useRef(false);
  const [resumedAt, setResumedAt] = useState<number | null>(null);
  useEffect(() => {
    if (!enabled) return;
    const save = () => {
      const { time: t, duration: d } = lastPos.current;
      if (!(d >= RESUME_MIN_S)) return;
      setPosition(path, t, d).catch((e) => console.error("set_position failed", path, e));
    };
    const id = window.setInterval(() => {
      if (media.current && !media.current.paused) save();
    }, 5000);
    return () => {
      window.clearInterval(id);
      save();
    };
  }, [path, enabled, media]);
  useEffect(() => {
    if (resumedAt === null) return;
    const id = window.setTimeout(() => setResumedAt(null), 6000);
    return () => window.clearTimeout(id);
  }, [resumedAt]);

  const seekRef = useRef(seekTo);
  seekRef.current = seekTo;
  // The same video is opened again at another time while it is on screen.
  useEffect(() => {
    if (!enabled) return;
    return onStart(() => {
      const m = media.current;
      if (!m || m.readyState < 1) return; // `loaded` takes the time
      const start = takeStart(path);
      if (start === null) return;
      tried.current = true;
      setResumedAt(null);
      seekRef.current(Math.min(start, m.duration || start));
    });
  }, [path, enabled, media]);
  return {
    resumedAt,
    dismiss: () => setResumedAt(null),
    /** Call on `loadedmetadata`: jumps to the time it was opened at, else to the stored position, once. */
    loaded(m: MediaLike) {
      if (!enabled || tried.current) return;
      const start = takeStart(path);
      if (start !== null) {
        tried.current = true;
        seekRef.current(Math.min(start, m.duration || start));
        return;
      }
      if (!(m.duration >= RESUME_MIN_S)) return;
      tried.current = true;
      getPosition(path).then(
        (pos) => {
          if (pos === null || media.current !== m) return;
          seekRef.current(pos);
          setResumedAt(pos);
        },
        (e) => console.error("get_position failed", path, e),
      );
    },
    /** Call on `timeupdate`. */
    track(m: MediaLike) {
      if (m.readyState >= 1) lastPos.current = { time: m.currentTime, duration: m.duration };
    },
  };
}
