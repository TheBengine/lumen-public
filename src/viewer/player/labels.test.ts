import { describe, expect, it } from "vitest";
import type { MediaProbe, ProbeAudio } from "../../lib/api";
import {
  audioTrackLabel,
  bitrateText,
  channelsLabel,
  codecLabel,
  defaultAudio,
  embeddedSubLabel,
  hdrText,
  languageLabel,
  mediaBadges,
  nativeTrackIndex,
  normLang,
  probeSections,
  silentCodec,
  soundName,
  soundTrackOsd,
  subtitleOsd,
  videoInfoSections,
} from "./labels";

const track = (over: Partial<ProbeAudio>): ProbeAudio => ({
  index: 1,
  order: 0,
  codec: "AAC",
  profile: null,
  channels: 2,
  layout: "stereo",
  sampleRate: 48000,
  bitrate: 192000,
  language: null,
  title: null,
  isDefault: false,
  atmos: false,
  webPlayable: true,
  ...over,
});

describe("languages", () => {
  it("normalises ISO 639 codes", () => {
    expect(normLang("dan")).toBe("da");
    expect(normLang("ger")).toBe("de");
    expect(normLang("en-US")).toBe("en");
    expect(normLang("und")).toBeNull();
    expect(normLang(null)).toBeNull();
  });
  it("names languages in their own words", () => {
    expect(languageLabel("eng")).toBe("English");
    expect(languageLabel("da")).toBe("Dansk");
    expect(languageLabel("und")).toBeNull();
  });
});

describe("codec and channel names", () => {
  it("names Dolby and DTS codecs", () => {
    expect(codecLabel("E-AC-3")).toBe("Dolby Digital Plus");
    expect(codecLabel("eac3")).toBe("Dolby Digital Plus");
    expect(codecLabel("AC-3")).toBe("Dolby Digital");
    expect(codecLabel("TrueHD")).toBe("Dolby TrueHD");
    expect(codecLabel("DTS", "DTS-HD MA")).toBe("DTS-HD MA");
    expect(codecLabel("DTS", "DTS-HD MA + DTS:X")).toBe("DTS:X");
    expect(codecLabel("DTS")).toBe("DTS");
    expect(codecLabel("pcm_s24le")).toBe("PCM");
    expect(codecLabel("AAC")).toBe("AAC");
  });
  it("names ffprobe's channel layouts", () => {
    expect(channelsLabel(1, "mono")).toBe("Mono");
    expect(channelsLabel(2, "stereo")).toBe("Stereo");
    expect(channelsLabel(6, "5.1(side)")).toBe("5.1");
    expect(channelsLabel(6, "5.1(back)")).toBe("5.1");
    expect(channelsLabel(6, "5.1")).toBe("5.1");
    expect(channelsLabel(6, "unknown6")).toBe("5.1");
    expect(channelsLabel(8, "7.1")).toBe("7.1");
    expect(channelsLabel(8, "7.1(wide)")).toBe("7.1");
    expect(channelsLabel(8, "7.1(wide-side)")).toBe("7.1");
    expect(channelsLabel(3, "2.1")).toBe("2.1");
    expect(channelsLabel(4, "quad")).toBe("Quad");
    expect(channelsLabel(2, "downmix")).toBe("Stereo downmix");
  });
  it("names channels without a layout by their count", () => {
    expect(channelsLabel(1, null)).toBe("Mono");
    expect(channelsLabel(2, null)).toBe("Stereo");
    expect(channelsLabel(6, null)).toBe("5.1");
    expect(channelsLabel(8, null)).toBe("7.1");
    expect(channelsLabel(4, null)).toBe("4 channels");
    expect(channelsLabel(6, "6 channels")).toBe("5.1");
    expect(channelsLabel(2, "unknown")).toBe("Stereo");
  });
  it("keeps a layout without a common name", () => {
    expect(channelsLabel(6, "hexagonal")).toBe("6 channels (hexagonal)");
    expect(channelsLabel(8, "octagonal")).toBe("8 channels (octagonal)");
  });
  it("says the count once for ffprobe's unnamed layouts", () => {
    expect(channelsLabel(4, "4 channels (FL+FR+LFE+BC)")).toBe("4 channels (FL+FR+LFE+BC)");
    expect(channelsLabel(3, "3 channels (FL+FR+BC)")).toBe("3 channels (FL+FR+BC)");
    expect(channelsLabel(6, "6 channels (FL+FR+FC+LFE+BL+BR)")).toBe("6 channels (FL+FR+FC+LFE+BL+BR)");
    expect(channelsLabel(4, "4 channels")).toBe("4 channels");
    expect(channelsLabel(2, "FL+LFE")).toBe("2 channels (FL+LFE)");
  });
  it("calls one channel Mono, whatever its layout", () => {
    expect(channelsLabel(1, "FC")).toBe("Mono");
    expect(channelsLabel(1, "FL")).toBe("Mono");
    expect(channelsLabel(1, "1 channels (FC)")).toBe("Mono");
    expect(channelsLabel(1, "1 channels")).toBe("Mono");
    expect(channelsLabel(1, "unknown")).toBe("Mono");
    for (const layout of [null, "FC", "1 channels (FC)", "unknown", "mono"]) expect(channelsLabel(1, layout)).not.toMatch(/channels/);
  });
  it("puts unnamed layouts into track labels once", () => {
    expect(audioTrackLabel(track({ language: "eng", channels: 4, layout: "4 channels (FL+FR+LFE+BC)" }))).toBe("English · AAC 4 channels (FL+FR+LFE+BC)");
    expect(audioTrackLabel(track({ language: "eng", channels: 1, layout: "FC" }))).toBe("English · AAC mono");
  });
});

