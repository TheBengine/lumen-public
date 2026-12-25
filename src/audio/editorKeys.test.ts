import { describe, expect, it } from "vitest";
import { audioEditorKey, type EditorKey } from "./editorKeys";

const key = (k: string, o: Partial<EditorKey> = {}): EditorKey => ({ key: k, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...o });
const el = (tagName: string, attrs: Record<string, string> = {}) => ({ tagName, getAttribute: (n: string) => attrs[n] ?? null });

describe("audio editor keys", () => {
  it("transport, edges and saving", () => {
    expect(audioEditorKey(key(" "), null)).toEqual({ type: "toggle" });
    expect(audioEditorKey(key("Enter"), null)).toEqual({ type: "save" });
    expect(audioEditorKey(key("i"), null)).toEqual({ type: "edge", edge: "start" });
    expect(audioEditorKey(key("O", { shiftKey: true }), null)).toEqual({ type: "resetEdge", edge: "end" });
    expect(audioEditorKey(key("Home"), null)).toEqual({ type: "toEdge", edge: "start" });
    expect(audioEditorKey(key("T", { shiftKey: true }), null)).toEqual({ type: "trimSilence" });
    expect(audioEditorKey(key("t"), null)).toBeNull();
    expect(audioEditorKey(key("Escape"), el("SELECT"))).toEqual({ type: "close" });
  });
  it("seeking matches the viewer (Shift 5 s, Ctrl 30 s) with fine nudges", () => {
    expect(audioEditorKey(key("ArrowRight"), null)).toEqual({ type: "seek", by: 1 });
    expect(audioEditorKey(key("ArrowLeft", { shiftKey: true }), null)).toEqual({ type: "seek", by: -5 });
    expect(audioEditorKey(key("ArrowRight", { ctrlKey: true }), null)).toEqual({ type: "seek", by: 30 });
    expect(audioEditorKey(key(",", { code: "Comma" }), null)).toEqual({ type: "seek", by: -0.01 });
    expect(audioEditorKey(key(":", { code: "Period", shiftKey: true }), null)).toEqual({ type: "seek", by: 0.1 });
  });
  it("undo, cuts and zoom", () => {
    expect(audioEditorKey(key("z", { ctrlKey: true }), null)).toEqual({ type: "undo" });
    expect(audioEditorKey(key("Z", { ctrlKey: true, shiftKey: true }), null)).toEqual({ type: "redo" });
    expect(audioEditorKey(key("y", { ctrlKey: true }), null)).toEqual({ type: "redo" });
    expect(audioEditorKey(key("Delete"), null)).toEqual({ type: "cut" });
    expect(audioEditorKey(key("Delete", { shiftKey: true }), null)).toEqual({ type: "keepSelection" });
    expect(audioEditorKey(key("+"), null)).toEqual({ type: "zoom", dir: 1 });
    expect(audioEditorKey(key("0"), null)).toEqual({ type: "zoom", dir: 0 });
  });
  it("fields keep their own keys, but a touched slider or button does not swallow the editor's", () => {
    expect(audioEditorKey(key(" "), el("TEXTAREA"))).toBeNull();
    expect(audioEditorKey(key("o"), el("INPUT", { type: "text" }))).toBeNull();
    const range = el("INPUT", { type: "range" });
    expect(audioEditorKey(key("ArrowLeft"), range)).toBeNull();
    expect(audioEditorKey(key(" "), range)).toEqual({ type: "toggle" });
    expect(audioEditorKey(key("i"), range)).toEqual({ type: "edge", edge: "start" });
    expect(audioEditorKey(key(" "), el("BUTTON"))).toBeNull();
    expect(audioEditorKey(key("o"), el("BUTTON"))).toEqual({ type: "edge", edge: "end" });
    expect(audioEditorKey(key(" "), el("DIV", { role: "slider" }))).toEqual({ type: "toggle" });
  });
  it("a select chosen with the mouse keeps its arrows, not the editor's letters, digits or Space", () => {
    const select = el("SELECT");
    expect(audioEditorKey(key("o"), select)).toEqual({ type: "edge", edge: "end" });
    expect(audioEditorKey(key("0"), select)).toEqual({ type: "zoom", dir: 0 });
    expect(audioEditorKey(key(" "), select)).toEqual({ type: "toggle" });
    expect(audioEditorKey(key("Enter"), select)).toEqual({ type: "save" });
    expect(audioEditorKey(key("ArrowDown"), select)).toBeNull();
    expect(audioEditorKey(key("Home"), select)).toBeNull();
    expect(audioEditorKey(key("ArrowDown", { altKey: true }), select)).toBeNull();
    expect(audioEditorKey(key("F4"), select)).toBeNull();
  });
  it("leaves Alt and Win combinations alone", () => {
    expect(audioEditorKey(key("i", { altKey: true }), null)).toBeNull();
  });
});
