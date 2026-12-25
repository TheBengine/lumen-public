// Scrubbing a video by moving the pointer across its grid tile. Rust makes one sheet of frames
// per video (src-tauri/src/hover_strip.rs) and keeps it on disk; this only decides when to ask
// for it and which cell to show. One tile at a time: the one under the pointer.
import { invoke } from "@tauri-apps/api/core";
import { hoverStripUrl } from "../lib/mediaUrl";

/** The pointer rests this long on a tile before its strip is asked for (a pass over it asks nothing). */
export const HOVER_DWELL_MS = 120;
/** A strip still being made after this long shows the "Loading" note. */
export const HOVER_NOTE_MS = 400;
/** Shorter videos keep their poster (MIN_SECONDS in hover_strip.rs). */
export const HOVER_MIN_MS = 2000;
/** Decoded strips kept for hovering back and forth (about 3.7 MB each as pixels). */
const KEPT_STRIPS = 6;

/** Mirrors `StripReply` in src-tauri/src/hover_strip.rs. */
export type StripReply =
  | { state: "ready"; frames: number; columns: number; modifiedMs: number; size: number }
  | { state: "none" }
  | { state: "cancelled" };

/** The file version a strip belongs to (the listing's entry). */
export interface StripKey {
  path: string;
  modifiedMs: number;
  size: number;
  /** Only in the cloud: it gets no strip until it is downloaded. */
  online?: boolean;
}

export interface StripLayout {
  frames: number;
  columns: number;
  rows: number;
  /** One cell of the sheet, in the sheet's pixels. */
  frameWidth: number;
  frameHeight: number;
}

export interface LoadedStrip<I> extends StripLayout {
  image: I;
}

export type ScrubState<I> =
  | { phase: "idle" }
  /** Asked for; `slow` once it has taken long enough to say so. */
  | { phase: "waiting"; slow: boolean }
  | { phase: "ready"; strip: LoadedStrip<I> };

export interface HoverDeps<I extends { width: number; height: number }> {
  /** `hover_strip`: resolves when the strip is cached, refused or stopped. */
  request(path: string, id: number): Promise<StripReply>;
  /** `cancel_hover_strip`: request `id` is no longer wanted. */
  cancel(id: number): void;
  /** The decoded sheet at `url`. */
  load(url: string): Promise<I>;
  /** The "Preview videos on hover" setting, read once. */
  enabled(): Promise<boolean>;
  log(message: string): void;
  /** Request numbers start above this (they must keep growing across page reloads). */
  firstRequest: number;
}

/** The frame for a pointer `fraction` (0 at the tile's left edge, 1 at its right) of `frames`. */
export function frameAt(fraction: number, frames: number): number {
  if (!(fraction > 0)) return 0;
  return Math.min(frames - 1, Math.floor(fraction * frames));
}

/** Where frame `index` lies in the sheet. */
export function frameRect(strip: StripLayout, index: number): { x: number; y: number; w: number; h: number } {
  return {
    x: (index % strip.columns) * strip.frameWidth,
    y: Math.floor(index / strip.columns) * strip.frameHeight,
    w: strip.frameWidth,
    h: strip.frameHeight,
  };
}

const IDLE = { phase: "idle" } as const;
const WAITING = { phase: "waiting", slow: false } as const;
const WAITING_SLOW = { phase: "waiting", slow: true } as const;

const versionOf = (k: StripKey) => `${k.path}|${k.modifiedMs}|${k.size}`;

