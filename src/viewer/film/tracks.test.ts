import { expect, it } from "vitest";
import { DEFAULT_FILM_PREFS, parseFilmPrefs } from "./filmPrefs";
import { audioOptions, chaptersOf, deviceOptions, subtitleOptions, subtitleTrack, type FilmTrack } from "./tracks";

const tracks: FilmTrack[] = [
  { id: 1, type: "video", codec: "hevc" },
  { id: 1, type: "audio", lang: "eng", codec: "truehd", "codec-profile": "Dolby TrueHD + Dolby Atmos", "demux-channel-count": 8, "demux-channels": "7.1", default: true },
  { id: 2, type: "audio", lang: "dan", codec: "aac", "demux-channel-count": 2, "demux-channels": "stereo" },
  { id: 3, type: "audio", lang: "eng", codec: "ac3", title: "Commentary", "demux-channel-count": 2, "demux-channels": "stereo" },
  { id: 1, type: "sub", lang: "dan", codec: "hdmv_pgs_subtitle" },
  { id: 2, type: "sub", lang: "eng", codec: "subrip", forced: true, default: true },
  { id: 3, type: "sub", codec: "subrip", external: true, "external-filename": "C:/Film/Film.da.srt" },
];

it("names sound tracks as the webview player does, commentaries without a language to remember", () => {
  expect(audioOptions(tracks).map((o) => [o.key, o.label, o.lang])).toEqual([
    ["a:1", "English · Dolby TrueHD 7.1 · Atmos (5.1/7.1 bed)", "en"],
    ["a:2", "Dansk · AAC stereo", "da"],
    ["a:3", "English · Dolby Digital stereo · Commentary", null],
  ]);
});

it("offers picture subtitles too, and leaves files to their own entries", () => {
  expect(subtitleOptions(tracks).map((o) => [o.key, o.label, o.forcedDefault])).toEqual([
    ["t:1", "Dansk (built-in)", false],
    ["t:2", "English (built-in) · forced", true],
  ]);
});

it("finds a subtitle file's track by its path, whichever slashes and case it comes back with", () => {
  expect(subtitleTrack("t:2", tracks)).toBe(2);
  expect(subtitleTrack("f:c:\\film\\film.da.srt", tracks)).toBe(3);
  expect(subtitleTrack("f:c:\\film\\other.srt", tracks)).toBeNull();
});

it("ends a chapter where the next one starts", () => {
  expect(chaptersOf([{ time: 0, title: "Start" }, { time: 60 }], 100)).toEqual([
    { start: 0, end: 60, title: "Start" },
    { start: 60, end: 100, title: null },
  ]);
});

it("lists each sound device once, Windows' own choice first", () => {
  const list = [{ name: "auto", description: "Autoselect device" }, { name: "wasapi/{1}", description: "Speakers" }, { name: "openal", description: "Default (openal)" }];
  expect(deviceOptions(list)).toEqual([{ value: "auto", label: "Windows' default" }, { value: "wasapi/{1}", label: "Speakers" }]);
});

it("keeps stored film settings of the right type only", () => {
  expect(parseFilmPrefs(null)).toEqual(DEFAULT_FILM_PREFS);
  expect(parseFilmPrefs('{"device":"wasapi/x","passthrough":"yes","junk":1}')).toEqual({ ...DEFAULT_FILM_PREFS, device: "wasapi/x" });
  expect(parseFilmPrefs("null")).toEqual(DEFAULT_FILM_PREFS);
});
