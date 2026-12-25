import { describe, expect, it } from "vitest";
import { afterLoadError, checkerBox, isBackgroundClick, layerStyle, needsFull, screenRect, stackReady, stackShow } from "./imageLayers";

describe("picture stack", () => {
  it("keeps the last picture on screen under the next until it is ready", () => {
    let s = stackShow(null, "a");
    expect(s).toEqual({ shown: "a", below: null, ready: false });
    s = stackReady(s, "a");
    s = stackShow(s, "b");
    expect(s).toEqual({ shown: "b", below: "a", ready: false });
    // Flipping on before b showed anything: a stays under, b is dropped.
    s = stackShow(s, "c");
    expect(s).toEqual({ shown: "c", below: "a", ready: false });
    // A late ready of b changes nothing.
    expect(stackReady(s, "b")).toBe(s);
    s = stackReady(s, "c");
    expect(s).toEqual({ shown: "c", below: null, ready: true });
    expect(stackReady(s, "c")).toBe(s);
  });
  it("never puts a photo under itself", () => {
    let s = stackReady(stackShow(null, "a"), "a");
    s = stackShow(s, "b");
    s = stackShow(s, "a");
    expect(s).toEqual({ shown: "a", below: null, ready: false });
    expect(stackShow(s, "a")).toBe(s);
  });
});

describe("clicks", () => {
  it("only a still press on the background closes", () => {
    expect(isBackgroundClick(true, false)).toBe(true);
    expect(isBackgroundClick(true, true)).toBe(false);
    // Pressed on the picture: the captured click reports the box, but must not close.
    expect(isBackgroundClick(false, false)).toBe(false);
  });
});

describe("full resolution", () => {
  it("is needed once the source's pixels get larger than device pixels", () => {
    // 8064 px real, 2560 px preview: fine at fit (0.3), needed at 100 %.
    expect(needsFull(0.3, 1, 2560, 8064)).toBe(false);
    expect(needsFull(1, 1, 2560, 8064)).toBe(true);
    expect(needsFull(0.2, 2, 2560, 8064)).toBe(true);
    // The source already is the full image.
    expect(needsFull(8, 1, 4000, 4000)).toBe(false);
  });
});

describe("layout", () => {
  const view = { w: 1000, h: 500 };
  it("places the picture by its centre offset", () => {
    expect(screenRect(view, { w: 200, h: 100 }, { scale: 2, x: 10, y: -5 })).toEqual({ left: 310, top: 145, width: 400, height: 200 });
  });
  it("styles layers at the real size, rotated about the centre", () => {
    const st = layerStyle(view, { w: 200, h: 100 }, 1, { scale: 0.5, x: 0, y: 0 });
    expect(st.width).toBe(200);
    expect(st.transform).toBe("translate(400px, 200px) rotate(90deg) scale(0.5)");
    expect(layerStyle(view, { w: 200, h: 100 }, 0, { scale: 1, x: 0, y: 0 }).transform).toBe("translate(400px, 200px) scale(1)");
  });
  it("clips the checkerboard to the view and anchors the squares", () => {
    const box = checkerBox(view, { left: -45, top: 100, width: 5000, height: 200 })!;
    expect(box).toMatchObject({ left: 0, top: 100, width: 1000, height: 200 });
    expect(box.backgroundPosition).toBe("3px 0px");
    expect(checkerBox(view, { left: 2000, top: 0, width: 10, height: 10 })).toBeNull();
  });
});

describe("load errors", () => {
  it("waits for the header, retries once, then reports", () => {
    expect(afterLoadError(0, "pending", "decode")).toEqual({ type: "wait" });
    expect(afterLoadError(0, { error: "heif" }, "decode")).toEqual({ type: "fail", error: "heif" });
    expect(afterLoadError(0, "ok", "decode")).toEqual({ type: "retry" });
    expect(afterLoadError(1, "ok", "decode")).toEqual({ type: "fail", error: "decode" });
  });
});
