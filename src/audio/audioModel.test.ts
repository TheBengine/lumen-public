import { describe, expect, it } from "vitest";
import type { AudioInfo } from "../lib/types";
import {
  addCut,
  audioEdit,
  bylineText,
  channelChoices,
  clampTrim,
  clock,
  clockMs,
  describeAudio,
  emptyHistory,
  estimateBytes,
  followView,
  hzPosition,
  hzText,
  isAudioUnchanged,
  keepOnly,
  keptBefore,
  keptLength,
  keptRanges,
  nextInQueue,
  nextRepeat,
  normalizeCuts,
  normalizeGainDb,
  playFrom,
  previewGain,
  pushHistory,
  qualityChoices,
  rateChoices,
  redoHistory,
  sameAsFormat,
  savesNothing,
  scrollView,
  setEdge,
  sizeText,
  streamCopyKind,
  trackText,
  undoHistory,
  zoomView,
} from "./audioModel";

const opts = { gainDb: 0, normalize: false, fadeIn: 0, fadeOut: 0, speed: 1 };
const info = (o: Partial<AudioInfo> = {}): AudioInfo => ({
  sampleRate: 44100,
  channels: 2,
  bits: 16,
  lossless: true,
  codec: "flac",
  frames: null,
  title: null,
  artist: null,
  album: null,
  ...o,
});

it("normalize matches the backend's rule", () => {
  expect(normalizeGainDb(-20, -10)).toBe(6);
  expect(normalizeGainDb(-20, -3)).toBe(2);
  expect(normalizeGainDb(-8, -0.5)).toBe(-6);
  expect(normalizeGainDb(null, -100)).toBe(0);
  expect(normalizeGainDb(-20, null)).toBe(6);
});

describe("trim", () => {
  it("stays inside and keeps a minimum length", () => {
    expect(clampTrim({ start: -1, end: 99 }, 10)).toEqual({ start: 0, end: 10 });
    expect(setEdge({ start: 2, end: 6 }, "start", 8, 10)).toEqual({ start: 5.95, end: 6 });
    expect(setEdge({ start: 2, end: 6 }, "end", 1, 10).end).toBeCloseTo(2.05);
  });
  it("sends the end only before the end of the sound", () => {
    expect(audioEdit({ start: 0, end: 10 }, 10, opts).end).toBeNull();
    expect(audioEdit({ start: 1, end: 5 }, 10, opts)).toMatchObject({ start: 1, end: 5, cuts: [] });
    expect(isAudioUnchanged(audioEdit({ start: 0, end: 10 }, 10, opts))).toBe(true);
    expect(isAudioUnchanged(audioEdit({ start: 0, end: 10 }, 10, { ...opts, normalize: true }))).toBe(false);
    expect(isAudioUnchanged(audioEdit({ start: 0, end: 10 }, 10, opts, [[2, 3]]))).toBe(false);
    expect(isAudioUnchanged(audioEdit({ start: 0, end: 10 }, 10, { ...opts, limit: true }))).toBe(false);
  });
});

