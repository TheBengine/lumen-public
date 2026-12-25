import { describe, expect, it } from "vitest";
import type { Drive } from "../lib/api";
import { driveLabel, driveSpace, isCurrent, isPinned, recentPlaces } from "./placesModel";

const drive = (o: Partial<Drive>): Drive => ({ path: "D:\\", label: "", kind: "fixed", freeBytes: null, totalBytes: null, ...o });

describe("places sidebar wording", () => {
  it("names drives by label and letter", () => {
    expect(driveLabel(drive({ label: "Photos" }))).toBe("Photos (D:)");
    expect(driveLabel(drive({}))).toBe("D:");
    expect(driveLabel(drive({ kind: "network", path: "Z:\\" }))).toBe("Network drive (Z:)");
    expect(driveLabel(drive({ kind: "removable", path: "E:\\" }))).toBe("Removable (E:)");
  });
  it("says how much space is free when known", () => {
    expect(driveSpace(drive({ freeBytes: 120e9, totalBytes: 500e9 }))).toBe("120.00 GB free of 500.00 GB");
    expect(driveSpace(drive({}))).toBe("");
  });
  it("recent folders skip the open one, pinned ones and repeats", () => {
    const pinned = [{ path: "C:\\Pinned", label: "Pinned" }];
    const recent = ["C:\\Open", "c:\\pinned", "C:\\A\\Trip", "c:\\a\\trip", "D:\\", "C:\\B", "C:\\C", "C:\\D", "C:\\E"];
    const got = recentPlaces(recent, "c:\\open\\", pinned);
    expect(got.map((p) => p.label)).toEqual(["Trip", "D:", "B", "C", "D"]);
    expect(got[0].path).toBe("C:\\A\\Trip");
  });
  it("knows the open folder and pins", () => {
    expect(isCurrent("C:\\A\\", "c:\\a")).toBe(true);
    expect(isCurrent("C:\\A", null)).toBe(false);
    expect(isPinned([{ path: "C:\\A", label: "A" }], "c:/a")).toBe(true);
    expect(isPinned([], "C:\\A")).toBe(false);
  });
});
