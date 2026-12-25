// A sound whose file Lumen rewrites (its tags) is let go of by the player for the write and then
// goes on from the same moment: the webview never streams a file half written (a bigger tag can
// move the sound data, so old offsets would point at the wrong bytes), and the sound never starts
// over because its file version changed. A file changed by another program is reloaded the same way.
import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { cancelAudio, prepareAudio } from "../../lib/api";
import type { Source } from "./usePlayableSource";

/** Lets go of the file; the returned function takes the sound up again (`version`: the file's new `modifiedMs`). */
export type Holder = () => (version?: number) => void;

const holders = new Map<string, Holder>();

/** The player showing `path` answers `holdSound(path)`; call the result when it goes away. */
export function registerSoundHolder(path: string, holder: Holder): () => void {
  holders.set(path, holder);
  return () => {
    if (holders.get(path) === holder) holders.delete(path);
  };
}

/**
 * Call before rewriting `path`: the player showing it (if any) stops reading the file until the
 * returned function is called with the file's new version (or nothing when the write failed).
 */
export function holdSound(path: string): (version?: number) => void {
  const holder = holders.get(path);
  if (!holder) return () => {};
  const takeUp = holder();
  let done = false;
  return (version) => {
    if (done) return;
    done = true;
    takeUp(version);
  };
}

/** Where a let-go sound was, to go on from there. */
export interface Spot {
  time: number;
  playing: boolean;
  rate: number;
}

/** The media-element parts that letting go and taking up touch. */
export interface Holdable {
  readonly paused: boolean;
  playbackRate: number;
  pause(): void;
  load(): void;
  removeAttribute(name: string): void;
}

/** Stops `m` reading its file (pause, drop the source, abort its requests) and says where it was. */
export function letGo(m: Holdable, time: number): Spot {
  const spot = { time, playing: !m.paused, rate: m.playbackRate };
  m.pause();
  m.removeAttribute("src");
  m.load();
  return spot;
}

/** On `loadedmetadata` of the source loaded again: back to the same moment, speed and play state. */
export function takeUp(m: Holdable, spot: Spot, seekTo: (t: number) => void) {
  // Loading resets the speed to 1.
  m.playbackRate = spot.rate;
  seekTo(spot.time);
  // Also clears autoplay, so a paused sound stays paused.
  if (!spot.playing) m.pause();
}

interface Options {
  path: string;
  /** Sounds only; videos are not rewritten in place. */
  enabled: boolean;
  /** The entry's `modifiedMs`. */
  modifiedMs: number;
  source: Source;
  media: RefObject<(Holdable & { currentTime: number }) | null>;
  /** Where the sound is heading (a waiting seek counts). */
  now(): number;
  seekTo(t: number): void;
  onFailed(): void;
}

/**
 * The version the player loads (for its URL), whether it has let go of the file, and the
 * `loadedmetadata` step that takes it up again. Media events from letting go until the source is
 * loaded again are not the user's doing (pause, time 0, no length): `holding.current` says to
 * ignore them.
 */
export function useSoundHold({ path, enabled, modifiedMs, source, media, now, seekTo, onFailed }: Options) {
  const [version, setVersion] = useState(modifiedMs);
  const [held, setHeld] = useState(false);
  const holding = useRef(false);
  /** Between letting go and asking for the source again. */
  const busy = useRef(false);
  const spot = useRef<Spot | null>(null);
  const live = useRef(true);
  const preparing = useRef(false);
  const latest = useRef({ source, now, seekTo, onFailed, modifiedMs });
  latest.current = { source, now, seekTo, onFailed, modifiedMs };

  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
      // A copy being made again for a changed file is not needed any more.
      if (preparing.current) cancelAudio(path).catch((e) => console.error("cancelling the copy failed", path, e));
    };
  }, [path]);

  const hold = useCallback((): ((v?: number) => void) => {
    const m = media.current;
    if (!m || busy.current || latest.current.source === "converting") return () => {};
    busy.current = holding.current = true;
    spot.current = letGo(m, latest.current.now());
    setHeld(true);
    return (v) => {
      const resume = () => {
        if (!live.current) return;
        busy.current = false;
        // Without the write's answer: the version the listing has now.
        setVersion(v ?? latest.current.modifiedMs);
        setHeld(false);
      };
      if (latest.current.source !== "converted") return resume();
      // The copy followed a tag rewrite (this resolves at once); a file changed elsewhere gets a new one.
      preparing.current = true;
      prepareAudio(path).then(
        () => {
          preparing.current = false;
          resume();
        },
        (e) => {
          preparing.current = false;
          if (!live.current) return;
          console.error("preparing the playable copy again failed", path, e);
          busy.current = holding.current = false;
          spot.current = null;
          latest.current.onFailed();
        },
      );
    };
  }, [media, path]);

  useEffect(() => (enabled ? registerSoundHolder(path, hold) : undefined), [enabled, path, hold]);

  // The listing reports a new version. After a tag save that version is loaded already (or will
  // be, when the write answers), so nothing happens; a file another program changed is loaded
  // again from the same moment.
  const seen = useRef(modifiedMs);
  useEffect(() => {
    if (seen.current === modifiedMs) return;
    seen.current = modifiedMs;
    if (!enabled || busy.current || modifiedMs === version) return;
    if (source === "converting") return setVersion(modifiedMs);
    hold()(modifiedMs);
  }, [enabled, modifiedMs, version, source, hold]);

  return {
    version,
    held,
    holding,
    /** Call on `loadedmetadata`. */
    loaded(m: Holdable) {
      const s = spot.current;
      if (!s) return;
      spot.current = null;
      holding.current = false;
      takeUp(m, s, latest.current.seekTo);
    },
  };
}
