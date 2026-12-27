// A sound in the film engine: the hand-over to the queued sound, and what is sent to Rust when.
import { beforeEach, expect, it, vi } from "vitest";
import type { FilmEvent } from "../film/filmApi";

const calls: [string, Record<string, unknown>][] = [];
let queued = true;
let emit: (e: FilmEvent) => void = () => {};
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (name: string, args: Record<string, unknown>) => {
    calls.push([name, args]);
    return Promise.resolve(name === "music_next" ? queued : null);
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (_: string, cb: (e: { payload: FilmEvent }) => void) => {
    emit = (payload) => cb({ payload });
    return Promise.resolve(() => {});
  },
}));
vi.stubGlobal("window", globalThis);

const { arrived, MusicMedia, TAKE_OVER_MS } = await import("./MusicMedia");
const FX = { boost: 1, night: false, voice: false, eq: [0, 0, 0, 0, 0] };
const settle = async () => {
  for (let i = 0; i < 20; i++) await Promise.resolve();
};
const last = () => calls[calls.length - 1];
const names = () => calls.map(([n]) => n);
const lastNext = () => calls.filter(([n]) => n === "music_next").pop()![1].next as { id: number; path: string; gain: number };

async function playing(path = "a.flac") {
  const m = new MusicMedia(path);
  m.open(-3, FX);
  await settle();
  emit({ id: m.number, name: "pause", value: false });
  return m;
}

beforeEach(() => {
  calls.length = 0;
  queued = true;
});

it("hands the running sound over to the next player without touching the engine", async () => {
  const a = await playing();
  a.queue({ path: "b.flac", gain: 2 });
  await settle();
  const told: string[] = [];
  a.addEventListener("advance", () => told.push("advance"));
  expect(arrived("b.flac")).toBe(null);
  calls.length = 0;
  a.addEventListener("ended", () => told.push("ended"));
  emit({ id: a.number, name: "eof-reached", value: true });

  const { id } = lastNextOf(a);
  emit({ id, name: "pause", value: false });
  emit({ id, name: "duration", value: 12 });
  expect(told).toEqual(["advance"]);
  const b = arrived("b.flac")!;
  expect([b.gain, b.paused, b.duration, b.number]).toEqual([2, false, 12, id]);
  b.claim();
  a.close();
  // What the new player says again is what the engine has already.
  b.sound({ ...FX }, 2);
  b.set("speed", "1");
  await settle();
  expect(calls).toEqual([]);
  expect(arrived("b.flac")).toBe(null);

  b.sound(FX, 4);
  b.close();
  await settle();
  expect(names()).toEqual(["music_sound", "music_close"]);
});
function lastNextOf(m: InstanceType<typeof MusicMedia>) {
  const next = (m as unknown as { next: { number: number } }).next;
  return { id: next.number };
}

it("stops a sound no player takes over", async () => {
  vi.useFakeTimers();
  const a = new MusicMedia("a.flac");
  a.open(0, FX);
  await settle();
  a.queue({ path: "b.flac", gain: 0 });
  await settle();
  const { id } = lastNext();
  emit({ id, name: "pause", value: false });
  vi.advanceTimersByTime(TAKE_OVER_MS);
  vi.useRealTimers();
  expect(last()).toEqual(["music_close", { id }]);
  expect(arrived("b.flac")).toBe(null);
});

it("keeps the sound that plays already when a new next one comes too late", async () => {
  const a = await playing();
  a.queue({ path: "b.flac", gain: 0 });
  await settle();
  const b = lastNext().id;
  queued = false;
  a.queue({ path: "c.flac", gain: 0 });
  await settle();
  const told = vi.fn();
  a.addEventListener("advance", told);
  emit({ id: b, name: "loaded", value: null });
  expect(told).toHaveBeenCalledOnce();
  arrived("b.flac")!.close();
});

it("sends only the newest of what changed while the sound was opening", async () => {
  const a = new MusicMedia("a.flac");
  a.set("volume", "40");
  a.open(0, FX);
  a.queue({ path: "b.flac", gain: 0 });
  a.queue({ path: "c.flac", gain: 0 });
  a.set("volume", "50");
  a.set("volume", "60");
  await settle();
  expect(names()).toEqual(["music_open", "music_next", "music_set"]);
  expect((calls[0][1].sound as { set: unknown }).set).toContainEqual(["volume", "60"]);
  expect(lastNext().path).toBe("c.flac");
  expect(calls[2][1]).toMatchObject({ name: "volume", value: "60" });
  a.close();
});

it("does not go on by itself when what follows changes at its end", async () => {
  const a = await playing();
  emit({ id: a.number, name: "eof-reached", value: true });
  calls.length = 0;
  a.queue({ path: "b.flac", gain: 0 });
  await settle();
  expect(calls).toEqual([]);
  void a.play();
  await settle();
  expect(names()).toEqual(["music_seek", "music_next", "music_set"]);
  a.close();
});

it("lets go of the file and goes on from the same moment", async () => {
  const a = await playing();
  const first = a.number;
  emit({ id: first, name: "time-pos", value: 7.5 });
  a.load();
  expect(a.live).toBe(false);
  a.open(0, FX);
  await settle();
  expect(last()[1].sound).toMatchObject({ start: 7.5, set: expect.arrayContaining([["pause", "no"]]) });
  expect(a.number).toBeGreaterThan(first);
  a.close();
});
