import { describe, expect, it } from "vitest";
import { nextShuttle, videoKeyAction, type VideoKey } from "./videoKeys";

const key = (k: string, mods: Partial<VideoKey> = {}): VideoKey => ({
  key: k,
  shiftKey: false,
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  repeat: false,
  ...mods,
});
const body = { tagName: "BODY" };

describe("video editor keys", () => {
  it("move through the video", () => {
    expect(videoKeyAction(key(" "), body)).toEqual({ type: "toggle" });
    expect(videoKeyAction(key("k"), body)).toEqual({ type: "pause" });
    expect(videoKeyAction(key("l"), body)).toEqual({ type: "shuttle" });
    expect(videoKeyAction(key("j"), body)).toEqual({ type: "jump", seconds: -1 });
    expect(videoKeyAction(key("d"), body)).toEqual({ type: "frame", dir: -1 });
    expect(videoKeyAction(key("F", { shiftKey: true }), body)).toEqual({ type: "keyframe", dir: 1 });
    expect(videoKeyAction(key("ArrowRight", { shiftKey: true }), body)).toEqual({ type: "jump", seconds: 5 });
    expect(videoKeyAction(key("ArrowLeft", { ctrlKey: true }), body)).toEqual({ type: "jump", seconds: -30 });
    expect(videoKeyAction(key("Home"), body)).toEqual({ type: "goto", to: "start" });
    expect(videoKeyAction(key("O", { shiftKey: true }), body)).toEqual({ type: "goto", to: "markEnd" });
  });
  it("edit, undo and save", () => {
    expect(videoKeyAction(key("i"), body)).toEqual({ type: "mark", edge: "start" });
    expect(videoKeyAction(key("R", { shiftKey: true }), body)).toEqual({ type: "rotate", deg: -90 });
    expect(videoKeyAction(key("s"), body)).toEqual({ type: "split" });
    expect(videoKeyAction(key("Delete"), body)).toEqual({ type: "removeSegment" });
    expect(videoKeyAction(key("Delete", { shiftKey: true }), body)).toEqual({ type: "keepSegment" });
    expect(videoKeyAction(key("z", { ctrlKey: true }), body)).toEqual({ type: "undo" });
    expect(videoKeyAction(key("Z", { ctrlKey: true, shiftKey: true }), body)).toEqual({ type: "redo" });
    expect(videoKeyAction(key("y", { ctrlKey: true }), body)).toEqual({ type: "redo" });
    expect(videoKeyAction(key("s", { ctrlKey: true }), body)).toEqual({ type: "save" });
    expect(videoKeyAction(key("e", { ctrlKey: true }), body)).toEqual({ type: "saveFrame" });
  });
  it("repeat only moves and undoes", () => {
    expect(videoKeyAction(key("f", { repeat: true }), body)).toEqual({ type: "frame", dir: 1 });
    expect(videoKeyAction(key("z", { ctrlKey: true, repeat: true }), body)).toEqual({ type: "undo" });
    expect(videoKeyAction(key(" ", { repeat: true }), body)).toBeNull();
    expect(videoKeyAction(key("s", { ctrlKey: true, repeat: true }), body)).toBeNull();
    expect(videoKeyAction(key("i", { repeat: true }), body)).toBeNull();
  });
  it("leave fields, sliders and buttons their own keys", () => {
    expect(videoKeyAction(key("Escape"), { tagName: "INPUT", type: "text" })).toEqual({ type: "close" });
    expect(videoKeyAction(key("i"), { tagName: "INPUT", type: "text" })).toBeNull();
    expect(videoKeyAction(key(" "), { tagName: "SELECT" })).toBeNull();
    // A slider keeps its arrows, the rest still works.
    expect(videoKeyAction(key("ArrowLeft"), { tagName: "INPUT", type: "range" })).toBeNull();
    expect(videoKeyAction(key("i"), { tagName: "INPUT", type: "range" })).toEqual({ type: "mark", edge: "start" });
    expect(videoKeyAction(key("Home"), { tagName: "DIV", role: "slider" })).toBeNull();
    expect(videoKeyAction(key(" "), { tagName: "DIV", role: "slider" })).toEqual({ type: "toggle" });
    expect(videoKeyAction(key(" "), { tagName: "BUTTON" })).toBeNull();
    expect(videoKeyAction(key("f"), { tagName: "BUTTON" })).toEqual({ type: "frame", dir: 1 });
    expect(videoKeyAction(key("i", { altKey: true }), body)).toBeNull();
    expect(videoKeyAction(key("i"), null)).toEqual({ type: "mark", edge: "start" });
  });
});

it("shuttle doubles the preview speed up to 4x", () => {
  expect(nextShuttle(1)).toBe(2);
  expect(nextShuttle(2)).toBe(4);
  expect(nextShuttle(4)).toBe(4);
  expect(nextShuttle(0.5)).toBe(1);
});