describe("cuts", () => {
  const trim = { start: 0, end: 10 };
  it("are sorted, merged and never leave slivers", () => {
    expect(normalizeCuts([[5, 6], [2, 3]], trim)).toEqual([[2, 3], [5, 6]]);
    expect(normalizeCuts([[2, 4], [3, 5]], trim)).toEqual([[2, 5]]);
    // 4.02 is closer than 50 ms to the previous cut: the sliver joins it.
    expect(normalizeCuts([[2, 4], [4.02, 5]], trim)).toEqual([[2, 5]]);
    expect(normalizeCuts([[9, 9.98]], trim)).toEqual([[9, 10]]);
    expect(normalizeCuts([[-1, 0.5], [12, 13]], { start: 1, end: 10 })).toEqual([]);
  });
  it("kept parts, length and the joined timeline", () => {
    const cuts: [number, number][] = [[2, 3], [5, 6]];
    expect(keptRanges(trim, cuts)).toEqual([[0, 2], [3, 5], [6, 10]]);
    expect(keptLength(trim, cuts)).toBe(8);
    expect(keptBefore(4, trim, cuts)).toBe(3);
    expect(keptBefore(5.5, trim, cuts)).toBe(4);
  });
  it("adding one: inside, at an edge, or everything", () => {
    expect(addCut(trim, [], { start: 4, end: 5 })).toEqual({ trim, cuts: [[4, 5]] });
    expect(addCut(trim, [], { start: 0, end: 2 })).toEqual({ trim: { start: 2, end: 10 }, cuts: [] });
    expect(addCut(trim, [], { start: 8, end: 10 })).toEqual({ trim: { start: 0, end: 8 }, cuts: [] });
    expect(addCut(trim, [], { start: 0, end: 10 })).toBeNull();
    expect(keepOnly([[4, 5], [8, 9]], { start: 3, end: 6 }, 10)).toEqual({ trim: { start: 3, end: 6 }, cuts: [[4, 5]] });
  });
  it("playing jumps over them and stops at the end", () => {
    const cuts: [number, number][] = [[2, 3]];
    expect(playFrom(1, trim, cuts)).toBe(1);
    expect(playFrom(2.5, trim, cuts)).toBe(3);
    expect(playFrom(10, trim, cuts)).toBeNull();
    expect(playFrom(-1, { start: 1, end: 10 }, [])).toBe(1);
    expect(playFrom(9.5, trim, [[9, 10]])).toBeNull();
  });
});

describe("previewGain", () => {
  it("applies level and fades in source time", () => {
    const e = audioEdit({ start: 2, end: 10 }, 10, { ...opts, gainDb: -6, fadeIn: 1, fadeOut: 1, speed: 2 });
    expect(previewGain(e, 10, 2, 0)).toBeCloseTo(0);
    expect(previewGain(e, 10, 6, 0)).toBeCloseTo(0.501, 2);
    expect(previewGain(e, 10, 3, 0)).toBeCloseTo(0.501 * 0.5, 2); // halfway through a 2 s (source) fade
    expect(previewGain(audioEdit({ start: 0, end: 10 }, 10, { ...opts, normalize: true }), 10, 5, 6)).toBeCloseTo(1.995, 2);
  });
  it("is silent outside the kept part and inside cuts", () => {
    const e = audioEdit({ start: 2, end: 8 }, 10, opts, [[4, 5]]);
    expect(previewGain(e, 10, 1, 0)).toBe(0);
    expect(previewGain(e, 10, 8.1, 0)).toBe(0);
    expect(previewGain(e, 10, 4.5, 0)).toBe(0);
    expect(previewGain(e, 10, 3, 0)).toBe(1);
  });
  it("fades over the joined parts", () => {
    // 1 s fade-out over [0, 4) + [6, 10) minus nothing: the last second is 9–10.
    const e = audioEdit({ start: 0, end: 10 }, 10, { ...opts, fadeOut: 1 }, [[4, 6]]);
    expect(previewGain(e, 10, 9.5, 0)).toBeCloseTo(0.5, 5);
    const f = audioEdit({ start: 0, end: 10 }, 10, { ...opts, fadeIn: 2 }, [[0.5, 9]]);
    // Kept: [0, 0.5) and [9, 10): at 9.5 s one second of sound has played.
    expect(previewGain(f, 10, 9.5, 0)).toBeCloseTo(0.5, 5);
  });
});

