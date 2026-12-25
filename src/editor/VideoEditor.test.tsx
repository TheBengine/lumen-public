// The real video editor under the real React reconciler (in a minimal DOM): keys mark, split, cut
// out, undo and save, and leaving while saving stops the export.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { findAll, installMiniDom, type MiniElement } from "../test/miniDom";
import type { Entry } from "../lib/types";
import type { VideoEdit } from "./videoEdit";

const calls = {
  exports: [] as VideoEdit[],
  cancels: 0,
  frames: [] as { seconds: number; label: string }[],
  finish: null as null | ((v: unknown) => void),
  /** Whether the probed video's sound can be copied as it is. */
  soundCopyable: true,
};
vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("../lib/api", () => ({
  analyzeAudio: () => new Promise(() => {}),
  cancelAnalysis: () => Promise.resolve(null),
  cancelVideo: () => Promise.resolve(null),
  cancelVideoExport: () => {
    calls.cancels++;
    return Promise.resolve(null);
  },
  exportVideo: (_path: string, edit: VideoEdit) => {
    calls.exports.push(edit);
    return new Promise((resolve) => (calls.finish = resolve));
  },
  getEditSettings: () => Promise.resolve({ replaceOriginal: false, outputSubfolder: "Redigeret" }),
  onVideoExportProgress: () => Promise.resolve(() => {}),
  onVideoProgress: () => Promise.resolve(() => {}),
  prepareVideo: () => new Promise(() => {}),
  saveVideoFrame: (_p: string, seconds: number, _r: unknown, label: string) => {
    calls.frames.push({ seconds, label });
    return Promise.resolve("C:\\v\\Screenshots\\clip.png");
  },
  updateEditSettings: () => Promise.resolve(null),
  videoEditProbe: () => Promise.resolve({ fps: 25, hdr: null, sound: "ok", losslessVideo: true, losslessSound: calls.soundCopyable }),
  videoKeyframe: () => Promise.resolve(1.6),
  videoStrip: () => new Promise(() => {}),
}));
vi.mock("./GlPreview", () => ({ default: () => <div className="gl-preview" />, WEBGL2_UNAVAILABLE: "no webgl" }));
vi.mock("./CropFrame", () => ({ default: () => null }));
vi.mock("./EditPanel", () => ({ default: () => <div className="edit-panel" />, keepFocus: {} }));
vi.mock("../audio/Waveform", () => ({ default: () => null }));

const dom = installMiniDom();
const { default: VideoEditor } = await import("./VideoEditor");
const { emit } = await import("../test/miniDom");

const entry: Entry = { path: "C:\\v\\clip.mp4", name: "clip.mp4", kind: "video", ext: "mp4", size: 1e7, modifiedMs: 1, sortKey: "clip.mp4" };

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  // Forgotten and reset before the unmount: a failure there must not fail the tests after it too.
  const mounted = root;
  root = null;
  calls.exports.length = 0;
  calls.frames.length = 0;
  calls.cancels = 0;
  calls.finish = null;
  calls.soundCopyable = true;
  act(() => mounted?.unmount());
});

const flush = () => act(async () => {});

/** Mounts the editor on a 10 s, 25 fps video and loads it. */
async function mount() {
  const messages: string[] = [];
  const state = { closed: 0, busy: [] as boolean[] };
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() =>
    root!.render(
      <VideoEditor
        entry={entry}
        onClose={() => void state.closed++}
        onMessage={(m) => void messages.push(m)}
        onBusy={(b) => void state.busy.push(b)}
      />,
    ),
  );
  const v = findAll(dom.container, (el) => el.localName === "video")[0] as MiniElement & Record<string, unknown>;
  Object.assign(v, {
    videoWidth: 640,
    videoHeight: 360,
    duration: 10,
    currentTime: 0,
    paused: true,
    play: () => Promise.resolve(),
    pause() {},
    load() {},
  });
  act(() => void emit(v, "loadedmetadata"));
  await flush();
  return { v, messages, state };
}

const press = (key: string, mods: { ctrl?: boolean; shift?: boolean } = {}) => act(() => dom.pressKey(key, mods));
const fields = () => findAll(dom.container, (el) => el.localName === "input" && el.className.includes("time-field"));
const handles = () => findAll(dom.container, (el) => el.className === "trim-handle");

describe("timeline", () => {
  it("dims what is cut out", async () => {
    const { gaps } = await import("./videoEdit");
    expect(
      gaps(
        [
          { start: 1, end: 3 },
          { start: 5, end: 10 },
        ],
        10,
      ),
    ).toEqual([
      { start: 0, end: 1 },
      { start: 3, end: 5 },
    ]);
    expect(gaps([{ start: 0, end: 10 }], 10)).toEqual([]);
  });
});