export function createHoverScrub<I extends { width: number; height: number }>(deps: HoverDeps<I>) {
  interface Hover {
    key: StripKey;
    state: ScrubState<I>;
    dwell?: ReturnType<typeof setTimeout>;
    note?: ReturnType<typeof setTimeout>;
    /** The request Rust has not answered yet (0: none). */
    request: number;
  }
  /** The tile under the pointer. */
  let cur: Hover | null = null;
  let seq = deps.firstRequest;
  /** null until the setting has been read. */
  let enabled: boolean | null = null;
  let reading: Promise<void> | null = null;
  /** Decoded strips by file version, least recently shown first. */
  const loaded = new Map<string, LoadedStrip<I>>();
  /** File versions Rust gave no strip for. */
  const none = new Set<string>();
  const listeners = new Map<string, Set<() => void>>();

  const readSetting = () =>
    (reading ??= deps.enabled().then(
      (on) => {
        // A choice made in Settings meanwhile stands.
        enabled ??= on;
      },
      (e) => {
        deps.log(`the hover preview setting could not be read: ${String(e)}`);
        enabled ??= true;
      },
    ));

  const set = (h: Hover, state: ScrubState<I>) => {
    if (h.state === state) return;
    h.state = state;
    if (state.phase !== "waiting") {
      clearTimeout(h.note);
      h.note = undefined;
    }
    listeners.get(h.key.path)?.forEach((l) => l());
  };

  const keep = (version: string, strip: LoadedStrip<I>) => {
    loaded.delete(version);
    loaded.set(version, strip);
    for (const oldest of loaded.keys()) {
      if (loaded.size <= KEPT_STRIPS) break;
      loaded.delete(oldest);
    }
  };

  const start = async (h: Hover) => {
    h.dwell = undefined;
    if (enabled === null) await readSetting();
    if (cur !== h || !enabled) return;
    const version = versionOf(h.key);
    const have = loaded.get(version);
    if (have) {
      keep(version, have);
      set(h, { phase: "ready", strip: have });
      return;
    }
    const id = (h.request = ++seq);
    set(h, WAITING);
    h.note = setTimeout(() => cur === h && set(h, WAITING_SLOW), HOVER_NOTE_MS);
    let reply: StripReply;
    try {
      reply = await deps.request(h.key.path, id);
    } catch (e) {
      h.request = 0;
      deps.log(`hover preview of ${h.key.path} failed: ${e instanceof Error ? e.message : JSON.stringify(e)}`);
      none.add(version);
      if (cur === h) set(h, IDLE);
      return;
    }
    h.request = 0;
    if (reply.state === "none") none.add(version);
    if (cur !== h) return;
    if (reply.state !== "ready") {
      set(h, IDLE);
      return;
    }
    try {
      const image = await deps.load(hoverStripUrl(h.key.path, reply.modifiedMs, reply.size));
      const rows = Math.ceil(reply.frames / reply.columns);
      const strip: LoadedStrip<I> = {
        image,
        frames: reply.frames,
        columns: reply.columns,
        rows,
        frameWidth: image.width / reply.columns,
        frameHeight: image.height / rows,
      };
      keep(version, strip);
      if (cur === h) set(h, { phase: "ready", strip });
    } catch (e) {
      deps.log(`hover preview of ${h.key.path} did not load: ${e instanceof Error ? e.message : String(e)}`);
      if (cur === h) set(h, IDLE);
    }
  };

  const leave = (path: string) => {
    if (!cur || cur.key.path !== path) return;
    const h = cur;
    cur = null;
    clearTimeout(h.dwell);
    if (h.request) deps.cancel(h.request);
    h.request = 0;
    set(h, IDLE);
  };

  return {
    /**
     * The pointer is on the video tile of `key` (call it for every move: only the first counts).
     * `durationMs` is the video's length when the grid knows it.
     */
    enter(key: StripKey, durationMs: number | null) {
      if (enabled === false || cur?.key.path === key.path) return;
      if (cur) leave(cur.key.path);
      if (durationMs !== null && durationMs < HOVER_MIN_MS) return;
      if (key.online || none.has(versionOf(key))) return;
      if (enabled === null) void readSetting();
      const h: Hover = { key, state: IDLE, request: 0 };
      h.dwell = setTimeout(() => void start(h), HOVER_DWELL_MS);
      cur = h;
    },
    /** The pointer left the tile of `path`, or pressed on it: its poster shows again. */
    leave,
    stateOf(path: string): ScrubState<I> {
      return cur?.key.path === path ? cur.state : IDLE;
    },
    /** `listener` runs when the state of `path`'s tile changes. */
    subscribe(path: string, listener: () => void) {
      let subs = listeners.get(path);
      if (!subs) listeners.set(path, (subs = new Set()));
      subs.add(listener);
      return () => {
        subs.delete(listener);
        if (subs.size === 0 && listeners.get(path) === subs) listeners.delete(path);
      };
    },
    /** The setting changed in Settings. */
    setEnabled(on: boolean) {
      enabled = on;
      if (!on && cur) leave(cur.key.path);
    },
    /** The strips on disk were cleared: nothing shown before can be trusted. */
    forget() {
      if (cur) leave(cur.key.path);
      loaded.clear();
      none.clear();
    },
  };
}

/** Mirrors the commands in src-tauri/src/hover_commands.rs. */
export const getHoverPreview = () => invoke<boolean>("get_hover_preview");
export const setHoverPreview = (on: boolean) => invoke<null>("set_hover_preview", { on });

async function loadSheet(url: string): Promise<HTMLImageElement> {
  const img = new Image();
  img.src = url;
  // Loaded and decoded before the first frame is drawn, so drawing it never stalls the grid.
  await img.decode();
  return img;
}

/** The grid's scrubber. */
export const hoverScrub = createHoverScrub<HTMLImageElement>({
  request: (path, id) => invoke<StripReply>("hover_strip", { path, request: id }),
  cancel: (id) => {
    invoke<null>("cancel_hover_strip", { request: id }).catch((e) => console.error("cancel_hover_strip failed", e));
  },
  load: loadSheet,
  enabled: getHoverPreview,
  log: (message) => console.error(message),
  firstRequest: Date.now(),
});
