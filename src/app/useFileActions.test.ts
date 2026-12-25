import { describe, expect, it } from "vitest";
import type { EditInfoResult } from "../lib/types";
import { ANIMATED_MESSAGE, NOT_EDITABLE_MESSAGE } from "./messages";
import { vetEditPaths } from "./useFileActions";

const info = (animated: boolean) => ({ width: 1, height: 1, animated, defaultFormat: "png" as const, defaultQuality: 100, sourceExt: "png" });
const answer = (paths: string[]): EditInfoResult[] => paths.map((path) => ({ path, info: info(path.startsWith("anim")) }));

describe("vetEditPaths", () => {
  it("keeps still images, drops animated GIF/WebP/PNG with the message, in one call", async () => {
    const calls: string[][] = [];
    const check = async (ps: string[]) => {
      calls.push(ps);
      return answer(ps);
    };
    const r = await vetEditPaths(["a.jpg", "anim.gif", "still.gif", "anim.webp", "anim.PNG", "b.png"], check);
    expect(r.paths).toEqual(["a.jpg", "still.gif", "b.png"]);
    expect(r.message).toBe(ANIMATED_MESSAGE);
    expect(calls).toEqual([["anim.gif", "still.gif", "anim.webp", "anim.PNG", "b.png"]]);
  });
  it("does not check formats that cannot animate and has no message when nothing is dropped", async () => {
    const r = await vetEditPaths(["a.jpg", "b.heic"], () => Promise.reject(new Error("unused")));
    expect(r).toEqual({ paths: ["a.jpg", "b.heic"], message: null });
  });
  it("drops an image whose check failed and reports the failure", async () => {
    const r = await vetEditPaths(["a.gif", "b.jpg", "c.png"], async () => [
      { path: "a.gif", error: { kind: "Decode", message: "boom" } },
      { path: "c.png", info: info(false) },
    ]);
    expect(r.paths).toEqual(["b.jpg", "c.png"]);
    expect(r.message).toContain("check the image");
  });
  it("drops every candidate when the call itself fails", async () => {
    const r = await vetEditPaths(["a.gif", "b.jpg"], () => Promise.reject(new Error("boom")));
    expect(r.paths).toEqual(["b.jpg"]);
    expect(r.message).toContain("check the images");
  });
  it("drops TIFF and camera raw files with a message, keeps .jfif", async () => {
    const r = await vetEditPaths(["C:\\p\\a.NEF", "C:\\p\\b.tif", "C:\\p\\c.jfif", "C:\\p\\d.JPG"], () => Promise.reject(new Error("unused")));
    expect(r).toEqual({ paths: ["C:\\p\\c.jfif", "C:\\p\\d.JPG"], message: NOT_EDITABLE_MESSAGE });
  });
});

describe("file action helpers", () => {
  it("keeps braces in a single file's name literal in the rename template", async () => {
    const { literalTemplate } = await import("./useFileActions");
    expect(literalTemplate("Vacation {1}.jpg")).toBe("Vacation {{1}}");
    expect(literalTemplate("scan {final}.png")).toBe("scan {{final}}");
    expect(literalTemplate("plain.jpg")).toBe("plain");
  });

  it("copies paths as Explorer's Copy as path does: quoted, one per line", async () => {
    const { quotedPaths } = await import("./useFileActions");
    expect(quotedPaths(["C:\\A b\\c.jpg", "D:\\x.png"])).toBe('"C:\\A b\\c.jpg"\r\n"D:\\x.png"');
  });

  it("says what a delete did, bin and permanent apart", async () => {
    const { recycleText } = await import("./useFileActions");
    const r = (from: string) => ({ status: "recycled" as const, from });
    expect(recycleText([r("a"), r("b")], new Set())).toBe("Moved 2 files to the Recycle Bin");
    expect(recycleText([r("a")], new Set(["a"]))).toBe("Deleted 1 file permanently");
    expect(recycleText([r("a"), r("b"), { status: "failed", from: "c", error: { kind: "Io", message: "x" } }], new Set(["b"]))).toBe(
      "Moved 1 file to the Recycle Bin, deleted 1 file permanently",
    );
    // Folders are named as folders.
    const folder = (p: string) => p.startsWith("Trip");
    expect(recycleText([r("Trip")], new Set(), folder)).toBe("Moved 1 folder to the Recycle Bin");
    expect(recycleText([r("Trip"), r("a")], new Set(["Trip", "a"]), folder)).toBe("Deleted 2 items permanently");
  });
});
