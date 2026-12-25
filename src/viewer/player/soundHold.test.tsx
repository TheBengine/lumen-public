// A sound whose file is rewritten (tags) while it plays: the player lets go of the file for the
// write and goes on from the same moment, with the new version, and is not reloaded again when the
// folder watcher reports that version. A file changed by another program reloads from the same moment.
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { act, useRef } from "react";
import type { Root } from "react-dom/client";
import { installMiniDom } from "../../test/miniDom";
import type { Source } from "./usePlayableSource";

const calls = { prepared: [] as string[], cancelled: [] as string[] };
let prepareResult: () => Promise<null> = () => Promise.resolve(null);
vi.mock("../../lib/api", () => ({
  prepareAudio: (p: string) => {
    calls.prepared.push(p);
    return prepareResult();
  },
  cancelAudio: (p: string) => {
    calls.cancelled.push(p);
    return Promise.resolve(null);
  },
}));

const dom = installMiniDom();
const { holdSound, letGo, takeUp, useSoundHold } = await import("./soundHold");

/** The parts of an <audio> element the hold drives, with a log of what was done to it. */
class FakeAudio {
  paused = false;
  playbackRate = 1.5;
  currentTime = 312;
  src: string | undefined;
  log: string[] = [];
  pause() {
    this.paused = true;
    this.log.push("pause");
  }
  load() {
    this.log.push("load");
  }
  removeAttribute(name: string) {
    if (name === "src") this.src = undefined;
    this.log.push(`remove ${name}`);
  }
}

const PATH = "C:\\m\\book.m4b";
let el: FakeAudio;
let shown: { src: string | undefined; held: boolean }[] = [];
let api: ReturnType<typeof useSoundHold> | null = null;
let failed = 0;
const seeks: number[] = [];

function Harness({ modifiedMs, source }: { modifiedMs: number; source: Source }) {
  const media = useRef<FakeAudio | null>(el);
  const hold = useSoundHold({
    path: PATH,
    enabled: true,
    modifiedMs,
    source,
    media,
    now: () => el.currentTime,
    seekTo: (t) => void seeks.push(t),
    onFailed: () => void (failed += 1),
  });
  api = hold;
  // As MediaPlayer builds its sound URL: none while let go, else the version the hook loads.
  const src = hold.held ? undefined : `${source === "converted" ? "audio" : "file"}?v=${hold.version}`;
  el.src = src;
  shown.push({ src, held: hold.held });
  return null;
}

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
beforeEach(() => {
  el = new FakeAudio();
  shown = [];
  seeks.length = 0;
  failed = 0;
  calls.prepared.length = 0;
  calls.cancelled.length = 0;
  prepareResult = () => Promise.resolve(null);
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  api = null;
});

const render = (modifiedMs: number, source: Source) => {
  root ??= createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<Harness modifiedMs={modifiedMs} source={source} />));
};
const settle = () =>
  act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
const lastSrc = () => shown[shown.length - 1].src;

it("letting go pauses, drops the source and aborts its requests; taking up restores time, speed and pause", () => {
  const spot = letGo(el, 312);
  expect(spot).toEqual({ time: 312, playing: true, rate: 1.5 });
  expect(el.log).toEqual(["pause", "remove src", "load"]);
  const seeked: number[] = [];
  el.playbackRate = 1;
  el.paused = false;
  takeUp(el, spot, (t) => void seeked.push(t));
  expect([seeked, el.playbackRate, el.paused]).toEqual([[312], 1.5, false]);
  takeUp(el, { ...spot, playing: false }, () => {});
  expect(el.paused).toBe(true);
});

it("a tag save on a natively played sound goes on from the same moment, loaded once with the new version", async () => {
  render(100, "native");
  expect(lastSrc()).toBe("file?v=100");
  let release = (_v?: number) => {};
  act(() => void (release = holdSound(PATH)));
  expect(lastSrc()).toBeUndefined(); // no request reads the file while it is rewritten
  expect(el.log).toEqual(["pause", "remove src", "load"]);
  // The watcher reports the new version before the write's answer arrives: still let go.
  render(200, "native");
  expect(lastSrc()).toBeUndefined();
  act(() => release(200));
  expect(lastSrc()).toBe("file?v=200");
  act(() => api!.loaded(el as unknown as HTMLMediaElement));
  expect(seeks).toEqual([312]);
  expect(api!.holding.current).toBe(false);
  // The same version again (a later listing): nothing reloads.
  const before = shown.length;
  render(200, "native");
  expect(shown.slice(before).every((s) => s.src === "file?v=200")).toBe(true);
  expect(el.log.filter((l) => l === "load")).toHaveLength(1);
  expect(calls.prepared).toEqual([]);
});

it("a tag save on a sound played from its FLAC copy keeps the copy and goes on", async () => {
  render(100, "converted");
  let release = (_v?: number) => {};
  act(() => void (release = holdSound(PATH)));
  // The write answers before the watcher reports the new version.
  act(() => release(200));
  // The copy followed the write: asking for it again resolves at once.
  expect(calls.prepared).toEqual([PATH]);
  await settle();
  expect(lastSrc()).toBe("audio?v=200");
  act(() => api!.loaded(el as unknown as HTMLMediaElement));
  expect(seeks).toEqual([312]);
  render(200, "converted");
  expect(lastSrc()).toBe("audio?v=200");
  expect(el.log.filter((l) => l === "load")).toHaveLength(1);
});

it("a failed write takes the sound up again with the version the listing has", () => {
  render(100, "native");
  let release = (_v?: number) => {};
  act(() => void (release = holdSound(PATH)));
  act(() => release());
  expect(lastSrc()).toBe("file?v=100");
  release(300); // a second call does nothing
  expect(lastSrc()).toBe("file?v=100");
  // Half written: the listing has a new version by the time the write fails.
  act(() => void (release = holdSound(PATH)));
  render(130, "native");
  act(() => release());
  expect(lastSrc()).toBe("file?v=130");
});

it("a file changed by another program reloads from the same moment", () => {
  render(100, "native");
  render(150, "native");
  expect(lastSrc()).toBe("file?v=150");
  expect(el.log).toEqual(["pause", "remove src", "load"]);
  act(() => api!.loaded(el as unknown as HTMLMediaElement));
  expect(seeks).toEqual([312]);
});

it("a copy that can't be made again for a changed file reports the failure", async () => {
  render(100, "converted");
  prepareResult = () => Promise.reject(new Error("no decoder"));
  const error = vi.spyOn(console, "error").mockImplementation(() => {});
  let release = (_v?: number) => {};
  act(() => void (release = holdSound(PATH)));
  act(() => release(200));
  await settle();
  expect(failed).toBe(1);
  expect(error).toHaveBeenCalled();
  error.mockRestore();
});

it("nothing is held while the copy is still being made, and an unmounted player answers no hold", () => {
  render(100, "converting");
  holdSound(PATH)(200);
  expect(el.log).toEqual([]);
  render(200, "converting");
  expect(api!.version).toBe(200);
  act(() => root?.unmount());
  root = null;
  holdSound(PATH)(300);
  expect(el.log).toEqual([]);
});
