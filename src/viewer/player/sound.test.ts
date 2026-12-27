import { describe, expect, it } from "vitest";
import { DEFAULT_SOUND, createWheelSteps, graphTopology, masterGain, needsGraph, stepVolume, usableDelay } from "./sound";

describe("sound settings", () => {
  it("steps the volume within 0..1", () => {
    expect(stepVolume(0.5, 0.05)).toBe(0.55);
    expect(stepVolume(0.98, 0.05)).toBe(1);
    expect(stepVolume(0.02, -0.05)).toBe(0);
  });
  it("needs the audio graph only for the features that use it", () => {
    expect(needsGraph(DEFAULT_SOUND, false)).toBe(false);
    expect(needsGraph({ ...DEFAULT_SOUND, boost: 1.5 }, false)).toBe(true);
    expect(needsGraph({ ...DEFAULT_SOUND, night: true }, false)).toBe(true);
    expect(needsGraph({ ...DEFAULT_SOUND, voice: true }, true)).toBe(true);
    expect(needsGraph({ ...DEFAULT_SOUND, delayMs: 200 }, false)).toBe(true);
    expect(needsGraph({ ...DEFAULT_SOUND, eq: [0, 0, 0, 0, 3] }, false)).toBe(true);
    // A separate sound file is delayed by the sync.
    expect(needsGraph({ ...DEFAULT_SOUND, delayMs: 200 }, true)).toBe(false);
    expect(needsGraph({ ...DEFAULT_SOUND, delayMs: -200 }, false)).toBe(false);
  });
  it("only holds native sound back", () => {
    expect(usableDelay(-300, false)).toBe(0);
    expect(usableDelay(-300, true)).toBe(-300);
    expect(usableDelay(5000, true)).toBe(2000);
    expect(usableDelay(-900, true)).toBe(-500);
  });
  it("rewires the graph only when its shape changes, not for boost or delay amounts", () => {
    const base = graphTopology(DEFAULT_SOUND, false);
    expect(graphTopology({ ...DEFAULT_SOUND, boost: 2.5 }, false)).toBe(base);
    expect(graphTopology({ ...DEFAULT_SOUND, delayMs: 10 }, false)).not.toBe(base);
    expect(graphTopology({ ...DEFAULT_SOUND, delayMs: 10 }, false)).toBe(graphTopology({ ...DEFAULT_SOUND, delayMs: 900 }, false));
    // A separate sound file is delayed by the sync, so its graph has no delay node.
    expect(graphTopology({ ...DEFAULT_SOUND, delayMs: 300 }, true)).toBe(graphTopology(DEFAULT_SOUND, true));
    expect(graphTopology({ ...DEFAULT_SOUND, voice: true }, false)).not.toBe(base);
    expect(graphTopology({ ...DEFAULT_SOUND, night: true }, false)).not.toBe(base);
  });
  it("rewires for the equalizer going on or off, not for its amounts", () => {
    const eq = (v: number) => graphTopology({ ...DEFAULT_SOUND, eq: [v, 0, 0, 0, 0] }, false);
    expect(eq(0)).toBe(graphTopology(DEFAULT_SOUND, false));
    expect(eq(3)).not.toBe(eq(0));
    expect(eq(3)).toBe(eq(-6));
  });
  it("adds make-up gain in night mode", () => {
    expect(masterGain({ ...DEFAULT_SOUND, boost: 2 })).toBe(2);
    expect(masterGain({ ...DEFAULT_SOUND, night: true })).toBe(1.5);
  });
  it("turns wheel notches into volume steps", () => {
    const steps = createWheelSteps();
    expect(steps(100, 0)).toBe(-1);
    expect(steps(-200, 0)).toBe(2);
    expect(steps(40, 0)).toBe(0);
    expect(steps(70, 0)).toBe(-1);
    // Line mode: one line is one notch.
    expect(createWheelSteps()(-3, 1)).toBe(3);
  });
});
