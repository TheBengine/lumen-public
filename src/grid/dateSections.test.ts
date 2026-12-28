import { describe, expect, it } from "vitest";
import type { Entry } from "../lib/types";
import { dateSections } from "./dateSections";

const now = new Date(2026, 11, 28, 15, 0);
const at = (y: number, m: number, d: number, h = 12) => new Date(y, m - 1, d, h).getTime();
const file = (name: string, modifiedMs: number): Entry => ({ path: `C:\\p\\${name}`, name, kind: "image", ext: "jpg", size: 1, modifiedMs, sortKey: name });
// Written in the computer's language, as the dates are.
const words = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
const TODAY = capital(words.format(0, "day"));
const YESTERDAY = capital(words.format(-1, "day"));
const none = () => undefined;

describe("dateSections", () => {
  // Newest first, as the folder is sorted.
  const files = [
    file("a", at(2026, 12, 28, 9)),
    file("b", at(2026, 12, 28, 0)),
    file("c", at(2026, 12, 27, 23)),
    file("d", at(2026, 12, 2)),
    file("e", at(2025, 12, 2)),
    file("f", 0),
  ];

  it("starts a heading at each new day", () => {
    const s = dateSections(files, "modified", "day", none, now);
    expect(s.map((x) => x.start)).toEqual([0, 2, 3, 4, 5]);
    expect(s[0].label).toBe(TODAY);
    expect(s[1].label).toBe(YESTERDAY);
    expect(s[2].label).toMatch(/2026/);
    expect(s[3].label).toMatch(/2025/);
    expect(s[4].label).toBe("No date");
  });

  it("starts a heading at each new month, the same month of two years apart", () => {
    const s = dateSections(files, "modified", "month", none, now);
    expect(s.map((x) => x.start)).toEqual([0, 4, 5]);
    expect(s[0].label).toMatch(/2026/);
  });

  it("uses the camera's own day for dates taken, whatever the time zone here", () => {
    const taken = new Map([
      ["C:\\p\\a", Date.UTC(2026, 11, 28, 0, 5)],
      ["C:\\p\\b", Date.UTC(2026, 11, 27, 23, 55)],
    ]);
    const s = dateSections(files.slice(0, 2), "taken", "day", (p) => taken.get(p), now);
    expect(s).toEqual([
      { start: 0, label: TODAY },
      { start: 1, label: YESTERDAY },
    ]);
  });

  it("splits nothing when it is off or the order is not by date", () => {
    expect(dateSections(files, "modified", "off", none, now)).toEqual([]);
    expect(dateSections(files, "name", "day", none, now)).toEqual([]);
  });
});
