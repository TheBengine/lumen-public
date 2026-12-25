import { describe, expect, it } from "vitest";
import { END_S, HARD_DRIFT_S, MAX_NUDGE, nextLatency, soundPosition, syncStep, type SyncState } from "./sync";

const at = (over: Partial<SyncState>): SyncState => ({
  videoTime: 10,
  videoRate: 1,
  audioTime: 10,
  audioDuration: 100,
  starting: false,
  delayMs: 0,
  latencyS: 0,
  ...over,
});

describe("soundPosition", () => {
  it("follows the video, shifted by the delay", () => {
    expect(soundPosition(10, 0)).toBe(10);
    expect(soundPosition(10, 500)).toBe(9.5);
    expect(soundPosition(10, -250)).toBe(10.25);
    expect(soundPosition(0.2, 1000)).toBeCloseTo(-0.8);
  });
});

describe("syncStep", () => {
  it("leaves the sound alone while it is in step", () => {
    expect(syncStep(at({ audioTime: 10.01 }))).toEqual({ seek: null, rate: 1, play: true });
  });

  it("catches up on small drift by speed, not by seeking", () => {
    const ahead = syncStep(at({ audioTime: 10.1 }));
    expect(ahead.seek).toBeNull();
    expect(ahead.rate).toBeLessThan(1);
    const behind = syncStep(at({ audioTime: 9.9, videoRate: 2 }));
    expect(behind.seek).toBeNull();
    expect(behind.rate).toBeGreaterThan(2);
    // Never more than the limit.
    expect(syncStep(at({ audioTime: 10 + HARD_DRIFT_S * 0.99 })).rate).toBeCloseTo(1 - MAX_NUDGE);
  });

  it("seeks only on large drift, to where the video will be once the seek is done", () => {
    expect(syncStep(at({ audioTime: 11 }))).toEqual({ seek: 10, rate: 1, play: true });
    // A seek that takes 150 ms at double speed lands 0.3 s further on.
    expect(syncStep(at({ audioTime: 5, latencyS: 0.15, videoRate: 2 })).seek).toBeCloseTo(10.3);
  });

  it("does not seek over and over when seeks are slow", () => {
    // The last seek took 200 ms, so the sound came back 200 ms behind: caught up by speed.
    const step = syncStep(at({ audioTime: 9.8, latencyS: 0.2 }));
    expect(step.seek).toBeNull();
    expect(step.rate).toBeGreaterThan(1);
  });

  it("lines up exactly when the sound starts", () => {
    expect(syncStep(at({ audioTime: 9.9, starting: true }))).toEqual({ seek: 10, rate: 1, play: true });
    expect(syncStep(at({ audioTime: 10.03, starting: true }))).toEqual({ seek: null, rate: 1, play: true });
  });

  it("holds the sound at its start while the delay keeps it back", () => {
    // 1 s delay, the video at 0.4 s: the sound waits, paused, at 0.
    expect(syncStep(at({ videoTime: 0.4, delayMs: 1000, audioTime: 0.25 }))).toEqual({ seek: 0, rate: 1, play: false });
    expect(syncStep(at({ videoTime: 0.6, delayMs: 1000, audioTime: 0, starting: true }))).toEqual({ seek: null, rate: 1, play: false });
    // Then it starts in step.
    const start = syncStep(at({ videoTime: 1.2, delayMs: 1000, audioTime: 0, starting: true }));
    expect(start.seek).toBeCloseTo(0.2);
    expect(start.play).toBe(true);
  });

  it("never starts an ended sound again", () => {
    // The sound is 2 s shorter than the picture: once the video passes its end it stays ended.
    expect(syncStep(at({ videoTime: 99, audioTime: 98, audioDuration: 98, starting: true }))).toEqual({ seek: null, rate: 1, play: false });
    expect(syncStep(at({ videoTime: 98 - END_S / 2, audioTime: 98, audioDuration: 98 })).play).toBe(false);
    // A negative delay runs it out early.
    expect(syncStep(at({ videoTime: 97.7, delayMs: -500, audioTime: 98, audioDuration: 98, starting: true })).play).toBe(false);
    // Seeking back before its end plays it again from there.
    expect(syncStep(at({ videoTime: 50, audioTime: 98, audioDuration: 98, starting: true }))).toEqual({ seek: 50, rate: 1, play: true });
    // A seek never goes past the end.
    expect(syncStep(at({ videoTime: 97.9, audioTime: 90, audioDuration: 98, latencyS: 0.5 })).seek).toBeCloseTo(98 - END_S);
  });

  it("does nothing with unusable times", () => {
    expect(syncStep(at({ videoTime: NaN }))).toEqual({ seek: null, rate: 1, play: false });
    expect(syncStep(at({ audioDuration: NaN, audioTime: 10 })).play).toBe(true);
  });
});

describe("nextLatency", () => {
  it("averages the measured seek times within bounds", () => {
    expect(nextLatency(0, 0.2)).toBe(0.2);
    expect(nextLatency(0.2, 0.1)).toBeCloseTo(0.17);
    expect(nextLatency(0, 5)).toBe(1);
    expect(nextLatency(0, -1)).toBe(0);
  });
});
