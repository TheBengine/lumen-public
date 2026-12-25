// The real Waveform under the real React reconciler (in a minimal DOM, with a recording 2D context):
// playing moves only the played clip and the playhead, and cut-out stretches between kept parts are
// dimmed.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { findAll, installMiniDom, MiniElement } from "../test/miniDom";
import type { AudioAnalysis } from "../lib/types";

const dom = installMiniDom();
/** Every bar drawn: canvas index (0 rest, 1 played), x and colour. */
const bars: { canvas: number; x: number; colour: string }[] = [];
let draws = 0;
const canvases: unknown[] = [];
Object.assign(MiniElement.prototype, {
  clientWidth: 100,
  clientHeight: 20,
  getContext(this: unknown) {
    if (!canvases.includes(this)) canvases.push(this);
    const canvas = canvases.indexOf(this);
    if (canvas === 0) draws++;
    const ctx = {
      fillStyle: "",
      clearRect() {},
      fillRect(x: number) {
        bars.push({ canvas, x, colour: ctx.fillStyle });
      },
    };
    return ctx;
  },
});
const g = globalThis as Record<string, unknown>;
g.getComputedStyle = () => ({ getPropertyValue: (name: string) => ({ "--wave-played": "P", "--wave-rest": "R", "--wave-dim": "D" })[name] ?? "" });
g.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

// Rust's columns never arrive here: the analysis's own buckets are drawn.
vi.mock("../lib/api", () => ({ audioPeaks: () => new Promise(() => {}) }));

const { default: Waveform, isKept, spansKey } = await import("./Waveform");

// 200 buckets over 10 s in 100 px: 10 px a second.
const analysis: AudioAnalysis = {
  info: {} as AudioAnalysis["info"],
  duration: 10,
  peaks: Array.from({ length: 200 }, () => [-0.5, 0.5] as [number, number]),
  loudness: null,
  peakDb: 0,
};

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  bars.length = 0;
  canvases.length = 0;
  draws = 0;
});

const render = (time: number, kept: { start: number; end: number }[]) =>
  act(() => root!.render(<Waveform path="C:\v.mp4" analysis={analysis} duration={10} time={time} kept={kept.map((k) => ({ ...k }))} onSeek={() => {}} label="Sound" />));

describe("waveform", () => {
  it("knows what is kept", () => {
    const parts = [
      { start: 0, end: 2 },
      { start: 5, end: 10 },
    ];
    expect(isKept(1, parts)).toBe(true);
    expect(isKept(3, parts)).toBe(false);
    expect(isKept(3, undefined)).toBe(true);
    expect(spansKey(parts)).toBe("0:2,5:10");
  });

  it("draws the bars once while playing and dims the stretch between kept parts", () => {
    root = createRoot(dom.container as unknown as HTMLElement);
    const parts = [
      { start: 0, end: 2 },
      { start: 5, end: 10 },
    ];
    render(0, parts);
    const first = draws;
    expect(first).toBeGreaterThan(0);
    // 4 s is cut out: dim on both layers; 6 s and 1 s are kept.
    const at = (canvas: number, x: number) => bars.find((b) => b.canvas === canvas && Math.abs(b.x - x) < 1e-6)?.colour;
    expect([at(0, 40), at(1, 40)]).toEqual(["D", "D"]);
    expect([at(0, 60), at(1, 60), at(0, 10)]).toEqual(["R", "P", "R"]);
    // Playing (new time, a new but equal parts array each render) never redraws the bars.
    for (const t of [1, 2, 3, 7.5]) render(t, parts);
    expect(draws).toBe(first);
    const played = findAll(dom.container, (el) => el.className === "waveform-played")[0];
    const head = findAll(dom.container, (el) => el.className === "waveform-head")[0];
    expect(played.style.clipPath).toBe("inset(0 25% 0 0)");
    expect(head.style.left).toBe("min(75%, calc(100% - 1px))");
    // Changing the parts does.
    render(7.5, [{ start: 0, end: 10 }]);
    expect(draws).toBe(first + 1);
  });
});