describe("formats", () => {
  it("same as source mirrors the backend", () => {
    expect(sameAsFormat("MP3", false)).toBe("mp3");
    expect(sameAsFormat("ogg", false)).toBe("opus");
    expect(sameAsFormat("m4a", true)).toBe("flac");
    expect(sameAsFormat("aiff", true)).toBe("wav");
    expect(sameAsFormat("wma", false)).toBe("aac");
  });
  it("an unchanged sound in its own format saves nothing", () => {
    const e = audioEdit({ start: 0, end: 10 }, 10, opts);
    expect(savesNothing(e, "", "flac", true)).toBe(true);
    expect(savesNothing(e, "flac", "flac", true)).toBe(true);
    expect(savesNothing(e, "aac", "m4a", false)).toBe(true);
    expect(savesNothing(e, "mp3", "flac", true)).toBe(false);
    expect(savesNothing(e, "", "ogg", false)).toBe(false);
    expect(savesNothing(audioEdit({ start: 1, end: 10 }, 10, opts), "", "flac", true)).toBe(false);
  });
  it("which trims are cut without re-encoding", () => {
    expect(streamCopyKind("MP3", "mp3", "mp3", false)).toBe("mp3");
    expect(streamCopyKind("m4a", "aac", "aac", true)).toBe("ffmpeg");
    expect(streamCopyKind("m4a", "aac", "aac", false)).toBeNull();
    expect(streamCopyKind("m4a", "alac", "aac", true)).toBeNull();
    expect(streamCopyKind("ogg", "vorbis", "opus", true)).toBeNull();
    expect(streamCopyKind("opus", "opus", "opus", true)).toBe("ffmpeg");
  });
  it("quality, channel and rate choices", () => {
    expect(qualityChoices("mp3", info()).map((c) => c.label)[0]).toBe("320 kbit/s");
    expect(qualityChoices("mp3", info())[1].set).toEqual({ bitrateKbps: 256 });
    expect(qualityChoices("opus", info({ channels: 1 }))[0].label).toBe("128 kbit/s");
    expect(qualityChoices("mp3", info({ channels: 1 }))).toEqual([{ value: "", label: "128 kbit/s (most for mono)" }]);
    expect(qualityChoices("mp3", info(), 1)).toHaveLength(1);
    expect(estimateBytes("mp3", {}, info({ channels: 1 }), 60)).toBe(960_000);
    expect(qualityChoices("wav", info({ codec: "pcm_f32le", bits: 32 }))[0].label).toBe("32-bit float (as the source)");
    expect(qualityChoices("flac", info({ bits: 24 }))[0].label).toBe("24-bit (as the source)");
    expect(channelChoices("mp3", info({ channels: 6 })).map((c) => c.label)).toEqual(["Stereo (as the source)", "Mono"]);
    expect(channelChoices("flac", info({ channels: 6 })).map((c) => c.value)).toEqual(["", "1", "2"]);
    expect(channelChoices("flac", info({ channels: 1 }))).toHaveLength(1);
    expect(rateChoices("opus", info())).toEqual([]);
    expect(rateChoices("mp3", info({ sampleRate: 96000 })).map((c) => c.label)).toEqual(["48 kHz (as the source)", "44.1 kHz"]);
  });
  it("size estimates", () => {
    expect(estimateBytes("mp3", {}, info(), 60)).toBe(2_400_000);
    expect(estimateBytes("mp3", { bitrateKbps: 128 }, info(), 60)).toBe(960_000);
    expect(estimateBytes("wav", {}, info(), 1)).toBe(176_400);
    expect(estimateBytes("wav", { channels: 1, bits: 24 }, info(), 1)).toBe(132_300);
    expect(sizeText(960_000)).toBe("960 KB");
    expect(sizeText(2_400_000)).toBe("2.4 MB");
    expect(sizeText(42_000_000)).toBe("42 MB");
  });
});

