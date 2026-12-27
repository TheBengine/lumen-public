import { expect, it } from "vitest";
import { EQ_BANDS, EQ_PRESETS, FLAT, isFlat, presetOf, usableEq } from "./equalizer";
import { DEFAULT_SOUND_PREFS, parseSoundPrefs } from "./soundPrefs";

it("names every ready-made setting, and none for the viewer's own", () => {
  for (const p of EQ_PRESETS) {
    expect(p.eq).toHaveLength(EQ_BANDS.length);
    expect(presetOf([...p.eq])).toBe(p.name);
  }
  expect(isFlat(FLAT)).toBe(true);
  expect(presetOf([1, 0, 0, 0, 0])).toBe(null);
});
it("makes stored values usable", () => {
  expect(usableEq([40, -40, 1.4, 0, 0])).toEqual([12, -12, 1, 0, 0]);
  for (const bad of [null, [1, 2], [1, 2, 3, 4, "5"], [NaN, 0, 0, 0, 0]]) expect(usableEq(bad)).toBe(FLAT);
});
it("reads the stored sound settings", () => {
  expect(parseSoundPrefs(null)).toEqual(DEFAULT_SOUND_PREFS);
  expect(parseSoundPrefs("null")).toEqual(DEFAULT_SOUND_PREFS);
  expect(parseSoundPrefs('{"eq":[6,3,0,0,0],"even":false}')).toEqual({ eq: [6, 3, 0, 0, 0], even: false });
});
