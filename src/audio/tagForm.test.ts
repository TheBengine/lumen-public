import { expect, it } from "vitest";
import type { AudioTags } from "../lib/types";
import { draftOf, fieldProblem, isEmptyPatch, patchOf } from "./tagForm";

const tags: AudioTags = {
  title: "Song", artist: "Band", albumArtist: null, album: "Record", track: 2, trackTotal: null, disc: null, discTotal: null,
  year: 2001, genre: null, composer: null, comment: null, lyrics: null, encoder: null, pictures: 0,
  replayGain: { trackGainDb: null, trackPeak: null, albumGainDb: null, albumPeak: null },
};

it("drafts show every field as text", () => {
  const d = draftOf(tags);
  expect(d).toMatchObject({ title: "Song", track: "2", trackTotal: "", year: "2001", genre: "" });
  expect(draftOf(null).title).toBe("");
});

it("a save sends only what changed; emptied fields are removed", () => {
  const before = draftOf(tags);
  expect(isEmptyPatch(patchOf(before, { ...before, title: " Song " }))).toBe(true);
  expect(patchOf(before, { ...before, title: "New", album: "", trackTotal: "10", year: "" })).toEqual({ title: "New", album: "", trackTotal: 10, year: 0 });
});

it("numbers are checked", () => {
  expect(fieldProblem("track", "3")).toBeNull();
  expect(fieldProblem("track", "")).toBeNull();
  expect(fieldProblem("track", "3a")).toBe("Track must be a whole number");
  expect(fieldProblem("trackTotal", "-1")).toBe("The total must be a whole number");
  expect(fieldProblem("year", "0")).toBe("The year must be between 1 and 9999");
  expect(fieldProblem("title", "anything")).toBeNull();
});
