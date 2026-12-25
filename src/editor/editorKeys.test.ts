import { describe, expect, test } from "vitest";
import { editorKeyAction, isCompareRelease, isPanKey, type EditorKey } from "./editorKeys";

const key = (k: string, mods: Partial<EditorKey> = {}): EditorKey => ({
  key: k,
  shiftKey: false,
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  repeat: false,
  ...mods,
});
const body = { tagName: "BODY" };
const text = { tagName: "INPUT", type: "text" };
const number = { tagName: "INPUT", type: "number" };
const range = { tagName: "INPUT", type: "range" };
const select = { tagName: "SELECT" };
const button = { tagName: "BUTTON" };

describe("editorKeyAction", () => {
  test("editor keys: Enter saveNext, R rotR, Shift+R rotL, Ctrl+Z undo, Ctrl+Y redo, keys ignored in inputs, Escape closes outside text fields", () => {
    expect(editorKeyAction(key("Enter"), body)).toBe("saveNext");
    expect(editorKeyAction(key("r"), body)).toBe("rotR");
    expect(editorKeyAction(key("R", { shiftKey: true }), body)).toBe("rotL");
    expect(editorKeyAction(key("z", { ctrlKey: true }), body)).toBe("undo");
    expect(editorKeyAction(key("y", { ctrlKey: true }), body)).toBe("redo");
    expect(editorKeyAction(key("Z", { ctrlKey: true, shiftKey: true }), body)).toBe("redo");
    for (const t of [text, number, select, { tagName: "TEXTAREA" }]) {
      for (const k of [key("Enter"), key("r"), key("ArrowRight"), key("z", { ctrlKey: true }), key("h")]) {
        expect(editorKeyAction(k, t)).toBeNull();
      }
      // A text field reverts and blurs itself on Escape; a select or slider closes the editor.
      expect(editorKeyAction(key("Escape"), t)).toBe(t === select ? "close" : null);
    }
    expect(editorKeyAction(key("Escape"), body)).toBe("close");
    expect(editorKeyAction(key("Escape"), range)).toBe("close");
    expect(editorKeyAction(key("Escape"), button)).toBe("close");
  });

  test("arrows, flips and other keys", () => {
    expect(editorKeyAction(key("ArrowRight"), body)).toBe("next");
    expect(editorKeyAction(key("ArrowLeft"), body)).toBe("prev");
    expect(editorKeyAction(key("h"), body)).toBe("flipH");
    expect(editorKeyAction(key("V"), body)).toBe("flipV");
    expect(editorKeyAction(key("q"), body)).toBeNull();
    expect(editorKeyAction(key("r", { ctrlKey: true }), body)).toBeNull(); // reload stays the browser's
    expect(editorKeyAction(key("ArrowRight", { altKey: true }), body)).toBeNull();
    expect(editorKeyAction(key("Enter"), null)).toBe("saveNext");
  });

  test("a focused slider keeps its arrows but not the editor's other keys", () => {
    expect(editorKeyAction(key("ArrowRight"), range)).toBeNull();
    expect(editorKeyAction(key("ArrowLeft"), range)).toBeNull();
    expect(editorKeyAction(key("r"), range)).toBe("rotR");
    expect(editorKeyAction(key("z", { ctrlKey: true }), range)).toBe("undo");
    expect(editorKeyAction(key("Enter"), range)).toBe("saveNext");
  });

  test("a focused button keeps Enter", () => {
    expect(editorKeyAction(key("Enter"), button)).toBeNull();
    expect(editorKeyAction(key("ArrowRight"), button)).toBe("next");
  });

  test("auto-repeat steps and undoes but does not save, rotate or flip again", () => {
    const rep = { repeat: true };
    expect(editorKeyAction(key("ArrowRight", rep), body)).toBe("next");
    expect(editorKeyAction(key("z", { ctrlKey: true, ...rep }), body)).toBe("undo");
    expect(editorKeyAction(key("Enter", rep), body)).toBeNull();
    expect(editorKeyAction(key("r", rep), body)).toBeNull();
    expect(editorKeyAction(key("h", rep), body)).toBeNull();
  });
});