describe("video editor", () => {
  it("marks on frames and saves a lossless cut with Ctrl+S", async () => {
    await mount();
    press("ArrowRight");
    press("ArrowRight");
    press("i");
    press("ArrowRight", { shift: true });
    press("o");
    expect(fields().map((f) => f.value)).toEqual(["0:02.000", "0:07.040"]);
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports).toHaveLength(1);
    expect(calls.exports[0]).toMatchObject({ start: 2, end: 7.04, lossless: true, segments: [] });
    expect(calls.exports[0].end).toBeCloseTo(7.04, 9);
  });

  it("cuts losslessly with a sound that can't be copied, also once the sound is removed", async () => {
    calls.soundCopyable = false;
    await mount();
    press("ArrowRight");
    press("i");
    const quality = () => findAll(dom.container, (el) => el.localName === "select").find((el) => el.options.some((o) => o.value === "lossless"))!;
    expect(quality().value).toBe("lossless");
    const sound = findAll(dom.container, (el) => el.localName === "select").find((el) => el.options.some((o) => o.value === "off"))!;
    sound.value = "off";
    act(() => void emit(sound, "change"));
    expect(quality().value).toBe("lossless");
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports[0]).toMatchObject({ start: 1, mute: true, lossless: true });
  });

  it("copies the picture of a cut whose sound can't be copied, and re-encodes it when asked to", async () => {
    calls.soundCopyable = false;
    await mount();
    press("ArrowRight");
    press("i");
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports[0]).toMatchObject({ start: 1, mute: false, lossless: true });
    await act(async () => calls.finish?.({ output: "C:\\v\\Redigeret\\clip.mp4", replaced: false, soundLeftOut: false, reencoded: false }));
    const quality = findAll(dom.container, (el) => el.localName === "select").find((el) => el.options.some((o) => o.value === "lossless"))!;
    quality.value = "encode";
    act(() => void emit(quality, "change"));
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports[1]).toMatchObject({ start: 1, mute: false, lossless: false });
  });

  it("splits, cuts out the middle and undoes", async () => {
    await mount();
    for (let i = 0; i < 5; i++) press("ArrowRight");
    press("s"); // split at 5 s
    press("Home");
    press("ArrowRight");
    press("ArrowRight");
    press("s"); // split at 2 s
    expect(handles()).toHaveLength(6);
    press("ArrowRight"); // 3 s, in the middle part
    press("Delete");
    expect(handles()).toHaveLength(4);
    press("r");
    press("z", { ctrl: true }); // the rotation
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports[0]).toMatchObject({ start: 0, end: null, lossless: true });
    expect(calls.exports[0].segments).toEqual([
      { start: 0, end: 2 },
      { start: 5, end: 10 },
    ]);
    expect(calls.exports[0].recipe.rotate).toBe(0);
  });

  it("does nothing to save while nothing changed, and Reset can be undone", async () => {
    await mount();
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports).toHaveLength(0);
    press("ArrowRight");
    press("i");
    const reset = findAll(dom.container, (el) => el.localName === "button" && el.textContent === "Reset")[0];
    act(() => void emit(reset, "click"));
    expect(fields()[0].value).toBe("0:00.000");
    press("z", { ctrl: true });
    expect(fields()[0].value).toBe("0:01.000");
  });

  it("saves the shown frame with Ctrl+E", async () => {
    const { messages } = await mount();
    press("ArrowRight");
    press("e", { ctrl: true });
    await flush();
    expect(calls.frames).toEqual([{ seconds: 1, label: "00-00-01.000" }]);
    expect(messages).toContain("Saved the frame to Screenshots");
  });

  it("stops the export when it is left while saving, and says when it is busy", async () => {
    const { state } = await mount();
    press("ArrowRight");
    press("i");
    press("s", { ctrl: true });
    await flush();
    expect(state.busy).toEqual([true]);
    press("Escape"); // ignored while saving
    expect(state.closed).toBe(0);
    act(() => root?.unmount());
    root = null;
    expect(calls.cancels).toBe(1);
    expect(state.busy).toEqual([true, false]);
  });

  it("keeps the pitch at another speed unless told not to", async () => {
    await mount();
    const speedSelect = findAll(dom.container, (el) => el.localName === "select").find((el) => el.options.some((o) => o.value === "2"))!;
    speedSelect.value = "2";
    act(() => void emit(speedSelect, "change"));
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports[0]).toMatchObject({ speed: 2, keepPitch: true });
  });

  it("saves a GIF of the kept part", async () => {
    const { messages } = await mount();
    const format = findAll(dom.container, (el) => el.localName === "select").find((el) => el.options.some((o) => o.value === "gif"))!;
    format.value = "gif";
    act(() => void emit(format, "change"));
    expect(findAll(dom.container, (el) => el.localName === "button" && el.textContent === "Save GIF")).toHaveLength(1);
    press("s", { ctrl: true });
    await flush();
    expect(calls.exports[0]).toMatchObject({ gif: { edge: 480, fps: 15 }, mute: true, lossless: false, start: 0, end: null });
    await act(async () => calls.finish?.({ output: "C:\v\Redigeret\clip.gif", replaced: false, soundLeftOut: false }));
    expect(messages).toContain("Saved the GIF to Redigeret");
  });

  it("reports a sound track that was left out", async () => {
    const { messages } = await mount();
    press("ArrowRight");
    press("i");
    press("s", { ctrl: true });
    await flush();
    await act(async () => calls.finish?.({ output: "C:\\v\\Redigeret\\clip.mp4", replaced: false, soundLeftOut: true }));
    expect(messages).toContain("Saved the video to Redigeret without sound: Windows can't convert this sound track");
  });
});
