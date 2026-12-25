import { expect, it } from "vitest";
import type { MediaProbe, ProbeAudio } from "../lib/api";
import type { AudioAnalysis, AudioInfo, AudioTags } from "../lib/types";
import { audioInfoSections, withProbe } from "./audioInfoSections";

const tags: AudioTags = {
  title: "Song", artist: "Band", albumArtist: "Band", album: "Record", track: 2, trackTotal: 10, disc: null, discTotal: null,
  year: 2001, genre: "Rock", composer: null, comment: null, lyrics: "la", encoder: "LAME3.100", pictures: 1,
  replayGain: { trackGainDb: -6.5, trackPeak: 0.98, albumGainDb: null, albumPeak: null },
};
const info: AudioInfo = {
  sampleRate: 44100, channels: 2, bits: null, lossless: false, codec: "mp3", frames: 441000, framesExact: false,
  bitrateKbps: 320, title: "Song", artist: "Band", album: "Record", tags,
};

it("lists the file, its tags and loudness", () => {
  const analysis: AudioAnalysis = { info, duration: 10, peaks: [], loudness: -9.04, peakDb: -0.2, truePeakDb: 0.4 };
  const s = audioInfoSections(info, analysis, 400_000);
  expect(s.map((x) => x.title)).toEqual(["File", "Tags", "Loudness"]);
  const file = Object.fromEntries(s[0].rows.map((r) => [r.label, r.value]));
  expect(file).toMatchObject({ Format: "MP3 · 44.1 kHz · Stereo · 320 kbit/s", Quality: "Lossy", Length: "0:10", Size: "400 KB", Encoder: "LAME3.100" });
  const t = Object.fromEntries(s[1].rows.map((r) => [r.label, r.value]));
  expect(t).toMatchObject({ Track: "2 of 10", Year: "2001", Pictures: "1" });
  expect(t["Album artist"]).toBeUndefined();
  const l = Object.fromEntries(s[2].rows.map((r) => [r.label, r.value]));
  expect(l).toEqual({ Integrated: "-9.0 LUFS", Peak: "-0.2 dBFS", "True peak": "+0.4 dBTP", "Track gain": "-6.5 dB, peak 0.980" });
});

it("an estimated length before the analysis, and nothing without a reading", () => {
  const s = audioInfoSections({ ...info, tags: null }, null, null);
  expect(s.map((x) => x.title)).toEqual(["File"]);
  expect(s[0].rows.find((r) => r.label === "Length")?.value).toBe("About 0:10");
  expect(audioInfoSections(null, null, 1)).toEqual([]);
});

it("adds FFmpeg's reading: every sound track, the chapters and the codec profile", () => {
  const track = (order: number, over: Partial<ProbeAudio> = {}): ProbeAudio => ({
    index: order, order, codec: "AAC", profile: null, channels: 2, layout: "stereo", sampleRate: 44100, bitrate: 128000,
    language: null, title: null, isDefault: order === 0, atmos: false, webPlayable: true, ...over,
  });
  const probe: MediaProbe = {
    duration: 3600, bitrate: 128000, container: "Matroska", video: null, audio: [track(0), track(1, { language: "deu" })], subtitles: [],
    chapters: [{ start: 0, end: 60, title: null }, { start: 60, end: 120, title: null }],
  };
  const base = audioInfoSections({ ...info, tags: null }, null, null);
  const s = withProbe(base, probe);
  expect(s.map((x) => x.title)).toEqual(["File", "Sound 1 (default)", "Sound 2"]);
  expect(s[0].rows.find((r) => r.label === "Chapters")?.value).toBe("2");
  expect(base[0].rows.find((r) => r.label === "Chapters")).toBeUndefined();
  // One track: no track sections, its profile in File.
  const one = withProbe(base, { ...probe, audio: [track(0, { profile: "HE-AAC" })], chapters: [] });
  expect(one.map((x) => x.title)).toEqual(["File"]);
  expect(one[0].rows.find((r) => r.label === "Codec")?.value).toBe("AAC · HE-AAC");
  expect(withProbe(base, null)).toBe(base);
});
