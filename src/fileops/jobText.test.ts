import { describe, expect, it } from "vitest";
import type { FileJob } from "./api";
import { bytesShort, cancelLabel, jobFraction, jobLine, timeLeft } from "./jobText";

const job = (over: Partial<FileJob> = {}): FileJob => ({
  id: 1,
  label: "Copying to Ferie",
  itemsDone: 11,
  itemsTotal: 340,
  bytesDone: 0,
  bytesTotal: 0,
  current: "IMG_1.jpg",
  bytesPerSec: 0,
  etaSec: null,
  state: "running",
  ...over,
});

describe("job strip text", () => {
  it("counts the item being worked on, then speed and time left", () => {
    expect(jobLine(job())).toBe("Copying 12 of 340 to Ferie");
    expect(jobLine(job({ bytesTotal: 9e9, bytesDone: 1e9, bytesPerSec: 85e6, etaSec: 120 }))).toBe(
      "Copying 12 of 340 to Ferie · 85 MB/s · 2 min left",
    );
    expect(jobLine(job({ itemsDone: 340 }))).toBe("Copying 340 of 340 to Ferie");
  });

  it("names the file of a single-item job", () => {
    expect(jobLine(job({ label: "Moving to the Recycle Bin", itemsTotal: 1, itemsDone: 0, current: "a.jpg" }))).toBe(
      "Moving a.jpg to the Recycle Bin",
    );
    expect(jobLine(job({ label: "Undoing", itemsTotal: 0, current: "" }))).toBe("Undoing");
  });

  it("formats sizes and times calmly", () => {
    expect(bytesShort(512)).toBe("512 bytes");
    expect(bytesShort(1_200_000_000)).toBe("1.2 GB");
    expect(bytesShort(85_000_000)).toBe("85 MB");
    expect(timeLeft(2)).toBe("a few seconds left");
    expect(timeLeft(42)).toBe("40 s left");
    expect(timeLeft(3900)).toBe("1 h 5 min left");
  });

  it("measures progress by bytes when there are any", () => {
    expect(jobFraction(job({ bytesTotal: 200, bytesDone: 50 }))).toBe(0.25);
    expect(jobFraction(job({ itemsDone: 85, itemsTotal: 340 }))).toBe(0.25);
    expect(jobFraction(job({ itemsTotal: 0, itemsDone: 0 }))).toBe(0);
    expect(cancelLabel(job())).toBe("Cancel copying");
  });
});