describe("tool keys", () => {
  test("Auto, before/after, crop and copy/paste keys", () => {
    expect(editorKeyAction(key("a"), body)).toBe("auto");
    expect(editorKeyAction(key("A", { shiftKey: true }), body)).toBe("autoWhite");
    expect(editorKeyAction(key("y"), body)).toBe("split");
    expect(editorKeyAction(key("x"), body)).toBe("swap");
    expect(editorKeyAction(key("o"), body)).toBe("overlay");
    expect(editorKeyAction(key("l"), body)).toBe("level");
    expect(editorKeyAction(key("j"), body)).toBe("clipping");
    expect(editorKeyAction(key("c", { ctrlKey: true }), body)).toBe("copy");
    expect(editorKeyAction(key("v", { ctrlKey: true }), body)).toBe("paste");
    expect(editorKeyAction(key("V", { ctrlKey: true, shiftKey: true }), body)).toBe("pasteAll");
    expect(editorKeyAction(key("v", { ctrlKey: true, repeat: true }), body)).toBeNull();
    expect(editorKeyAction(key("Y", { shiftKey: true }), body)).toBeNull();
    for (const k of ["a", "y", "x", "o", "l", "j"]) expect(editorKeyAction(key(k, { repeat: true }), body)).toBeNull();
    for (const k of [key("a"), key("c", { ctrlKey: true }), key("v", { ctrlKey: true }), key("\\")]) expect(editorKeyAction(k, text)).toBeNull();
  });

  test("backslash compares, also typed with AltGr (Ctrl+Alt), and not on auto-repeat", () => {
    expect(editorKeyAction(key("\\"), body)).toBe("compare");
    expect(editorKeyAction(key("\\", { ctrlKey: true, altKey: true }), body)).toBe("compare");
    expect(editorKeyAction(key("\\", { repeat: true }), body)).toBeNull();
    expect(isCompareRelease({ key: "\\" })).toBe(true);
    expect(isCompareRelease({ key: "a" })).toBe(false);
    // AltGr let go before the key: its keyup types "<" (Danish layout), but it is the held key.
    expect(isCompareRelease({ key: "<", code: "IntlBackslash" }, "IntlBackslash")).toBe(true);
    expect(isCompareRelease({ key: "<", code: "IntlBackslash" }, null)).toBe(false);
    expect(isCompareRelease({ key: "a", code: "KeyA" }, "IntlBackslash")).toBe(false);
    expect(isCompareRelease({ key: "Unidentified", code: "" }, "")).toBe(false);
  });
});

test("zoom keys and Space to pan", () => {
  expect(editorKeyAction(key("z"), body)).toBe("zoomToggle");
  expect(editorKeyAction(key("+", { ctrlKey: true }), body)).toBe("zoomIn");
  expect(editorKeyAction(key("=", { ctrlKey: true }), body)).toBe("zoomIn");
  expect(editorKeyAction(key("-", { ctrlKey: true }), body)).toBe("zoomOut");
  expect(editorKeyAction(key("-", { ctrlKey: true, repeat: true }), body)).toBe("zoomOut");
  expect(editorKeyAction(key("0", { ctrlKey: true }), body)).toBe("zoomFit");
  expect(editorKeyAction(key("z", { ctrlKey: true }), body)).toBe("undo");
  expect(editorKeyAction(key("+", { ctrlKey: true }), text)).toBeNull();
  expect(isPanKey(key(" "), body)).toBe(true);
  expect(isPanKey(key(" "), button)).toBe(false);
  expect(isPanKey(key(" "), text)).toBe(false);
  expect(isPanKey(key(" ", { ctrlKey: true }), body)).toBe(false);
});
