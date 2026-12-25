import { describe, expect, it } from "vitest";
import { imageKeyAction, turn } from "./imageKeys";
import { viewerKeyAction } from "./keys";

const body = { tagName: "BODY" };
const photo = (key: string, mods = {}) => {
  const a = viewerKeyAction(key, body, mods);
  return a ? imageKeyAction(a) : null;
};

describe("photo keys", () => {
  it("zoom with + = - and Ctrl 0 / Ctrl 1", () => {
    expect(photo("+")).toEqual({ type: "image", action: "zoomIn" });
    expect(photo("=")).toEqual({ type: "image", action: "zoomIn" });
    expect(photo("-")).toEqual({ type: "image", action: "zoomOut" });
    expect(photo("0", { ctrl: true })).toEqual({ type: "image", action: "zoomFit" });
    expect(photo("1", { ctrl: true })).toEqual({ type: "image", action: "zoomActual" });
  });
  it("pan with the arrows the video uses for volume and seeking", () => {
    expect(photo("ArrowUp")).toEqual({ type: "image", action: "panUp" });
    expect(photo("ArrowDown")).toEqual({ type: "image", action: "panDown" });
    expect(photo("ArrowLeft", { shift: true })).toEqual({ type: "image", action: "panLeft" });
    expect(photo("ArrowRight", { shift: true })).toEqual({ type: "image", action: "panRight" });
    // Plain arrows still change file.
    expect(viewerKeyAction("ArrowRight", body)).toBe("next");
  });
  it("Space, Backspace, Home and End move through the files", () => {
    expect(photo(" ")).toEqual({ type: "go", to: "next" });
    expect(photo("Backspace")).toEqual({ type: "go", to: "prev" });
    expect(photo("Home")).toEqual({ type: "go", to: "first" });
    expect(photo("End")).toEqual({ type: "go", to: "last" });
  });
  it("R and Shift+R rotate the view; Ctrl+Shift+E copies", () => {
    expect(photo("r")).toEqual({ type: "rotate", dir: 1 });
    expect(photo("R", { shift: true })).toEqual({ type: "rotate", dir: -1 });
    expect(photo("E", { ctrl: true, shift: true })).toEqual({ type: "copy" });
    expect(viewerKeyAction("e", body, { ctrl: true })).toBe("screenshot");
    expect(turn(0, -1)).toBe(3);
    expect(turn(3, 1)).toBe(0);
  });
  it("Page Up / Down are the viewer's (TIFF pages, else the file); Ctrl+Page Up / Down always the file", () => {
    expect(viewerKeyAction("PageDown", body)).toBe("pageNext");
    expect(viewerKeyAction("PageUp", body)).toBe("pagePrev");
    expect(photo("PageDown")).toBeNull();
    expect(viewerKeyAction("PageDown", body, { ctrl: true })).toBe("next");
  });
  it("compare keys", () => {
    expect(viewerKeyAction("K", body, { shift: true })).toBe("compareAdd");
    expect(viewerKeyAction("l", body)).toBe("link");
    expect(viewerKeyAction("l", { tagName: "INPUT" })).toBeNull();
  });
});
