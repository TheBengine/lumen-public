import { beforeEach, describe, expect, it } from "vitest";
import { infoStore } from "./infoStore";

const info = (path: string, durationMs: number | null = null) => ({ path, width: null, height: null, takenMs: null, durationMs });

describe("infoStore", () => {
  beforeEach(() => infoStore.clear());

  it("asks once per path until answered or failed", () => {
    expect(infoStore.wanted("C:\\a\\v.mp4")).toBe(true);
    infoStore.asking(["C:\\a\\v.mp4"]);
    expect(infoStore.wanted("C:\\a\\v.mp4")).toBe(false);
    infoStore.failed(["C:\\a\\v.mp4"]);
    expect(infoStore.wanted("C:\\a\\v.mp4")).toBe(true);
    infoStore.asking(["C:\\a\\v.mp4"]);
    infoStore.setMany([info("C:\\a\\v.mp4", 61_000)]);
    expect(infoStore.wanted("C:\\a\\v.mp4")).toBe(false);
    expect(infoStore.get("C:\\a\\v.mp4")?.durationMs).toBe(61_000);
  });
  it("notifies only the answered path's subscribers", () => {
    const seen: string[] = [];
    infoStore.subscribe(() => seen.push("v"), "C:\\a\\v.mp4");
    infoStore.subscribe(() => seen.push("w"), "C:\\a\\w.mp4");
    infoStore.setMany([info("C:\\a\\v.mp4")]);
    expect(seen).toEqual(["v"]);
    infoStore.invalidate(["C:\\a\\v.mp4", "C:\\a\\w.mp4"]);
    expect(seen).toEqual(["v", "v"]);
    expect(infoStore.wanted("C:\\a\\v.mp4")).toBe(true);
  });
  it("prune keeps the folder's direct children", () => {
    infoStore.setMany([info("C:\\a\\x.jpg"), info("C:\\b\\y.jpg"), info("C:\\a\\s\\z.jpg")]);
    infoStore.prune("C:\\A");
    expect(infoStore.get("C:\\a\\x.jpg")).toBeDefined();
    expect(infoStore.get("C:\\b\\y.jpg")).toBeUndefined();
    expect(infoStore.get("C:\\a\\s\\z.jpg")).toBeUndefined();
  });
});
