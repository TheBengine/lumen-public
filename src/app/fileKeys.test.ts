import { describe, expect, it } from "vitest";
import { fileKeyAction, targetSet, worksOnFolders } from "./fileKeys";
import { clear, toggle } from "../grid/marks";

const ev = (key: string, o: Partial<{ code: string; ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean; repeat: boolean }> = {}) => ({
  key,
  code: o.code ?? "",
  ctrlKey: false,
  shiftKey: false,
  altKey: false,
  metaKey: false,
  repeat: false,
  ...o,
});
const body = { tagName: "BODY" };

describe("fileKeyAction", () => {
  it("maps the plain keys", () => {
    expect(fileKeyAction(ev("1"), body)).toEqual({ type: "rate", stars: 1 });
    expect(fileKeyAction(ev("5"), body)).toEqual({ type: "rate", stars: 5 });
    expect(fileKeyAction(ev("0"), body)).toEqual({ type: "rate", stars: 0 });
    expect(fileKeyAction(ev("6"), body)).toBeNull();
    expect(fileKeyAction(ev("x"), body)).toEqual({ type: "reject" });
    expect(fileKeyAction(ev("X"), body)).toEqual({ type: "reject" });
    expect(fileKeyAction(ev("t"), body)).toEqual({ type: "tags" });
    expect(fileKeyAction(ev("m"), body)).toEqual({ type: "moveMenu" });
    expect(fileKeyAction(ev("C"), body)).toEqual({ type: "copyMenu" });
    expect(fileKeyAction(ev("F2", { code: "F2" }), body)).toEqual({ type: "rename" });
    expect(fileKeyAction(ev("Delete", { code: "Delete" }), body)).toEqual({ type: "recycle" });
  });
  it("maps Shift+F2 and Ctrl chords", () => {
    expect(fileKeyAction(ev("F2", { code: "F2", shiftKey: true }), body)).toEqual({ type: "renameMany" });
    expect(fileKeyAction(ev("x", { ctrlKey: true }), body)).toEqual({ type: "cut" });
    expect(fileKeyAction(ev("c", { ctrlKey: true }), body)).toEqual({ type: "copy" });
    expect(fileKeyAction(ev("v", { ctrlKey: true }), body)).toEqual({ type: "paste" });
    expect(fileKeyAction(ev("z", { ctrlKey: true }), body)).toEqual({ type: "undo" });
    expect(fileKeyAction(ev("y", { ctrlKey: true }), body)).toEqual({ type: "redo" });
    expect(fileKeyAction(ev("Z", { ctrlKey: true, shiftKey: true }), body)).toEqual({ type: "redo" });
    expect(fileKeyAction(ev("1", { ctrlKey: true }), body)).toBeNull();
    expect(fileKeyAction(ev("a", { ctrlKey: true }), body)).toBeNull();
  });
  it("opens the context menu with Shift+F10 and the Menu key", () => {
    expect(fileKeyAction(ev("F10", { code: "F10", shiftKey: true }), body)).toEqual({ type: "menu" });
    expect(fileKeyAction(ev("ContextMenu", { code: "ContextMenu" }), body)).toEqual({ type: "menu" });
    expect(fileKeyAction(ev("F10", { code: "F10" }), body)).toBeNull();
    expect(fileKeyAction(ev("ContextMenu", { code: "ContextMenu" }), { tagName: "INPUT" })).toBeNull();
  });
  it("maps Shift+Digit1-9 by code, whatever symbol the layout types", () => {
    expect(fileKeyAction(ev("!", { code: "Digit1", shiftKey: true }), body)).toEqual({ type: "quick", slot: 1 });
    expect(fileKeyAction(ev("(", { code: "Digit9", shiftKey: true }), body)).toEqual({ type: "quick", slot: 9 });
    expect(fileKeyAction(ev(")", { code: "Digit0", shiftKey: true }), body)).toBeNull();
  });
  it("ignores inputs, repeats, Alt and Meta", () => {
    for (const tagName of ["INPUT", "TEXTAREA", "SELECT"]) expect(fileKeyAction(ev("1"), { tagName })).toBeNull();
    expect(fileKeyAction(ev("x"), { tagName: "DIV", isContentEditable: true })).toBeNull();
    expect(fileKeyAction(ev("x", { repeat: true }), body)).toBeNull();
    expect(fileKeyAction(ev("x", { altKey: true }), body)).toBeNull();
    expect(fileKeyAction(ev("x", { metaKey: true }), body)).toBeNull();
    expect(fileKeyAction(ev("x"), null)).toEqual({ type: "reject" });
  });
});

