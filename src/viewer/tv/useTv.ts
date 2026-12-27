// The film on a television: while it plays there, the player's own controls steer the television.
import { useEffect, useRef, useState } from "react";
import { onTvStatus, tvOrder, tvPlay, type Tv, type TvOrder, type TvStatus, type TvSubtitles } from "./tvApi";

/** The player here, which waits while the television plays. */
export interface LocalPlayer {
  now(): number;
  pause(): void;
  /** The television is done: go on from here. */
  back(time: number): void;
  /** The chosen sound track's place among the film's sound tracks. */
  audio(): number;
  subtitles(): TvSubtitles | null;
}

export interface RemoteVolume {
  volume: number;
  set(v: number): void;
}

export function useTv(path: string, local: LocalPlayer) {
  const localRef = useRef(local);
  localRef.current = local;
  const [status, setStatus] = useState<TvStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const session = useRef<number | null>(null);
  /** Counts what was asked for: an answer to anything but the newest is not wanted any more. */
  const asked = useRef(0);
  /** News that came before the session's number did. */
  const early = useRef<TvStatus | null>(null);

  const give = (id: number, order: TvOrder) => tvOrder(id, order).catch((e) => console.error("tv_order failed", order, e));

  const take = (s: TvStatus) => {
    if (s.session !== session.current) return;
    if (s.state !== "ended" && s.state !== "failed") return setStatus(s);
    session.current = null;
    setStatus(null);
    if (s.state === "failed") setError(s.error ?? "The TV could not play the film");
    localRef.current.back(s.time);
  };

  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;
    onTvStatus((s) => {
      if (!live) return;
      if (session.current === null) early.current = s;
      else take(s);
    }).then(
      (u) => (live ? (unlisten = u) : u()),
      (e) => console.error("tv-status listener failed", e),
    );
    return () => {
      live = false;
      unlisten?.();
      asked.current++;
      // Leaving the film ends it on the television too.
      if (session.current !== null) void give(session.current, { do: "stop" });
      session.current = null;
      setStatus(null);
    };
    // `take` only reads refs.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path]);

  const start = async (tv: Tv) => {
    const mine = ++asked.current;
    const l = localRef.current;
    const at = l.now();
    l.pause();
    setError(null);
    setStatus({ session: 0, tv: tv.name, state: "loading", time: at, volume: null, converting: false, withoutSubtitles: false, error: null });
    try {
      const id = await tvPlay(tv.id, path, at, l.audio(), l.subtitles());
      if (mine !== asked.current) return void give(id, { do: "stop" });
      session.current = id;
      if (early.current) take(early.current);
    } catch (e) {
      console.error("tv_play failed", tv, e);
      if (mine !== asked.current) return;
      setStatus(null);
      setError("The TV could not be reached");
    }
  };

  const order = (o: TvOrder, meanwhile: Partial<TvStatus> = {}) => {
    if (session.current === null) return;
    void give(session.current, o);
    setStatus((s) => s && { ...s, ...meanwhile });
  };
  const stop = () => {
    if (session.current !== null) return order({ do: "stop" });
    // Not begun yet.
    asked.current++;
    setStatus(null);
  };
  const volume: RemoteVolume | null = status && { volume: status.volume ?? 1, set: (v) => order({ do: "volume", to: v }, { volume: v }) };

  return {
    status,
    error,
    start,
    stop,
    toggle: () => order({ do: status?.state === "paused" ? "play" : "pause" }),
    seek: (t: number) => order({ do: "seek", to: t }, { time: t }),
    volume,
  };
}

export type TvControl = ReturnType<typeof useTv>;
