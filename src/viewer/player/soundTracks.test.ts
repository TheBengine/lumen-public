import { describe, expect, it } from "vitest";
import type { ProbeAudio } from "../../lib/api";
import { keepsSoundWhilePreparing, nativeName, soundOptions, startingSound, type AudioTrackLike } from "./soundTracks";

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

const el = (over: Partial<AudioTrackLike> = {}): AudioTrackLike => ({ id: "", label: "", language: "", enabled: false, ...over });

// A remux: TrueHD 7.1 (default), AC-3 commentary, AAC stereo.
const truehd = track({ index: 1, order: 0, codec: "TrueHD", channels: 8, layout: "7.1", isDefault: true, webPlayable: false, language: "eng" });
const ac3 = track({ index: 2, order: 1, codec: "AC-3", channels: 6, layout: "5.1(side)", webPlayable: false, title: "Commentary" });
const aac = track({ index: 3, order: 2, language: "dan" });
const probed = [truehd, ac3, aac];

describe("soundOptions", () => {
  it("offers every probed track; FFmpeg prepares the ones the webview can't play", () => {
    const opts = soundOptions(probed, [el(), el(), el()], false);
    expect(opts.map((o) => [o.key, o.stream, o.native, o.playable])).toEqual([
      ["s:1", 1, 0, false],
      ["s:2", 2, 1, false],
      ["s:3", 3, 2, true],
    ]);
    expect(opts[0].name).toBe("Dolby TrueHD 7.1");
  });

  it("maps to the element's list of playable tracks when it lists only those", () => {
    expect(soundOptions(probed, [el()], false).map((o) => o.native)).toEqual([null, null, 0]);
  });

  it("keeps every track of a converted copy, all switched on the element", () => {
    const opts = soundOptions(probed, [el(), el(), el()], true);
    expect(opts.map((o) => [o.key, o.native, o.playable])).toEqual([
      ["s:1", 0, true],
      ["s:2", 1, true],
      ["s:3", 2, true],
    ]);
  });

  it("falls back to the element's own list when the copy and the probe disagree", () => {
    const opts = soundOptions(probed, [el({ label: "SoundHandler", language: "en" })], true);
    expect(opts).toEqual([{ key: "n:0", label: "English", stream: null, native: 0, playable: true, name: "English", codec: "", lang: "en" }]);
    expect(soundOptions([], [], false)).toEqual([]);
  });

  it("names element tracks by title, then language, then number", () => {
    expect(nativeName(el({ label: "Director" }), 0)).toBe("Director");
    expect(nativeName(el({ label: "VideoHandler", language: "da" }), 0)).toBe("Dansk");
    expect(nativeName(el(), 2)).toBe("Track 3");
  });
});

describe("startingSound", () => {
  it("prepares a default track the webview can't play", () => {
    expect(startingSound(probed, [])).toEqual({ wait: false, choose: "s:1" });
  });
  it("waits for the element's list before switching a playable default on", () => {
    const list = [track({ index: 1, order: 0 }), track({ index: 2, order: 1, isDefault: true })];
    expect(startingSound(list, [])).toEqual({ wait: true });
    expect(startingSound(list, [el({ enabled: true }), el()])).toEqual({ wait: false, choose: "s:2" });
    expect(startingSound(list, [el(), el({ enabled: true })])).toEqual({ wait: false, choose: null });
  });
  it("starts in the language chosen last when the file has it, but not with a commentary", () => {
    expect(startingSound(probed, [el(), el(), el()], "da")).toEqual({ wait: false, choose: "s:3" });
    expect(startingSound(probed, [], "sv")).toEqual({ wait: false, choose: "s:1" });
    const danish = track({ index: 4, order: 0, language: "dan", title: "Commentary" });
    expect(startingSound([danish, track({ index: 5, order: 1, language: "eng", isDefault: true, webPlayable: false })], [], "da")).toEqual({ wait: false, choose: "s:5" });
    expect(soundOptions([danish], [el()], false)[0].lang).toBeNull();
  });
  it("prefers the default among several tracks in that language", () => {
    const list = [track({ index: 1, order: 0, language: "dan", webPlayable: false }), track({ index: 2, order: 1, language: "dan", isDefault: true, webPlayable: false })];
    expect(startingSound(list, [], "da")).toEqual({ wait: false, choose: "s:2" });
  });
  it("does nothing without sound", () => {
    expect(startingSound([], [])).toEqual({ wait: false, choose: null });
  });
});

describe("keepsSoundWhilePreparing", () => {
  const [hd, , stereo] = soundOptions(probed, [el(), el(), el({ enabled: true })], false);
  it("keeps a playable track heard until the new one is ready", () => {
    expect(keepsSoundWhilePreparing(stereo, false)).toBe(true);
  });
  it("keeps the element quiet for the starting track or after a silent one", () => {
    expect(keepsSoundWhilePreparing(stereo, true)).toBe(false);
    expect(keepsSoundWhilePreparing(hd, false)).toBe(false);
    expect(keepsSoundWhilePreparing(undefined, false)).toBe(false);
  });
});
