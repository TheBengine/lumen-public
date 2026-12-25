import { describe, expect, it } from "vitest";
import { animationStep, frameAt, frameOnScreen, shownDelay, stepFrame } from "./animation";
import { animationFrameUrl } from "../lib/mediaUrl";

describe("animation frames", () => {
  it("counts tiny delays as Chromium does", () => {
    expect(shownDelay(0)).toBe(100);
    expect(shownDelay(10)).toBe(100);
    expect(shownDelay(20)).toBe(20);
  });
  it("finds the frame on screen, looping", () => {
    const d = [100, 50, 50];
    expect(frameAt(d, 0)).toBe(0);
    expect(frameAt(d, 99)).toBe(0);
    expect(frameAt(d, 100)).toBe(1);
    expect(frameAt(d, 175)).toBe(2);
    expect(frameAt(d, 200)).toBe(0);
    expect(frameAt(d, 330)).toBe(1);
    expect(frameAt([], 50)).toBe(0);
    // 0 ms delays play at 100 ms each.
    expect(frameAt([0, 0, 0], 250)).toBe(2);
  });
  it("steps round both ends", () => {
    expect(stepFrame(0, -1, 4)).toBe(3);
    expect(stepFrame(3, 1, 4)).toBe(0);
    expect(stepFrame(1, 1, 4)).toBe(2);
    expect(stepFrame(0, 1, 0)).toBe(0);
  });
  it("Space pauses at the frame on screen and resumes; D / F pause and step", () => {
    const info = { frames: 4, delaysMs: [100, 100, 100, 100] };
    const paused = animationStep(null, "a.gif", info, 0, 250);
    expect(paused).toEqual({ path: "a.gif", index: 2, frames: 4 });
    expect(animationStep(paused, "a.gif", info, 0, 0)).toBeNull();
    expect(animationStep(paused, "a.gif", info, 1, 0)).toEqual({ path: "a.gif", index: 3, frames: 4 });
    expect(animationStep(null, "a.gif", info, -1, 0)).toEqual({ path: "a.gif", index: 3, frames: 4 });
    // Another file's pause does not count.
    expect(animationStep(paused, "b.gif", info, 1, 0)).toEqual({ path: "b.gif", index: 1, frames: 4 });
  });
  it("asks Rust for one composited frame", () => {
    expect(animationFrameUrl("C:\\a.gif", 7, 3)).toBe("http://media.localhost/view/C%3A%5Ca.gif?v=7&frame=3");
  });
  it("Ctrl+E takes the frame on screen: the paused one, else the one playing", () => {
    const info = { frames: 3, delaysMs: [100, 100, 100] };
    expect(frameOnScreen({ path: "a.gif", index: 2, frames: 3 }, "a.gif", info, 0)).toBe(2);
    expect(frameOnScreen({ path: "b.gif", index: 2, frames: 3 }, "a.gif", info, 150)).toBe(1);
    expect(frameOnScreen(null, "a.gif", null, 150)).toBeNull();
    expect(frameOnScreen(null, "a.gif", { frames: 1, delaysMs: [0] }, 150)).toBeNull();
  });
});
