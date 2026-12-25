import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createHoverScrub,
  frameAt,
  frameRect,
  HOVER_DWELL_MS,
  HOVER_NOTE_MS,
  type HoverDeps,
  type StripReply,
} from "./hoverStrips";

interface Img {
  url: string;
  width: number;
  height: number;
}

const a = { path: "C:\\v\\a.mp4", modifiedMs: 11, size: 22 };
const b = { path: "C:\\v\\b.mp4", modifiedMs: 33, size: 44 };
const ready: StripReply = { state: "ready", frames: 16, columns: 4, modifiedMs: 11, size: 22 };

/** A scrubber over fakes: requests answer when the test says. */
function setup(opts: { enabled?: boolean } = {}) {
  const asked: { path: string; id: number; answer(r: StripReply): void; fail(e: unknown): void }[] = [];
  const cancelled: number[] = [];
  const loads: { url: string; done(): void; fail(): void }[] = [];
  const logged: string[] = [];
  const deps: HoverDeps<Img> = {
    request: (path, id) => new Promise((answer, fail) => asked.push({ path, id, answer, fail })),
    cancel: (id) => void cancelled.push(id),
    load: (url) => new Promise((ok, fail) => loads.push({ url, done: () => ok({ url, width: 1280, height: 720 }), fail: () => fail(new Error("404")) })),
    enabled: () => Promise.resolve(opts.enabled ?? true),
    log: (m) => void logged.push(m),
    firstRequest: 100,
  };
  const scrub = createHoverScrub(deps);
  const seen: string[] = [];
  const watch = (path: string) =>
    scrub.subscribe(path, () => {
      const s = scrub.stateOf(path);
      seen.push(s.phase === "waiting" && s.slow ? "slow" : s.phase);
    });
  return { scrub, asked, cancelled, loads, logged, seen, watch };
}

const dwell = () => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS);
/** Lets answered promises run. */
const settle = () => vi.advanceTimersByTimeAsync(0);

