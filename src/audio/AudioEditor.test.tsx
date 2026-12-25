// The real audio editor (in a minimal DOM): Save stays off for an unchanged sound, Trim silence is
// one undo step, Ctrl+Z / Ctrl+Y take it back and forth, and Enter saves with the edit.
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, installMiniDom, MiniElement } from "../test/miniDom";
import type { AudioAnalysis, AudioEdit, Entry } from "../lib/types";

const analysis: AudioAnalysis = {
  info: { sampleRate: 44100, channels: 2, bits: 16, lossless: true, codec: "flac", frames: 441000, title: null, artist: null, album: null },
  duration: 10,
  peaks: [],
  loudness: -20,
  peakDb: -6,
  truePeakDb: -5.5,
};
const exported: { edit: AudioEdit; format: string | null; output: unknown }[] = [];
vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("../lib/api", () => ({
  analyzeAudio: () => Promise.resolve(analysis),
  cancelAnalysis: () => Promise.resolve(null),
  onAudioAnalysisProgress: () => Promise.resolve(() => {}),
  audioNormalizeGain: () => Promise.resolve({ gainDb: 6, loudness: -20, peakDb: -6, truePeakDb: -5.5 }),
  audioSilenceBounds: () => Promise.resolve({ start: 1, end: 9 }),
  cancelAudio: () => Promise.resolve(null),
  cancelVideoExport: () => Promise.resolve(null),
  exportAudio: (_p: string, edit: AudioEdit, format: string | null, _r: boolean, output: unknown) => {
    exported.push({ edit, format, output });
    return new Promise(() => {});
  },
  ffmpegStatus: () => Promise.resolve({ available: false, path: null, version: null }),
  getEditSettings: () => Promise.resolve({ replaceOriginal: false, outputSubfolder: "Edited" }),
  onAudioExportProgress: () => Promise.resolve(() => {}),
  onAudioProgress: () => Promise.resolve(() => {}),
  prepareAudio: () => new Promise(() => {}),
  updateEditSettings: () => Promise.resolve(null),
}));
// Canvas drawing is the browser's; the editor's logic is what is tested here.
vi.mock("./Waveform", () => ({ default: () => <div className="waveform" /> }));

const dom = installMiniDom();
// The <audio> element: paused, at the start.
Object.assign(MiniElement.prototype, { pause() {}, paused: true, currentTime: 0 });
const { default: AudioEditor } = await import("./AudioEditor");

const entry: Entry = { path: "C:\\m\\song.flac", name: "song.flac", kind: "audio", ext: "flac", size: 1, modifiedMs: 1, sortKey: "song.flac" };

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  exported.length = 0;
});

const settle = async () => {
  await act(async () => {
    for (let i = 0; i < 4; i++) await Promise.resolve();
  });
};
const button = (text: string): MiniElement => {
  const found = findAll(dom.container, (el) => el.localName === "button" && el.textContent.trim() === text);
  if (!found[0]) throw new Error(`no ${text} button`);
  return found[0];
};
const disabled = (el: MiniElement) => el.getAttribute("disabled") !== null || (el as unknown as { disabled?: boolean }).disabled === true;
const kept = () => findAll(dom.container, (el) => el.getAttribute("title")?.startsWith("The part that is saved") ?? false)[0]?.textContent;

async function mount() {
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<AudioEditor entry={entry} onClose={() => {}} onMessage={() => {}} />));
  await settle();
}

it("keeps Save off until something changes, and undoes Trim silence", async () => {
  await mount();
  expect(disabled(button("Save sound"))).toBe(true);
  expect(disabled(button("Undo"))).toBe(true);
  expect(kept()).toBe("0:00.000 – 0:10.000");

  act(() => dom.pressKey("T", { shift: true }));
  await settle();
  expect(kept()).toBe("0:01.000 – 0:09.000");
  expect(disabled(button("Save sound"))).toBe(false);
  expect(disabled(button("Undo"))).toBe(false);

  act(() => dom.pressKey("z", { ctrl: true }));
  expect(kept()).toBe("0:00.000 – 0:10.000");
  expect(disabled(button("Save sound"))).toBe(true);
  act(() => dom.pressKey("y", { ctrl: true }));
  expect(kept()).toBe("0:01.000 – 0:09.000");
});

it("Enter saves the edit with the chosen options; without output choices", async () => {
  await mount();
  act(() => emit(button("Normalize"), "click"));
  act(() => dom.pressKey("Enter"));
  await settle();
  expect(exported).toHaveLength(1);
  expect(exported[0].edit).toMatchObject({ start: 0, end: null, normalize: true, cuts: [] });
  expect(exported[0].format).toBeNull();
  expect(exported[0].output).toBeNull();
});
