import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { audioQueueOrder, cancelAudio, prepareAudio } from "../lib/api";
import type { Entry } from "../lib/types";
import { isAudioPlayable } from "../viewer/imageSource";
import { nextInQueue, nextRepeat, type Repeat } from "./audioModel";

const STORE = "lumen.soundQueue";
/** A next sound that needs a playable copy is prepared after the current one has played this long. */
const PREFETCH_DELAY_MS = 1500;

interface Stored {
  repeat: Repeat;
  shuffle: boolean;
}

function load(): Stored {
  try {
    const raw = window.localStorage.getItem(STORE);
    if (raw) {
      const v = JSON.parse(raw) as Partial<Stored>;
      return { repeat: v.repeat === "all" || v.repeat === "one" ? v.repeat : "off", shuffle: v.shuffle === true };
    }
  } catch (e) {
    console.error("reading the sound queue settings failed", e);
  }
  return { repeat: "off", shuffle: false };
}

function store(v: Stored) {
  try {
    window.localStorage.setItem(STORE, JSON.stringify(v));
  } catch (e) {
    console.error("saving the sound queue settings failed", e);
  }
}

/**
 * The order to follow now: Rust's for these sounds; while a new one is asked for (the list
 * changed), the last one for the same mode if it holds the sound playing; else the listing order.
 */
export function queueOrder(
  order: { of: string[]; mode: string; paths: string[] } | null,
  sounds: string[],
  mode: string,
  current: string | undefined,
): string[] {
  if (!order || order.mode !== mode) return sounds;
  if (order.of === sounds) return order.paths;
  return current !== undefined && order.paths.includes(current) ? order.paths : sounds;
}

const isCancelled = (e: unknown) => !!e && typeof e === "object" && (e as { message?: string }).message === "cancelled";

export interface SoundQueue {
  repeat: Repeat;
  shuffle: boolean;
  cycleRepeat(): Repeat;
  toggleShuffle(): boolean;
  /** What plays after `path` ends: itself (Repeat one, or Repeat folder with one sound), another sound, or nothing. */
  after(path: string): string | null;
  /** The sound after the one shown, when it can be played without a pause (not when it is only online). */
  next: string | null;
  /** The play order around the sound shown, for the loudness of its album; [] when shuffled, null until it is known. */
  order: string[] | null;
}

/** How far around the sound shown its album is looked for. */
const ORDER_AROUND = 60;

/**
 * The folder as a playlist: album by album by disc and track tags (Rust), or shuffled starting with
 * the sound playing; Repeat off / folder / one (remembered per computer). While a sound plays, the
 * next one is prepared when the webview plays it (`copies`) and can't as it is, so it starts without
 * a wait.
 */
export function useSoundQueue(files: Entry[], current: Entry | undefined, copies = true): SoundQueue {
  const [settings, setSettings] = useState<Stored>(load);
  const [seed, setSeed] = useState(() => Math.floor(Math.random() * 2 ** 32));
  const isSound = current?.kind === "audio";
  // The folder's sounds, in listing order (only while a sound is shown).
  const listed = useMemo(() => (isSound ? files.filter((f) => f.kind === "audio").map((f) => f.path) : []), [files, isSound]);
  // The list is rebuilt on every rating or tag change; the order is asked again only when the
  // sounds themselves changed.
  const listedKey = listed.join("\n");
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const sounds = useMemo(() => listed, [listedKey]);
  const [order, setOrder] = useState<{ of: string[]; mode: string; paths: string[] } | null>(null);
  const mode = settings.shuffle ? `shuffle:${seed}` : "folder";
  const playing = useRef<string | undefined>(undefined);
  playing.current = current?.path;
  useEffect(() => {
    if (sounds.length === 0) return;
    let live = true;
    // A shuffle starts with the sound playing, so Repeat off plays every other one after it.
    audioQueueOrder(sounds, settings.shuffle ? "shuffle" : "folder", seed, playing.current ?? null).then(
      (paths) => live && setOrder({ of: sounds, mode, paths }),
      (e) => console.error("audio_queue_order failed", e),
    );
    return () => {
      live = false;
    };
  }, [sounds, settings.shuffle, seed, mode]);
  const playOrder = queueOrder(order, sounds, mode, current?.path);

  const ref = useRef({ playOrder, settings });
  ref.current = { playOrder, settings };
  const after = useCallback((path: string) => {
    const { playOrder: o, settings: s } = ref.current;
    if (s.repeat === "one") return path;
    return nextInQueue(o, path, s.repeat);
  }, []);
  const cycleRepeat = useCallback(() => {
    const next = { ...ref.current.settings, repeat: nextRepeat(ref.current.settings.repeat) };
    setSettings(next);
    store(next);
    return next.repeat;
  }, []);
  const toggleShuffle = useCallback(() => {
    const next = { ...ref.current.settings, shuffle: !ref.current.settings.shuffle };
    if (next.shuffle) setSeed(Math.floor(Math.random() * 2 ** 32));
    setSettings(next);
    store(next);
    return next.shuffle;
  }, []);

  // Prepare the next sound's playable copy while this one plays.
  const shown = useRef<string | undefined>(undefined);
  shown.current = current?.path;
  const nextPath = isSound && current ? after(current.path) : null;
  const nextEntry = useMemo(
    () => (nextPath && nextPath !== current?.path ? files.find((f) => f.path === nextPath) : undefined),
    [files, nextPath, current?.path],
  );
  const prefetch = copies && nextEntry && !nextEntry.online && !isAudioPlayable(nextEntry.ext) ? nextEntry.path : null;
  useEffect(() => {
    if (!prefetch) return;
    let started = false;
    let settled = false;
    const id = window.setTimeout(() => {
      started = true;
      prepareAudio(prefetch).then(
        () => (settled = true),
        (e) => {
          settled = true;
          if (!isCancelled(e)) console.error("preparing the next sound failed", prefetch, e);
        },
      );
    }, PREFETCH_DELAY_MS);
    return () => {
      window.clearTimeout(id);
      // When the player now shows this sound, its own request waits for this copy (Rust joins the
      // two), so it is left running.
      if (started && !settled && shown.current !== prefetch) {
        cancelAudio(prefetch).catch((e) => console.error("cancel_audio failed", prefetch, e));
      }
    };
  }, [prefetch]);

  const known = order !== null && order.of === sounds && order.mode === mode;
  const around = useMemo(() => {
    if (!isSound || !current || !known) return null;
    if (settings.shuffle) return [];
    const at = playOrder.indexOf(current.path);
    return playOrder.slice(Math.max(0, at - ORDER_AROUND), at + ORDER_AROUND + 1);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isSound, known, playOrder, settings.shuffle, current?.path]);
  // A sound that is only online is not fetched before its turn.
  const next = nextPath === current?.path || (nextEntry && !nextEntry.online) ? nextPath : null;

  return { next, order: around, repeat: settings.repeat, shuffle: settings.shuffle, cycleRepeat, toggleShuffle, after };
}
