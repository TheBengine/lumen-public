// A film's sound track the webview can't play: a lossless one (TrueHD) is ready at once and plays
// as the WAV Rust makes on request; a lossy one (DTS) is decoded into a file first, with a note
// once that takes a moment. Leaving the film lets go of either.
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { installMiniDom } from "../../test/miniDom";
import type { MediaProbe, ProbeAudio, SoundProgress, SoundReady } from "../../lib/api";
import type { Entry } from "../../lib/types";
import type { ProbeState } from "./useMediaProbe";

const calls = { prepared: [] as [string, number][], cancelled: [] as string[] };
let answer: { resolve(r: SoundReady): void; reject(e: unknown): void } | null = null;
let progress: ((e: SoundProgress) => void) | null = null;
vi.mock("../../lib/api", () => ({
  prepareSound: (path: string, stream: number) => {
    calls.prepared.push([path, stream]);
    return new Promise<SoundReady>((resolve, reject) => (answer = { resolve, reject }));
  },
  cancelSound: (path: string) => {
    calls.cancelled.push(path);
    return Promise.resolve(null);
  },
  onSoundProgress: (cb: (e: SoundProgress) => void) => {
    progress = cb;
    return Promise.resolve(() => (progress = null));
  },
  videoInfo: () => new Promise(() => {}),
}));

const dom = installMiniDom();
const { useSoundTracks, PREPARING_NOTE_MS } = await import("./useSoundTracks");

const PATH = "C:\\films\\film.mkv";
const entry: Entry = { path: PATH, name: "film.mkv", kind: "video", ext: "mkv", size: 1, modifiedMs: 77, sortKey: "film.mkv" };
const track = (index: number, codec: string, profile: string | null, webPlayable: boolean, isDefault: boolean): ProbeAudio => ({
  index,
  order: index - 1,
  codec,
  profile,
  channels: 6,
  layout: "5.1(side)",
  sampleRate: 48000,
  bitrate: null,
  language: "eng",
  title: null,
  isDefault,
  atmos: false,
  webPlayable,
});
const probeOf = (audio: ProbeAudio[]): ProbeState => ({ state: "ready", probe: { audio } as MediaProbe });

let tracks: ReturnType<typeof useSoundTracks> | null = null;
const said: string[] = [];
function Harness({ probe }: { probe: ProbeState }) {
  tracks = useSoundTracks({ entry, video: null, probe, source: "native", enabled: true, osd: (t) => void said.push(t) });
  return null;
}

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
beforeEach(() => {
  vi.useFakeTimers();
  calls.prepared.length = 0;
  calls.cancelled.length = 0;
  said.length = 0;
  answer = null;
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  tracks = null;
  vi.useRealTimers();
});
const render = (probe: ProbeState) => {
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<Harness probe={probe} />));
};
const settle = () =>
  act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });

it("a lossless starting track plays at once as a stream, without a note", async () => {
  render(probeOf([track(1, "TrueHD", null, false, true), track(2, "AC-3", null, false, false)]));
  expect(calls.prepared).toEqual([[PATH, 1]]);
  // The element's own sound is off from the start; nothing is announced for the starting track.
  expect([tracks!.ownSoundOff, tracks!.sidecarUrl, tracks!.preparing, said]).toEqual([true, null, null, []]);
  act(() => void vi.advanceTimersByTime(200));
  expect(tracks!.preparing).toBeNull();
  await act(async () => answer!.resolve({ streamed: true }));
  expect(tracks!.sidecarUrl).toBe("http://media.localhost/sound/C%3A%5Cfilms%5Cfilm.mkv?s=1&v=77&w=1");
  expect([tracks!.ownSoundOff, tracks!.preparing, tracks!.selected]).toEqual([true, null, "s:1"]);
  // The time the note would have come passes: still none.
  act(() => void vi.advanceTimersByTime(PREPARING_NOTE_MS * 2));
  expect(tracks!.preparing).toBeNull();
  // Leaving the film lets go of the stream (its decoders stop in Rust).
  act(() => root!.unmount());
  root = null;
  expect(calls.cancelled).toEqual([PATH]);
});

it("a lossy track is decoded first: the note comes after a moment, then its file plays", async () => {
  render(probeOf([track(1, "DTS", "DTS", false, true)]));
  await settle();
  expect(tracks!.preparing).toBeNull();
  act(() => void vi.advanceTimersByTime(PREPARING_NOTE_MS));
  expect(tracks!.preparing).toMatchObject({ stream: 1, percent: 0 });
  act(() => progress!({ path: PATH, stream: 1, percent: 41.6 }));
  expect(tracks!.preparing).toMatchObject({ percent: 42 });
  await act(async () => answer!.resolve({ streamed: false }));
  expect([tracks!.sidecarUrl, tracks!.preparing]).toEqual(["http://media.localhost/sound/C%3A%5Cfilms%5Cfilm.mkv?s=1&v=77", null]);
});

it("progress shows the note before the moment is over, and only for the track being prepared", async () => {
  render(probeOf([track(1, "DTS", "DTS", false, true)]));
  await settle();
  act(() => progress!({ path: PATH, stream: 2, percent: 50 }));
  act(() => progress!({ path: "C:\\other.mkv", stream: 1, percent: 50 }));
  expect(tracks!.preparing).toBeNull();
  act(() => progress!({ path: PATH, stream: 1, percent: 3 }));
  expect(tracks!.preparing).toMatchObject({ stream: 1, percent: 3 });
});

it("switching from a stream to another lossless track asks for that one, and a failure says so", async () => {
  render(probeOf([track(1, "TrueHD", null, false, true), track(2, "DTS", "DTS-HD MA", false, false)]));
  await act(async () => answer!.resolve({ streamed: true }));
  act(() => tracks!.choose("s:2"));
  expect(calls.prepared).toEqual([
    [PATH, 1],
    [PATH, 2],
  ]);
  // The first stream goes on until the second is ready.
  expect(tracks!.sidecarUrl).toContain("s=1&");
  await act(async () => answer!.resolve({ streamed: true }));
  expect(tracks!.sidecarUrl).toBe("http://media.localhost/sound/C%3A%5Cfilms%5Cfilm.mkv?s=2&v=77&w=1");
  act(() => tracks!.choose("s:1"));
  await act(async () => answer!.reject({ kind: "Decode", message: "ffmpeg: no" }));
  expect([tracks!.selected, tracks!.note]).toEqual(["s:2", "Couldn't prepare the Dolby TrueHD sound."]);
});
