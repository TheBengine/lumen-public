// Media keys and the Windows media overlay: play, pause, previous / next file, seeking.
import { useEffect, useRef } from "react";

interface Args {
  title: string;
  media: HTMLMediaElement | null;
  time: number;
  duration: number;
  rate: number;
  playing: boolean;
  onPrev?(): void;
  onNext?(): void;
  seekBy(seconds: number): void;
  seekTo(seconds: number): void;
  toggle(play: boolean): void;
}

export function useMediaSession({ title, media, time, duration, rate, playing, onPrev, onNext, seekBy, seekTo, toggle }: Args) {
  const latest = useRef({ onPrev, onNext, seekBy, seekTo, toggle });
  latest.current = { onPrev, onNext, seekBy, seekTo, toggle };
  const session = typeof navigator !== "undefined" ? navigator.mediaSession : undefined;

  useEffect(() => {
    if (!session || !media) return;
    session.metadata = new MediaMetadata({ title });
    const handlers: [MediaSessionAction, MediaSessionActionHandler][] = [
      ["play", () => latest.current.toggle(true)],
      ["pause", () => latest.current.toggle(false)],
      ["previoustrack", () => latest.current.onPrev?.()],
      ["nexttrack", () => latest.current.onNext?.()],
      ["seekbackward", (d) => latest.current.seekBy(-(d.seekOffset ?? 10))],
      ["seekforward", (d) => latest.current.seekBy(d.seekOffset ?? 10)],
      ["seekto", (d) => d.seekTime !== undefined && latest.current.seekTo(d.seekTime)],
    ];
    const set = (action: MediaSessionAction, h: MediaSessionActionHandler | null) => {
      try {
        session.setActionHandler(action, h);
      } catch (e) {
        // An action this webview doesn't know: its key simply does nothing.
        console.error("media session action not supported", action, e);
      }
    };
    for (const [a, h] of handlers) set(a, h);
    return () => {
      for (const [a] of handlers) set(a, null);
      session.metadata = null;
    };
  }, [session, media, title]);

  useEffect(() => {
    if (session && media) session.playbackState = playing ? "playing" : "paused";
  }, [session, media, playing]);

  // The position the overlay shows (updated about once a second).
  const second = Math.floor(time);
  useEffect(() => {
    if (!session || !media || !(duration > 0) || !Number.isFinite(duration)) return;
    try {
      session.setPositionState({ duration, playbackRate: rate > 0 ? rate : 1, position: Math.max(0, Math.min(duration, media.currentTime)) });
    } catch (e) {
      console.error("media session position failed", e);
    }
  }, [session, media, second, duration, rate]);
}