it("describeAudio", () => {
  expect(describeAudio(info({ bits: 24, sampleRate: 96000 }))).toBe("FLAC · 24-bit · 96 kHz · Stereo");
  expect(describeAudio(info({ codec: "mp3", bits: null, lossless: false, channels: 1, bitrateKbps: 320 }))).toBe("MP3 · 44.1 kHz · Mono · 320 kbit/s");
  expect(describeAudio(info({ codec: "pcm_f32le", bits: 32, sampleRate: 48000, channels: 6 }))).toBe("PCM · 32-bit float · 48 kHz · 6 channels");
  expect(describeAudio(info({ codec: "pcm_f64le", bits: 64, bitrateKbps: 5645 }))).toBe("PCM · 64-bit float · 44.1 kHz · Stereo · 5,645 kbit/s");
});

it("byline and track", () => {
  const tags = {
    title: null, artist: "A", albumArtist: "AA", album: "B", track: 3, trackTotal: 12, disc: 1, discTotal: 2, year: 1997,
    genre: null, composer: null, comment: null, lyrics: null, encoder: null, pictures: 0,
    replayGain: { trackGainDb: null, trackPeak: null, albumGainDb: null, albumPeak: null },
  };
  expect(bylineText({ artist: "A", album: "B", tags })).toBe("A — B (1997)");
  expect(bylineText({ artist: null, album: null, tags: null })).toBe("");
  expect(trackText(tags)).toBe("Track 3 of 12 · Disc 1 of 2");
  expect(trackText({ ...tags, disc: 1, discTotal: 1 })).toBe("Track 3 of 12");
});

it("undo history", () => {
  let h = emptyHistory<number>();
  h = pushHistory(h, 1);
  h = pushHistory(h, 2);
  const u = undoHistory(h, 3)!;
  expect(u.present).toBe(2);
  const r = redoHistory(u.history, u.present)!;
  expect(r.present).toBe(3);
  expect(pushHistory(u.history, 2).future).toEqual([]);
  expect(undoHistory(emptyHistory<number>(), 1)).toBeNull();
});

describe("zoom", () => {
  it("keeps the anchor in place and stays inside", () => {
    expect(zoomView({ start: 0, end: 100 }, 0.5, 50, 100)).toEqual({ start: 25, end: 75 });
    expect(zoomView({ start: 0, end: 100 }, 0.5, 0, 100)).toEqual({ start: 0, end: 50 });
    expect(zoomView({ start: 0, end: 10 }, 0.01, 5, 10).end - zoomView({ start: 0, end: 10 }, 0.01, 5, 10).start).toBe(0.5);
    expect(zoomView({ start: 25, end: 75 }, 4, 50, 100)).toEqual({ start: 0, end: 100 });
    expect(scrollView({ start: 25, end: 75 }, 40, 100)).toEqual({ start: 50, end: 100 });
  });
  it("follows the playhead", () => {
    const v = { start: 0, end: 10 };
    expect(followView(v, 5, 100)).toBe(v);
    expect(followView(v, 12, 100)).toEqual({ start: 11, end: 21 });
  });
});

it("queue", () => {
  expect(nextInQueue(["a", "b", "c"], "a", "off")).toBe("b");
  expect(nextInQueue(["a", "b", "c"], "c", "off")).toBeNull();
  expect(nextInQueue(["a", "b", "c"], "c", "all")).toBe("a");
  expect(nextInQueue(["a"], "a", "all")).toBe("a");
  expect(nextRepeat("off")).toBe("all");
  expect(nextRepeat("all")).toBe("one");
  expect(nextRepeat("one")).toBe("off");
});

it("frequency labels and positions", () => {
  expect(hzText(15_984)).toBe("16.0 kHz");
  expect(hzText(440.4)).toBe("440 Hz");
  expect(hzPosition(20, 20, 20_000)).toBe(100);
  expect(hzPosition(20_000, 20, 20_000)).toBe(0);
  expect(hzPosition(632.46, 20, 20_000)).toBeCloseTo(50, 1);
});

it("clock", () => {
  expect(clock(185.7)).toBe("3:05");
  expect(clock(3723)).toBe("1:02:03");
  expect(clock(NaN)).toBe("0:00");
  expect(clockMs(65.25)).toBe("1:05.250");
});