describe("targetSet", () => {
  const files = ["a", "b", "c", "d"];
  const marked = (...p: string[]) => p.reduce((m, x) => toggle(m, x), clear());
  it("mark mode: the marked visible files in grid order", () => {
    expect(targetSet(true, marked("d", "gone", "b"), files, "a")).toEqual(["b", "d"]);
    expect(targetSet(true, clear(), files, "a")).toEqual([]);
  });
  it("otherwise the selected tile, if it is a visible file", () => {
    expect(targetSet(false, marked("b", "c"), files, "c")).toEqual(["c"]);
    expect(targetSet(false, clear(), files, "folder")).toEqual([]);
    expect(targetSet(false, clear(), files, null)).toEqual([]);
  });
  it("the viewer path wins in fullscreen", () => {
    expect(targetSet(true, marked("b"), files, "a", "d")).toEqual(["d"]);
    expect(targetSet(false, clear(), files, "a", "c")).toEqual(["c"]);
  });
  it("right-click on an unmarked tile in mark mode targets only that tile", () => {
    expect(targetSet(true, marked("a", "b"), files, "a", undefined, "d")).toEqual(["d"]);
    expect(targetSet(true, marked("a", "b"), files, "a", undefined, "b")).toEqual(["a", "b"]);
    expect(targetSet(false, marked("a", "b"), files, "a", undefined, "c")).toEqual(["c"]);
  });
});

describe("Explorer file keys", () => {
  it("Shift+Delete deletes permanently, Ctrl+Shift+N makes a folder, Alt+Enter shows Properties", () => {
    expect(fileKeyAction(ev("Delete", { code: "Delete", shiftKey: true }), body)).toEqual({ type: "delete" });
    expect(fileKeyAction(ev("N", { ctrlKey: true, shiftKey: true }), body)).toEqual({ type: "newFolder" });
    expect(fileKeyAction(ev("n", { ctrlKey: true }), body)).toBeNull();
    expect(fileKeyAction(ev("Enter", { altKey: true }), body)).toEqual({ type: "properties" });
    expect(fileKeyAction(ev("Enter", { altKey: true, shiftKey: true }), body)).toBeNull();
    expect(fileKeyAction(ev("Enter", { altKey: true }), { tagName: "INPUT" })).toBeNull();
    expect(fileKeyAction(ev("c", { ctrlKey: true, altKey: true }), body)).toEqual({ type: "copyImage" });
    // AltGr + C types a letter on some layouts: that key is not "c".
    expect(fileKeyAction(ev("ć", { ctrlKey: true, altKey: true }), body)).toBeNull();
  });
  it("folders take moves, renames and deletes but not ratings or tags", () => {
    expect(worksOnFolders({ type: "rename" })).toBe(true);
    expect(worksOnFolders({ type: "recycle" })).toBe(true);
    expect(worksOnFolders({ type: "moveMenu" })).toBe(true);
    expect(worksOnFolders({ type: "rate", stars: 3 })).toBe(false);
    expect(worksOnFolders({ type: "tags" })).toBe(false);
    expect(worksOnFolders({ type: "renameMany" })).toBe(false);
  });
  it("a selected folder tile is a target when folders are given", () => {
    expect(targetSet(false, clear(), ["a"], "F", undefined, undefined, ["F"])).toEqual(["F"]);
    expect(targetSet(false, clear(), ["a"], "F")).toEqual([]);
    expect(targetSet(false, clear(), ["a"], "x", undefined, "F", ["F"])).toEqual(["F"]);
  });
});
