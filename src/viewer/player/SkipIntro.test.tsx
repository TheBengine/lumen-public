import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { findAll, installMiniDom } from "../../test/miniDom";

const calls: string[] = [];
let answer: { start: number; end: number } | null = null;
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (name: string) => {
    calls.push(name);
    return Promise.resolve(name === "find_intro" ? answer : null);
  },
}));

const dom = installMiniDom();
const { default: SkipIntro } = await import("./SkipIntro");
const { dragsWindow, pictureRatio } = await import("./mini");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root;
const skipped: number[] = [];
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
beforeEach(() => {
  vi.useFakeTimers();
  calls.length = skipped.length = 0;
  answer = { start: 30, end: 70 };
  root = createRoot(dom.container as unknown as HTMLElement);
});
afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
});

const show = (time: number, duration = 1500) =>
  act(async () => {
    root.render(<SkipIntro path="a" time={time} duration={duration} onSkip={(t) => skipped.push(t)} />);
    await vi.advanceTimersByTimeAsync(2000);
  });
const button = () => findAll(dom.container, (el) => el.className.includes("skip-intro"))[0];

it("the button is there only while the intro plays", async () => {
  await show(5);
  await show(5);
  expect(button()).toBeUndefined();
  await show(40);
  expect(button()).toBeDefined();
  await show(69.5);
  expect(button()).toBeUndefined();
  expect(calls).toEqual(["find_intro"]);
});

it("a clip is never looked at; without an intro there is no button; leaving stops the search", async () => {
  await show(40, 120);
  expect(calls).toEqual([]);
  answer = null;
  await show(40);
  await show(41);
  expect(button()).toBeUndefined();
  act(() => root.render(null));
  expect(calls).toEqual(["find_intro", "cancel_intro"]);
});

const page = (found: Record<string, unknown>) => ({ querySelector: (s: string) => found[s] ?? null }) as unknown as Document;

it("the small player takes the shape of the picture on screen", () => {
  const film = { getBoundingClientRect: () => ({ width: 300, height: 400 }) };
  expect(pictureRatio(page({ video: { videoWidth: 1920, videoHeight: 800 } }))).toBeCloseTo(2.4);
  expect(pictureRatio(page({ ".film-surface": film }))).toBeCloseTo(0.75);
  expect(pictureRatio(page({ video: { videoWidth: 0, videoHeight: 0 } }))).toBeCloseTo(16 / 9);
});

it("the small player is moved by its picture, not by its controls", () => {
  const under = (hit: unknown) => ({ closest: () => hit }) as unknown as Element;
  expect(dragsWindow(under(null))).toBe(true);
  expect(dragsWindow(under({}))).toBe(false);
});