describe("track labels", () => {
  it("labels Atmos tracks honestly", () => {
    const a = track({ codec: "E-AC-3", profile: "Dolby Digital Plus + Dolby Atmos", channels: 6, layout: "5.1(side)", language: "eng", atmos: true, webPlayable: false });
    expect(audioTrackLabel(a)).toBe("English · Dolby Digital Plus 5.1 · Atmos (5.1/7.1 bed)");
  });
  it("labels plain tracks", () => {
    expect(audioTrackLabel(track({ language: "dan" }))).toBe("Dansk · AAC stereo");
    expect(audioTrackLabel(track({ order: 2 }))).toBe("Track 3 · AAC stereo");
  });
  it("uses the friendly channel names inside the label", () => {
    expect(soundName(track({ channels: 1, layout: "mono" }))).toBe("AAC mono");
    expect(soundName(track({ codec: "AC-3", channels: 6, layout: "5.1(side)" }))).toBe("Dolby Digital 5.1");
    expect(soundName(track({ codec: "TrueHD", channels: 8, layout: "7.1(wide)" }))).toBe("Dolby TrueHD 7.1");
    expect(soundName(track({ layout: "downmix" }))).toBe("AAC stereo downmix");
    expect(soundName(track({ codec: "FLAC", channels: 6, layout: "hexagonal" }))).toBe("FLAC 6 channels (hexagonal)");
    expect(audioTrackLabel(track({ language: "eng", codec: "E-AC-3", channels: 6, layout: "5.1(side)" }))).toBe("English · Dolby Digital Plus 5.1");
  });
  it("announces a chosen track with its OSD prefix", () => {
    expect(soundTrackOsd(audioTrackLabel(track({ language: "dan" })))).toBe("Sound: Dansk · AAC stereo");
    expect(subtitleOsd("English (built-in)")).toBe("Subtitles: English (built-in)");
    expect(subtitleOsd(null)).toBe("Subtitles off");
  });
  it("adds titles that say something new", () => {
    expect(audioTrackLabel(track({ language: "eng", title: "Director's commentary" }))).toBe("English · AAC stereo · Director's commentary");
    expect(audioTrackLabel(track({ language: "eng", title: "English DD+ 5.1" }))).toBe("English · AAC stereo");
  });
  it("labels embedded subtitles", () => {
    const s = { index: 3, order: 0, codec: "subrip", language: "eng", title: null, isDefault: false, forced: false, text: true };
    expect(embeddedSubLabel(s)).toBe("English (built-in)");
    expect(embeddedSubLabel({ ...s, forced: true, title: "Forced" })).toBe("English (built-in) · forced");
    expect(embeddedSubLabel({ ...s, language: null, title: "Signs" })).toBe("Signs (built-in)");
  });
});

