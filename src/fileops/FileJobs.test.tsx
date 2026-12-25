// The job strip under the real React reconciler (in a minimal DOM): screen readers hear a job once,
// not every progress event.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { findAll, hasClass, installMiniDom } from "../test/miniDom";
import type { FileJob } from "./api";

let send: ((job: FileJob) => void) | null = null;
vi.mock("./api", () => ({
  onFileJob: async (f: (job: FileJob) => void) => {
    send = f;
    return () => {
      send = null;
    };
  },
  cancelFileJob: async () => true,
}));

const dom = installMiniDom();
const { default: FileJobs } = await import("./FileJobs");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  vi.useRealTimers();
});

const job = (itemsDone: number, state: FileJob["state"] = "running"): FileJob => ({
  id: 7,
  label: "Copying to Ferie",
  itemsDone,
  itemsTotal: 2000,
  bytesDone: itemsDone * 1000,
  bytesTotal: 2_000_000,
  current: `IMG_${itemsDone}.jpg`,
  bytesPerSec: 50_000_000,
  etaSec: 30,
  state,
});

describe("file job strip", () => {
  it("announces the job once; the changing line is outside the live region", async () => {
    vi.useFakeTimers();
    root = createRoot(dom.container as unknown as HTMLElement);
    await act(async () => root!.render(<FileJobs waiting={0} onMessage={() => {}} />));
    const live = () => findAll(dom.container, (el) => el.getAttribute("role") === "status" || el.getAttribute("aria-live") !== null);
    expect(live()).toHaveLength(1);
    expect(live()[0].textContent).toBe("");
    const region = live()[0];

    act(() => send!(job(1)));
    act(() => void vi.advanceTimersByTime(500));
    expect(live()).toHaveLength(1);
    expect(live()[0]).toBe(region);
    expect(region.textContent).toBe("Copying to Ferie");
    const strip = findAll(dom.container, (el) => hasClass(el, "file-jobs"))[0];
    expect(strip.getAttribute("role")).toBe("group");
    expect(findAll(dom.container, (el) => hasClass(el, "file-jobs-text"))[0].textContent).toContain("2 of 2000");

    // Progress changes the visible line, not what is announced.
    for (let i = 2; i < 40; i++) act(() => send!(job(i)));
    expect(findAll(dom.container, (el) => hasClass(el, "file-jobs-text"))[0].textContent).toContain("40 of 2000");
    expect(region.textContent).toBe("Copying to Ferie");

    act(() => send!(job(2000, "done")));
    expect(findAll(dom.container, (el) => hasClass(el, "file-jobs"))).toHaveLength(0);
    expect(region.textContent).toBe("");
  });
});
