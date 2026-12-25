import { describe, expect, it } from "vitest";
import { all, clear, clickAction, extendTo, imagesOnly, moved, range, toggle, visibleMarked } from "./marks";

const paths = ["a", "b", "c", "d", "e"];

describe("marks", () => {
  it("toggle adds and removes, sets anchor", () => {
    const m1 = toggle(clear(), "b");
    expect([...m1.set]).toEqual(["b"]);
    expect(m1.anchor).toBe("b");
    const m2 = toggle(m1, "b");
    expect(m2.set.size).toBe(0);
    expect(m2.anchor).toBe("b");
  });
  it("range marks inclusive from anchor in list order, either direction", () => {
    const fwd = range(toggle(clear(), "b"), paths, "d");
    expect([...fwd.set].sort()).toEqual(["b", "c", "d"]);
    const back = range(toggle(clear(), "d"), paths, "b");
    expect([...back.set].sort()).toEqual(["b", "c", "d"]);
    expect(back.anchor).toBe("b");
  });
  it("range without anchor marks just the path", () => {
    expect([...range(clear(), paths, "c").set]).toEqual(["c"]);
  });
  it("range keeps existing marks", () => {
    const m = range(toggle(toggle(clear(), "a"), "c"), paths, "d");
    expect([...m.set].sort()).toEqual(["a", "c", "d"]);
  });
  it("all marks every path", () => {
    expect(all(paths).set.size).toBe(5);
  });
  it("visibleMarked keeps only visible marks, in list order", () => {
    const m = toggle(toggle(toggle(clear(), "d"), "gone"), "b");
    expect(visibleMarked(m, paths)).toEqual(["b", "d"]);
    expect(visibleMarked(m, ["a", "c"])).toEqual([]);
  });
});

describe("clickAction", () => {
  it("outside mark mode a click opens anything; Ctrl+click marks a file", () => {
    expect(clickAction("file", false, false)).toBe("open");
    expect(clickAction("folder", false, false)).toBe("open");
    expect(clickAction("file", false, true)).toBe("mark");
    expect(clickAction("folder", false, true)).toBe("open");
  });
  it("in mark mode every file kind is marked and folders are ignored", () => {
    expect(clickAction("file", true, false)).toBe("mark");
    expect(clickAction("folder", true, false)).toBe("none");
    expect(clickAction("folder", true, true)).toBe("none");
  });
});

describe("marking any file", () => {
  const files = [
    { path: "a.jpg", kind: "image", ext: "jpg" },
    { path: "b.mp4", kind: "video", ext: "mp4" },
    { path: "c.mp3", kind: "audio", ext: "mp3" },
    { path: "d.gif", kind: "image", ext: "gif" },
    { path: "e.NEF", kind: "image", ext: "NEF" },
    { path: "f.tif", kind: "image", ext: "tif" },
    { path: "g.jfif", kind: "image", ext: "jfif" },
  ];
  const paths = files.map((f) => f.path);
  it("marks accept any file; editor paths keep only images the editor opens", () => {
    const m = range(toggle(clear(), "a.jpg"), paths, "g.jfif");
    expect(visibleMarked(m, paths)).toEqual(paths);
    // Camera raw and TIFF are shown but not editable; a .jfif is a JPEG.
    expect(imagesOnly(visibleMarked(m, paths), files)).toEqual(["a.jpg", "d.gif", "g.jfif"]);
    expect(imagesOnly(["b.mp4", "c.mp3", "e.NEF", "f.tif"], files)).toEqual([]);
  });
});

describe("marks follow files and keys", () => {
  it("moved rewrites marked paths and the anchor", () => {
    const m = { set: new Set(["a", "b", "c"]), anchor: "b" };
    const n = moved(m, [["b", "B2"], ["x", "y"]]);
    expect([...n.set].sort()).toEqual(["B2", "a", "c"]);
    expect(n.anchor).toBe("B2");
    expect(moved(m, [["x", "y"]])).toBe(m); // nothing marked moved: same object
    expect(moved(m, [])).toBe(m);
  });
  it("extendTo selects exactly the range from the anchor, either way", () => {
    expect([...extendTo(paths, "b", "d").set]).toEqual(["b", "c", "d"]);
    const back = extendTo(paths, "b", "a");
    expect([...back.set]).toEqual(["a", "b"]);
    expect(back.anchor).toBe("b");
    expect([...extendTo(paths, "zz", "c").set]).toEqual(["c"]);
  });
});