describe("hover scrubbing", () => {
  it("asks nothing for a video that is only online, and does once it is downloaded", async () => {
    vi.useFakeTimers();
    const t = setup();
    t.scrub.enter({ ...a, online: true }, 60_000);
    await dwell();
    expect(t.asked).toEqual([]);
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.asked.map((q) => q.path)).toEqual([a.path]);
  });
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  it("asks for the strip once the pointer has rested on the tile", async () => {
    const t = setup();
    t.scrub.enter(a, 60_000);
    await vi.advanceTimersByTimeAsync(HOVER_DWELL_MS - 1);
    expect(t.asked).toEqual([]);
    await vi.advanceTimersByTimeAsync(1);
    expect(t.asked.map((r) => [r.path, r.id])).toEqual([[a.path, 101]]);
    // More pointer moves on the same tile ask for nothing more.
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.asked.length).toBe(1);
  });

  it("a pointer that only passes over the tile asks for nothing", async () => {
    const t = setup();
    t.scrub.enter(a, 60_000);
    await vi.advanceTimersByTimeAsync(50);
    t.scrub.leave(a.path);
    await vi.advanceTimersByTimeAsync(1000);
    expect(t.asked).toEqual([]);
    expect(t.cancelled).toEqual([]);
  });

  it("shows the strip when it has loaded, and the poster again when the pointer leaves", async () => {
    const t = setup();
    t.watch(a.path);
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "waiting", slow: false });
    t.asked[0].answer(ready);
    await settle();
    expect(t.loads.map((l) => l.url)).toEqual(["http://media.localhost/hover/C%3A%5Cv%5Ca.mp4?v=11-22-s1"]);
    t.loads[0].done();
    await settle();
    const s = t.scrub.stateOf(a.path);
    expect(s.phase).toBe("ready");
    if (s.phase === "ready") expect(s.strip).toMatchObject({ frames: 16, columns: 4, rows: 4, frameWidth: 320, frameHeight: 180 });
    t.scrub.leave(a.path);
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    expect(t.seen).toEqual(["waiting", "ready", "idle"]);
    // It was answered: there is nothing to cancel in Rust.
    expect(t.cancelled).toEqual([]);
  });

  it("says it is loading only when the strip takes noticeably long", async () => {
    const t = setup();
    t.watch(a.path);
    t.scrub.enter(a, 60_000);
    await dwell();
    await vi.advanceTimersByTimeAsync(HOVER_NOTE_MS - 1);
    expect(t.seen).toEqual(["waiting"]);
    await vi.advanceTimersByTimeAsync(1);
    expect(t.seen).toEqual(["waiting", "slow"]);
    t.asked[0].answer(ready);
    await settle();
    t.loads[0].done();
    await settle();
    expect(t.seen).toEqual(["waiting", "slow", "ready"]);
    // The note's timer is gone with the wait.
    await vi.advanceTimersByTimeAsync(HOVER_NOTE_MS * 2);
    expect(t.seen).toEqual(["waiting", "slow", "ready"]);
  });

  it("leaving before the strip is ready cancels it in Rust and shows nothing later", async () => {
    const t = setup();
    t.watch(a.path);
    t.scrub.enter(a, 60_000);
    await dwell();
    t.scrub.leave(a.path);
    expect(t.cancelled).toEqual([101]);
    t.asked[0].answer({ state: "cancelled" });
    await settle();
    expect(t.loads).toEqual([]);
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    // Cancelled is not remembered against the video: the next hover asks again.
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.asked.map((r) => r.id)).toEqual([101, 102]);
  });

  it("a strip that arrives after the pointer left is kept for next time but not shown", async () => {
    const t = setup();
    t.scrub.enter(a, 60_000);
    await dwell();
    t.asked[0].answer(ready);
    await settle();
    t.scrub.leave(a.path);
    t.loads[0].done();
    await settle();
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.scrub.stateOf(a.path).phase).toBe("ready");
    expect(t.asked.length).toBe(1);
  });

  it("moving to another video drops the first and asks for the second", async () => {
    const t = setup();
    t.scrub.enter(a, 60_000);
    await dwell();
    t.scrub.enter(b, 60_000);
    expect(t.cancelled).toEqual([101]);
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    await dwell();
    expect(t.asked.map((r) => [r.path, r.id])).toEqual([
      [a.path, 101],
      [b.path, 102],
    ]);
    // The first video's late answer changes nothing.
    t.asked[0].answer(ready);
    await settle();
    expect(t.loads).toEqual([]);
    expect(t.scrub.stateOf(b.path)).toEqual({ phase: "waiting", slow: false });
  });

  it("a cached strip shows after the dwell without asking Rust again", async () => {
    const t = setup();
    t.scrub.enter(a, 60_000);
    await dwell();
    t.asked[0].answer(ready);
    await settle();
    t.loads[0].done();
    await settle();
    t.scrub.leave(a.path);
    t.scrub.enter(a, 60_000);
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    await dwell();
    expect(t.scrub.stateOf(a.path).phase).toBe("ready");
    expect(t.asked.length).toBe(1);
    expect(t.loads.length).toBe(1);
    // A changed file is another version: its strip is asked for.
    t.scrub.leave(a.path);
    t.scrub.enter({ ...a, modifiedMs: 12 }, 60_000);
    await dwell();
    expect(t.asked.length).toBe(2);
  });

  it("very short videos are never asked for; an unknown length is", async () => {
    const t = setup();
    t.scrub.enter(a, 1999);
    await dwell();
    expect(t.asked).toEqual([]);
    t.scrub.enter(b, null);
    await dwell();
    expect(t.asked.map((r) => r.path)).toEqual([b.path]);
  });

  it("a video that gives no strip is not asked for again", async () => {
    const t = setup();
    t.watch(a.path);
    t.scrub.enter(a, null);
    await dwell();
    t.asked[0].answer({ state: "none" });
    await settle();
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    t.scrub.leave(a.path);
    t.scrub.enter(a, null);
    await dwell();
    expect(t.asked.length).toBe(1);
    // Nothing is shown as an error, and nothing is logged here: Rust wrote the reason.
    expect(t.seen).toEqual(["waiting", "idle"]);
    expect(t.logged).toEqual([]);
  });

  it("a failed request or a strip that does not load is logged and the poster stays", async () => {
    const t = setup();
    t.scrub.enter(a, null);
    await dwell();
    t.asked[0].fail({ kind: "AccessDenied", message: "outside the open folder" });
    await settle();
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    expect(t.logged.length).toBe(1);
    expect(t.logged[0]).toContain("a.mp4");
    t.scrub.enter(b, null);
    await dwell();
    t.asked[1].answer({ ...ready, modifiedMs: 33, size: 44 });
    await settle();
    t.loads[0].fail();
    await settle();
    expect(t.scrub.stateOf(b.path)).toEqual({ phase: "idle" });
    expect(t.logged.length).toBe(2);
    expect(t.logged[1]).toContain("b.mp4");
  });

  it("does nothing when it is turned off in Settings", async () => {
    const t = setup({ enabled: false });
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.asked).toEqual([]);
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    // Turned on: the next hover asks.
    t.scrub.setEnabled(true);
    t.scrub.leave(a.path);
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.asked.length).toBe(1);
  });

  it("turning it off returns the tile under the pointer to its poster", async () => {
    const t = setup();
    t.scrub.enter(a, 60_000);
    await dwell();
    t.scrub.setEnabled(false);
    expect(t.cancelled).toEqual([101]);
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    t.scrub.enter(b, 60_000);
    await dwell();
    expect(t.asked.length).toBe(1);
  });

  it("forgets its strips when the cache is cleared", async () => {
    const t = setup();
    t.scrub.enter(a, 60_000);
    await dwell();
    t.asked[0].answer(ready);
    await settle();
    t.loads[0].done();
    await settle();
    t.scrub.forget();
    expect(t.scrub.stateOf(a.path)).toEqual({ phase: "idle" });
    t.scrub.enter(a, 60_000);
    await dwell();
    expect(t.asked.length).toBe(2);
  });

  it("keeps only the last few strips decoded", async () => {
    const t = setup();
    for (let i = 0; i < 8; i++) {
      const key = { path: `C:\\v\\${i}.mp4`, modifiedMs: 1, size: 1 };
      t.scrub.enter(key, 60_000);
      await dwell();
      t.asked[i].answer({ ...ready, modifiedMs: 1, size: 1 });
      await settle();
      t.loads[i].done();
      await settle();
      t.scrub.leave(key.path);
    }
    // The newest is still held; the oldest is asked for again (Rust answers from its cache).
    t.scrub.enter({ path: "C:\\v\\7.mp4", modifiedMs: 1, size: 1 }, 60_000);
    await dwell();
    expect(t.asked.length).toBe(8);
    t.scrub.enter({ path: "C:\\v\\0.mp4", modifiedMs: 1, size: 1 }, 60_000);
    await dwell();
    expect(t.asked.length).toBe(9);
  });
});

describe("frames of a strip", () => {
  it("the pointer's place across the tile picks the frame", () => {
    expect(frameAt(0, 16)).toBe(0);
    expect(frameAt(0.0624, 16)).toBe(0);
    expect(frameAt(0.0625, 16)).toBe(1);
    expect(frameAt(0.5, 16)).toBe(8);
    expect(frameAt(0.999, 16)).toBe(15);
    expect(frameAt(1, 16)).toBe(15);
    expect(frameAt(-0.2, 16)).toBe(0);
    expect(frameAt(Number.NaN, 16)).toBe(0);
  });
  it("frames lie in the sheet row by row", () => {
    const strip = { frames: 16, columns: 4, rows: 4, frameWidth: 320, frameHeight: 180 };
    expect(frameRect(strip, 0)).toEqual({ x: 0, y: 0, w: 320, h: 180 });
    expect(frameRect(strip, 5)).toEqual({ x: 320, y: 180, w: 320, h: 180 });
    expect(frameRect(strip, 15)).toEqual({ x: 960, y: 540, w: 320, h: 180 });
  });
});
