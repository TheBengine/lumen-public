import { describe, expect, it } from "vitest";
import type { Entry } from "../lib/types";
import { fileTimeText, fileTooltip, folderTooltip } from "./tileInfo";

const entry: Entry = { path: "C:\\p\\IMG_2041.JPG", name: "IMG_2041.JPG", kind: "image", ext: "jpg", size: 6_200_000, modifiedMs: Date.UTC(2024, 2, 12, 14, 3), sortKey: "img_2041.jpg" };

describe("tile tooltips", () => {
  it("names the file with its size and modified time", () => {
    const lines = fileTooltip(entry).split("\n");
    expect(lines[0]).toBe("IMG_2041.JPG");
    expect(lines[1]).toMatch(/^6\.2 MB, modified .*2024/);
    expect(lines).toHaveLength(2);
  });
  it("adds picture size, duration and the date taken once known", () => {
    const t = fileTooltip(entry, { path: entry.path, width: 4000, height: 3000, takenMs: Date.UTC(2024, 2, 11, 23, 30), durationMs: null });
    const last = t.split("\n")[2];
    expect(last).toMatch(/^4000 × 3000, taken /);
    // Wall-clock time: the 11th stays the 11th whatever the computer's time zone.
    expect(last).toMatch(/11/);
    const video = fileTooltip({ ...entry, kind: "video" }, { path: entry.path, width: 1920, height: 1080, takenMs: null, durationMs: 125_000 });
    expect(video.split("\n")[2]).toBe("1920 × 1080, 2:05");
  });
  it("leaves out unset clocks", () => {
    expect(fileTimeText(0)).toBe("");
    expect(fileTooltip({ ...entry, modifiedMs: 0 }).split("\n")[1]).toBe("6.2 MB");
    expect(folderTooltip({ path: "C:\\p\\Trip", name: "Trip", modifiedMs: 0, sortKey: "trip" })).toBe("Trip\nin C:\\p");
    expect(folderTooltip({ path: "C:\\p\\Trip", name: "Trip", modifiedMs: Date.UTC(2023, 0, 5), sortKey: "trip" })).toMatch(/^Trip\nin C:\\p\nmodified .*2023/);
  });
});
