// A sound in the film engine, dressed as a media element. The sound after it is queued as another
// one of these: when the engine goes on to it, this one says "advance", the viewer shows that file,
// and its player takes the running sound over (`arrived`) without touching it.
import type { FilmEvent, SoundEffects } from "../film/filmApi";
import type { MediaLike } from "../player/mediaLike";
import { musicClose, musicNext, musicOpen, musicSeek, musicSet, musicSound, onMusic } from "./musicApi";

/** A sound the engine went on to is stopped when no player takes it over within this time. */
export const TAKE_OVER_MS = 2000;

let lastId = Date.now();
const sounds = new Map<number, MusicMedia>();
let running: MusicMedia | null = null;
let listening: Promise<unknown> | null = null;
function listenOnce(): Promise<unknown> {
  listening ??= onMusic((e) => sounds.get(e.id)?.take(e)).catch((e: unknown) => {
    listening = null;
    throw e;
  });
  return listening;
}

/** The sound of `path` the engine has gone on to and no player has taken yet. */
export const arrived = (path: string): MusicMedia | null => (running?.path === path ? running : null);

const failed = (what: string) => (e: unknown) => console.error(`${what} failed`, e);
/** What a sound starts with; the engine keeps its settings from one to the next. */
const FRESH: [string, string][] = [
  ["speed", "1"],
  ["loop-file", "no"],
];

export class MusicMedia extends EventTarget implements MediaLike {
  private id = 0;
  /** Rust has the sound. */
  private opened = false;
  private working = false;
  private waiting = new Map<string, (id: number) => Promise<unknown>>();
  private time = 0;
  private next: MusicMedia | null = null;
  private follows: { path: string; gain: number } | null = null;
  /** The sound that queued this one. */
  private from: MusicMedia | null = null;
  private orphan: number | undefined;
  /** Where and how it goes on after `load()` let go of the file. */
  private spot = { time: 0, paused: false };

  gain = 0;
  /** The settings panel is open: it stays so over the hand-over. */
  panel = false;
  private effects: SoundEffects | null = null;
  duration = NaN;
  paused = true;
  ended = false;
  seeking = false;
  readyState = 0;
  broken = false;
  chapters: { time: number; title?: string }[] = [];

  constructor(
    readonly path: string,
    private settings = new Map(FRESH),
  ) {
    super();
  }

  /** The engine has it: playing, or about to. */
  get live() {
    return this.id !== 0;
  }
  /** Its number in the engine. */
  get number() {
    return this.id;
  }

  open(gain: number, effects: SoundEffects) {
    const id = ++lastId;
    const { path, spot } = this;
    this.id = id;
    this.gain = gain;
    this.effects = effects;
    this.broken = false;
    this.ended = false;
    sounds.set(id, this);
    listenOnce()
      .then(() => musicOpen({ track: { id, path, gain }, start: spot.time, effects, set: [...this.settings, ["pause", spot.paused ? "yes" : "no"]] }))
      .then(
        () => this.id === id && this.isOpen(),
        (e: unknown) => {
          console.error("music_open failed", path, e);
          if (this.id === id) this.fail();
        },
      );
  }
  private isOpen() {
    this.opened = true;
    void this.work();
  }

  /** A player takes over the sound the engine went on to. */
  claim() {
    window.clearTimeout(this.orphan);
    if (running === this) running = null;
  }

  close() {
    const id = this.id;
    this.claim();
    this.drop();
    // The engine has gone on: this sound is over, and closing it must not stop the next one.
    if (id !== 0 && !this.over) musicClose(id).catch(failed("music_close"));
  }
  private over = false;
  private drop() {
    sounds.delete(this.id);
    if (this.next && !this.over) sounds.delete(this.next.id);
    this.next = null;
    this.id = 0;
    this.opened = false;
    this.readyState = 0;
    this.waiting.clear();
  }

  /** What follows without a pause; null for nothing. */
  queue(next: { path: string; gain: number } | null) {
    // At its end the engine would go on at once: it is told when this sound plays again.
    this.follows = next;
    if (this.ended) return;
    this.send("music_next", async (id) => {
      const old = this.next;
      const media = next && new MusicMedia(next.path, this.settings);
      if (media && next) {
        media.id = ++lastId;
        media.gain = next.gain;
        media.from = this;
        sounds.set(media.id, media);
      }
      this.next = media;
      const queued = await musicNext(id, media && { id: media.id, path: media.path, gain: media.gain });
      if (queued) {
        if (old) sounds.delete(old.id);
      } else {
        // The engine was faster: `old` plays, and says so itself.
        if (media) sounds.delete(media.id);
        if (this.next === media) this.next = old;
      }
    });
  }

