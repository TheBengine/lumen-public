// The real info panel: the histogram Rust shaped, the shooting rows and "All details".
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { findAll, installMiniDom } from "../test/miniDom";
import type { Entry } from "../lib/types";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: () => Promise.resolve() }));
vi.mock("../lib/api", () => ({
  photoInfo: () =>
    Promise.resolve({
      width: 6000, height: 4000, bytes: 8_400_000, taken: null, camera: "Canon EOS R6", lens: "Sigma 24–70 mm f/2.8",
      focalMm: 35, focal35mm: null, aperture: 2.8, exposure: 0.004, iso: 400, flash: false, latitude: null, longitude: null,
      altitudeM: null, software: null, format: "JPEG", colorProfile: "Display P3", exposureBias: 1, exposureProgram: "Manual",
      metering: "Spot", whiteBalance: null, artist: null, copyright: "2026 Ana Silva", description: null,
      details: [{ label: "Model", value: "EOS R6" }, { label: "Exposure program", value: "manual" }],
    }),
  imageHistogram: () =>
    Promise.resolve({ red: "M0 64L256 64Z", green: "M0 64L256 64Z", blue: "M0 64L256 64Z", luma: "M0 64L256 64Z", shadowsClipped: 0, highlightsClipped: 12 }),
}));

const dom = installMiniDom();
const { default: InfoPanel } = await import("./InfoPanel");
const entry: Entry = { path: "C:\\p\\a.jpg", name: "a.jpg", kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: "a.jpg" };

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
});

const tag = (name: string) => findAll(dom.container, (el) => el.tagName?.toUpperCase() === name);

describe("InfoPanel", () => {
  it("shows the histogram, the shooting rows and every tag", async () => {
    root = createRoot(dom.container as unknown as HTMLElement);
    act(() => root!.render(<InfoPanel entry={entry} onClose={() => {}} onMessage={() => {}} />));
    await act(async () => {
      for (let i = 0; i < 5; i++) await Promise.resolve();
    });
    // Element lists are compared by what they say: printing a mini-DOM element would fail.
    expect(tag("PATH").filter((p) => p.className.startsWith("hist-")).length).toBe(4);
    expect(tag("FIGCAPTION")[0]?.textContent).toBe("Clipped: highlights 1.2 %");
    const terms = tag("DT").map((d) => d.textContent);
    expect(terms).toEqual(expect.arrayContaining(["Colour", "Mode", "Copyright", "Model", "Exposure program"]));
    expect(tag("SUMMARY")[0]?.textContent).toBe("All details (2)");
    // The summary carries its own chevron (display: flex drops the built-in marker).
    expect(findAll(tag("SUMMARY")[0], (el) => el.tagName?.toUpperCase() === "SVG").length).toBe(1);
    const dds = tag("DD").map((d) => d.textContent);
    expect(dds).toContain("f/2.8 · 1/250 s · ISO 400 · +1 EV");
    expect(dds).toContain("Manual · Spot metering");
  });
});