describe("native track mapping", () => {
  const audio = [track({ order: 0, webPlayable: false }), track({ order: 1 }), track({ order: 2 })];
  it("uses the same position when every stream is listed", () => {
    expect(nativeTrackIndex(audio, 1, 3)).toBe(1);
  });
  it("counts only playable streams when only those are listed", () => {
    expect(nativeTrackIndex(audio, 2, 2)).toBe(1);
    expect(nativeTrackIndex(audio, 0, 2)).toBeNull();
  });
  it("gives up when the counts do not match", () => {
    expect(nativeTrackIndex(audio, 1, 0)).toBeNull();
    expect(nativeTrackIndex(audio, 1, 5)).toBeNull();
  });
  it("finds the default stream", () => {
    expect(defaultAudio([track({ order: 0 }), track({ order: 1, isDefault: true })])?.order).toBe(1);
    expect(defaultAudio([track({ order: 0 })])?.order).toBe(0);
    expect(defaultAudio([])).toBeUndefined();
  });
});

describe("details", () => {
  const probe: MediaProbe = {
    duration: 7200,
    bitrate: 40_000_000,
    container: "Matroska",
    video: { codec: "HEVC", profile: "Main 10", width: 3840, height: 2160, displayAspect: 16 / 9, fps: 23.976, bitDepth: 10, bitrate: 35_000_000, hdr: "HDR10", dolbyVisionProfile: null, webPlayable: true },
    audio: [track({ codec: "TrueHD", channels: 8, layout: "7.1", atmos: true, webPlayable: false, isDefault: true }), track({ order: 1, index: 2 })],
    subtitles: [{ index: 3, order: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: null, isDefault: false, forced: false, text: false }],
    chapters: [{ start: 0, end: 10, title: null }],
  };
  it("makes movie-mode badges", () => {
    expect(mediaBadges(probe)).toEqual(["4K", "HDR10", "10-bit", "Atmos", "7.1"]);
  });
  it("builds the info sections", () => {
    const s = probeSections(probe, 1e9);
    expect(s.map((x) => x.title)).toEqual(["File", "Video", "Sound 1 (default)", "Sound 2", "Subtitles"]);
    expect(s[1].rows.find((r) => r.label === "Resolution")?.value).toBe("3840 × 2160");
    expect(s[2].rows.find((r) => r.label === "Atmos")?.value).toBe("Atmos (5.1/7.1 bed)");
    expect(s[2].rows.find((r) => r.label === "Channels")?.value).toBe("7.1");
    expect(s[3].rows.find((r) => r.label === "Channels")?.value).toBe("Stereo");
    expect(s[4].rows[0].value).toContain("picture");
  });
  it("says each channel layout once in the info sections", () => {
    const sound = (a: Partial<ProbeAudio>) => probeSections({ ...probe, audio: [track(a)] }, null)[2].rows.find((r) => r.label === "Channels")?.value;
    expect(sound({ channels: 1, layout: "mono" })).toBe("Mono");
    expect(sound({ channels: 6, layout: "5.1(side)" })).toBe("5.1");
    expect(sound({ channels: 8, layout: "7.1(wide)" })).toBe("7.1");
    expect(sound({ channels: 6, layout: "hexagonal" })).toBe("6 channels (hexagonal)");
    expect(sound({ channels: 4, layout: "4 channels (FL+FR+LFE+BC)" })).toBe("4 channels (FL+FR+LFE+BC)");
    expect(sound({ channels: 1, layout: "FC" })).toBe("Mono");
    const win = videoInfoSections({ duration: 60, bytes: 1e6, bitrate: null, videoCodec: null, width: null, height: null, fps: null, hdr: null, rotation: null, videoBitrate: null, audioCodec: "AAC", channels: 2, sampleRate: 48000, audioBitrate: null });
    expect(win[1].rows.find((r) => r.label === "Channels")?.value).toBe("Stereo");
  });
  it("words bit rates and Dolby Vision", () => {
    expect(bitrateText(24_500_000)).toBe("24.5 Mbit/s");
    expect(bitrateText(640_000)).toBe("640 kbit/s");
    expect(bitrateText(null)).toBeNull();
    expect(hdrText("Dolby Vision", 5)).toContain("profile 5");
    expect(hdrText("Dolby Vision", 8)).toContain("HDR10");
    expect(hdrText("HLG", null)).toBe("HLG");
    expect(hdrText("Dolby Vision", 5, true)).toBe("Dolby Vision profile 5");
  });
  it("knows which Windows-named codecs stay silent", () => {
    expect(silentCodec("Dolby Digital Plus")).toBe("Dolby Digital Plus");
    expect(silentCodec("Dolby Digital (AC-3)")).toBe("Dolby Digital");
    expect(silentCodec("AAC")).toBeNull();
    expect(silentCodec(null)).toBeNull();
  });
});
