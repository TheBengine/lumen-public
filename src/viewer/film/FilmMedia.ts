// The film engine as a media element: the same properties and events, so the player's parts
// (seeking, resume, picture modes) work with it unchanged. State comes as events from Rust.
import type { VideoLike } from "../player/mediaLike";
import { filmAddSubtitles, filmCapture, filmClose, filmGet, filmOpen, filmPicture, filmPlace, filmSeek, filmSet, filmSound, filmStep, onFilm, type Area, type FilmEvent, type SoundEffects } from "./filmApi";
import { turned } from "./place";
import type { FilmTrack } from "./tracks";

/** mpv's `video-params`, the parts used here. */
interface VideoParams {
  dw?: number;
  dh?: number;
  /** The turn stored in the file (phone video). */
  rotate?: number;
}

// Numbers go on rising over a reload of the page: Rust remembers the highest one it closed.
let lastId = Date.now();
const open = new Map<number, FilmMedia>();
let listening: Promise<unknown> | null = null;
function listenOnce(): Promise<unknown> {
  listening ??= onFilm((e) => open.get(e.id)?.take(e)).catch((e: unknown) => {
    listening = null;
    throw e;
  });
  return listening;
}

const failed = (what: string) => (e: unknown) => console.error(`${what} failed`, e);

export class FilmMedia extends EventTarget implements VideoLike {
  private id = 0;
  /** Rust has the film: until then what is set waits in `settings` and `waiting`. */
  private opened = false;
  private settings = new Map<string, string>();
  private waiting = new Map<string, (id: number) => Promise<unknown>>();
  private time = 0;
  private size = { w: 0, h: 0 };

  duration = NaN;
  paused = true;
  ended = false;
  seeking = false;
  readyState = 0;
  tracks: FilmTrack[] = [];
  chapters: { time: number; title?: string }[] = [];
  fps: number | null = null;

  open(path: string, area: Area) {
    const id = ++lastId;
    this.id = id;
    open.set(id, this);
    listenOnce()
      .then(() => filmOpen({ id, path, area, set: [...this.settings] }))
      .then(
        () => {
          if (this.id !== id) return;
          this.opened = true;
          for (const run of this.waiting.values()) run(id).catch(failed("a film setting"));
          this.waiting.clear();
        },
        (e: unknown) => {
          console.error("film_open failed", path, e);
          if (this.id === id) this.fail();
        },
      );
  }

  close() {
    const id = this.id;
    open.delete(id);
    this.id = 0;
    this.opened = false;
    this.readyState = 0;
    if (id !== 0) filmClose(id).catch(failed("film_close"));
  }

  /** An mpv property, now or as soon as the film is open; the same value is not sent twice. */
  set(name: string, value: string) {
    if (this.settings.get(name) === value) return;
    this.settings.set(name, value);
    // Not opened yet: it goes along with the open.
    if (this.id === 0) return;
    this.send(`set:${name}`, (id) => filmSet(id, name, value));
  }
  /** Runs now, or once the film is open (then only the newest per `key`). */
  private send(key: string, run: (id: number) => Promise<unknown>) {
    if (this.opened) run(this.id).catch(failed(key));
    else this.waiting.set(key, run);
  }
  place(area: Area) {
    this.send("place", (id) => filmPlace(id, area));
  }
  sound(effects: SoundEffects) {
    this.send("sound", (id) => filmSound(id, effects));
  }
  picture(sharpen: number, mirror: boolean) {
    this.send("picture", (id) => filmPicture(id, sharpen, mirror));
  }
  addSubtitles(path: string) {
    this.send(`sub:${path}`, (id) => filmAddSubtitles(id, path));
  }
  step(forward: boolean) {
    this.send("step", (id) => filmStep(id, forward));
  }
  capture() {
    return filmCapture(this.id);
  }
  get<T>(name: string) {
    return filmGet<T>(this.id, name);
  }

  // --- the media element's side ---
  get currentTime() {
    return this.time;
  }
  set currentTime(t: number) {
    this.time = t;
    this.seeking = true;
    this.ended = false;
    this.send("seek", (id) => filmSeek(id, t));
  }
  get playbackRate() {
    return Number(this.settings.get("speed") ?? 1);
  }
  set playbackRate(s: number) {
    this.set("speed", String(s));
  }
  get videoWidth() {
    return this.size.w;
  }
  get videoHeight() {
    return this.size.h;
  }
  play() {
    // At its end the engine waits on the last frame: playing starts over, as an element does.
    if (this.ended) this.currentTime = 0;
    this.send("pause", (id) => filmSet(id, "pause", "no"));
    return Promise.resolve();
  }
  pause() {
    this.send("pause", (id) => filmSet(id, "pause", "yes"));
  }

  private tell(...names: string[]) {
    for (const n of names) this.dispatchEvent(new Event(n));
  }
  private fail() {
    this.tell("error");
  }

  /** An event of this film from Rust. */
  take({ name, value }: FilmEvent) {
    switch (name) {
      case "loaded":
        this.readyState = 1;
        this.tell("loadedmetadata");
        return;
      case "shown":
        // Playback (re)started: the first picture, or the end of a seek.
        this.readyState = 4;
        this.seeking = false;
        this.tell("canplay", "seeked");
        return;
      case "failed":
        return this.fail();
      case "time-pos":
        if (typeof value !== "number" || this.seeking) return;
        this.time = value;
        this.tell("timeupdate");
        return;
      case "duration":
        if (typeof value !== "number") return;
        this.duration = value;
        this.tell("durationchange");
        return;
      case "pause":
        if (typeof value !== "boolean" || value === this.paused) return;
        this.paused = value;
        this.tell(value ? "pause" : "play");
        return;
      case "eof-reached":
        if (value !== true) return;
        this.ended = true;
        this.tell("ended");
        return;
      case "container-fps":
        this.fps = typeof value === "number" && value > 0 ? value : null;
        this.tell("fps");
        return;
      case "track-list":
        this.tracks = Array.isArray(value) ? (value as FilmTrack[]) : [];
        this.tell("tracks");
        return;
      case "chapter-list":
        this.chapters = Array.isArray(value) ? (value as FilmMedia["chapters"]) : [];
        this.tell("tracks");
        return;
      case "video-params": {
        const p = value as VideoParams | null;
        if (!p?.dw || !p.dh) return;
        this.size = turned({ w: p.dw, h: p.dh }, p.rotate ?? 0);
        this.tell("resize");
        return;
      }
      case "key":
        this.dispatchEvent(new CustomEvent("key", { detail: value }));
    }
  }
}