  set(name: string, value: string) {
    if (this.settings.get(name) === value) return;
    this.settings.set(name, value);
    if (this.id !== 0) this.send(`music_set ${name}`, (id) => musicSet(id, name, value));
  }
  sound(effects: SoundEffects, gain: number) {
    // Setting the filters again costs a few milliseconds of sound: never for what they are already.
    if (gain === this.gain && JSON.stringify(effects) === JSON.stringify(this.effects)) return;
    this.gain = gain;
    this.effects = effects;
    if (this.id !== 0) this.send("music_sound", (id) => musicSound(id, effects, gain));
  }
  /** One call at a time, in order, once the sound is open; of calls still waiting only the newest per `key`. */
  private send(key: string, run: (id: number) => Promise<unknown>) {
    this.waiting.delete(key);
    this.waiting.set(key, run);
    void this.work();
  }
  private async work() {
    if (this.working) return;
    this.working = true;
    while (this.opened) {
      const [first] = this.waiting;
      if (!first) break;
      this.waiting.delete(first[0]);
      await first[1](this.id).catch(failed(first[0]));
    }
    this.working = false;
  }

  // --- the media element's side ---
  get currentTime() {
    return this.time;
  }
  set currentTime(t: number) {
    this.time = t;
    if (this.id === 0) {
      this.spot.time = t;
      return;
    }
    this.seeking = true;
    this.send("music_seek", (id) => musicSeek(id, t));
    if (this.ended) {
      this.ended = false;
      this.queue(this.follows);
    }
  }
  get playbackRate() {
    return Number(this.settings.get("speed") ?? 1);
  }
  set playbackRate(s: number) {
    this.set("speed", String(s));
  }
  /** Kept when the engine goes on to the next sound. */
  get muted() {
    return this.settings.get("mute") === "yes";
  }
  play() {
    if (this.ended) this.currentTime = 0;
    this.send("music_set pause", (id) => musicSet(id, "pause", "no"));
    return Promise.resolve();
  }
  pause() {
    this.send("music_set pause", (id) => musicSet(id, "pause", "yes"));
  }
  removeAttribute() {}
  /** Lets go of the file (`soundHold`); `open` goes on from the same moment. */
  load() {
    this.spot = { time: this.time, paused: this.paused };
    this.close();
  }

  private tell(...names: string[]) {
    for (const n of names) this.dispatchEvent(new Event(n));
  }
  private fail() {
    this.broken = true;
    this.tell("error");
  }
  /** The first word from the engine about a queued sound: it plays. */
  private arrive() {
    const from = this.from;
    if (!from) return;
    this.from = null;
    this.isOpen();
    from.over = true;
    // The effects are every sound's; only the gain is its own.
    this.effects = from.effects;
    this.panel = from.panel;
    // eslint-disable-next-line @typescript-eslint/no-this-alias
    running = this;
    this.orphan = window.setTimeout(() => this.close(), TAKE_OVER_MS);
    from.tell("advance");
  }

  /** An event of this sound from Rust. */
  take({ name, value }: FilmEvent) {
    // The state first, so a player that takes over at once finds it.
    switch (name) {
      case "loaded":
        this.readyState = 1;
        this.tell("loadedmetadata");
        break;
      case "shown":
        this.readyState = 4;
        this.seeking = false;
        this.tell("canplay", "seeked");
        break;
      case "failed":
        this.fail();
        break;
      case "time-pos":
        if (typeof value !== "number" || this.seeking) break;
        this.time = value;
        this.tell("timeupdate");
        break;
      case "duration":
        if (typeof value !== "number") break;
        this.duration = value;
        this.tell("durationchange");
        break;
      case "pause":
        if (typeof value !== "boolean" || value === this.paused) break;
        this.paused = value;
        this.tell(value ? "pause" : "play");
        break;
      case "eof-reached":
        // With a sound queued the engine goes on by itself.
        if (value !== true || this.next) break;
        this.ended = true;
        this.tell("ended");
        break;
      case "chapter-list":
        this.chapters = Array.isArray(value) ? (value as MusicMedia["chapters"]) : [];
        this.tell("chapters");
        break;
      case "key":
        this.dispatchEvent(new CustomEvent("key", { detail: value }));
    }
    this.arrive();
  }
}
