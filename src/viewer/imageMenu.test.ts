import { beforeEach, describe, expect, it, vi } from "vitest";

const calls: string[] = [];
let fail = false;
vi.mock("../lib/api", () => ({
  setWallpaper: (path: string) => {
    calls.push(`wallpaper ${path}`);
    return fail ? Promise.reject({ kind: "Decode", message: "bad" }) : Promise.resolve(null);
  },
}));
const { imageMenuItems } = await import("./imageMenu");

const flush = async () => {
  for (let i = 0; i < 3; i++) await Promise.resolve();
};

describe("image menu items", () => {
  beforeEach(() => {
    calls.length = 0;
    fail = false;
  });
  it("only for one image", () => {
    expect(imageMenuItems(undefined, () => {})).toEqual([]);
    expect(imageMenuItems({ path: "a.mp4", kind: "video" }, () => {})).toEqual([]);
    expect(imageMenuItems({ path: "a.jpg", kind: "image" }, () => {}).map((i) => i.label)).toEqual(["Set as desktop background"]);
    // In the viewer also its text.
    expect(imageMenuItems({ path: "a.jpg", kind: "image" }, () => {}, () => {}).map((i) => i.label)).toEqual(["Select text", "Set as desktop background"]);
  });
  it("runs the command and says how it went", async () => {
    const said: [string, boolean | undefined][] = [];
    const items = imageMenuItems({ path: "a.jpg", kind: "image" }, (t, e) => said.push([t, e]));
    items[0].onSelect!();
    await flush();
    expect(calls).toEqual(["wallpaper a.jpg"]);
    expect(said).toEqual([["Set as desktop background", undefined]]);
    fail = true;
    vi.spyOn(console, "error").mockImplementation(() => {});
    items[0].onSelect!();
    await flush();
    expect(said[1]).toEqual(["Couldn't set the desktop background: bad", true]);
  });
});
