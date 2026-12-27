// The photo map under React (in a minimal DOM, the backend mocked).
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom, type MiniElement } from "../test/miniDom";
import { installMiniQuery } from "../test/miniQuery";
import type { MapMarker, MapSummary, MarkerPhotos } from "./mapApi";

const backend = {
  open: vi.fn<(id: number, folder: string, recursive: boolean) => Promise<MapSummary>>(),
  close: vi.fn<(id: number) => Promise<null>>(),
  markers: vi.fn<(id: number, zoom: number) => Promise<MapMarker[]>>(),
  photos: vi.fn<(id: number, zoom: number, marker: number) => Promise<MarkerPhotos>>(),
};
vi.mock("./mapApi", () => {
  let id = 0;
  return {
    openPhotoMap: (...a: [number, string, boolean]) => backend.open(...a),
    closePhotoMap: (i: number) => backend.close(i),
    photoMapMarkers: (i: number, z: number) => backend.markers(i, z),
    photoMapPhotos: (i: number, z: number, m: number) => backend.photos(i, z, m),
    tileUrl: (key: string) => `tile:${key}`,
    nextMapId: () => ++id,
  };
});
vi.mock("../lib/api", () => ({ requestThumbs: async () => null }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: async () => {} }));

const dom = installMiniDom();
installMiniQuery(dom.document);
Object.assign(globalThis, { ResizeObserver: class { observe() {} disconnect() {} } });
const { default: PhotoMap } = await import("./PhotoMap");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
  const proto = Object.getPrototypeOf(dom.container) as object;
  Object.defineProperty(proto, "clientWidth", { configurable: true, get: () => 1000 });
  Object.defineProperty(proto, "clientHeight", { configurable: true, get: () => 600 });
});
beforeEach(() => {
  backend.close.mockResolvedValue(null);
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  for (const f of Object.values(backend)) f.mockReset();
});

const all = (match: (el: MiniElement) => boolean) => findAll(dom.container, match);
const byClass = (c: string) => all((el) => hasClass(el, c));
const opened: string[] = [];
const mount = async () => {
  root = createRoot(dom.container as unknown as HTMLElement);
  await act(async () => root!.render(<PhotoMap folder="D:\Photos" onClose={() => {}} onMessage={() => {}} onOpenPhoto={(p) => opened.push(p)} />));
  await act(async () => {});
};
const BOUNDS = { left: 0.534, right: 0.535, top: 0.312, bottom: 0.313 };

it("asks for no map pictures when no photo has a place", async () => {
  backend.open.mockResolvedValue({ scanned: 12, placed: 0, capped: false, online: 0, bounds: null });
  await mount();
  expect(dom.container.textContent).toContain("No place is saved in any of the 12 photos here.");
  expect(all((el) => el.localName === "img")).toEqual([]);
  expect(backend.markers).not.toHaveBeenCalled();
});

it("shows markers, the photos behind one, and opens a photo; closing forgets the places", async () => {
  backend.open.mockResolvedValue({ scanned: 12, placed: 3, capped: false, online: 0, bounds: BOUNDS });
  backend.markers.mockResolvedValue([{ id: 0, x: 0.5345, y: 0.3125, count: 3, path: "D:\\Photos\\Trip\\a.jpg" }]);
  backend.photos.mockResolvedValue({ paths: ["D:\\Photos\\Trip\\a.jpg", "D:\\Photos\\b.jpg"], total: 3, bounds: BOUNDS });
  await mount();
  expect(byClass("map-tile").length).toBeGreaterThan(0);
  expect(dom.container.textContent).toContain("OpenStreetMap contributors");
  const marker = byClass("map-marker")[0];
  expect(marker.getAttribute("aria-label")).toBe("3 photos, newest a.jpg");
  await act(async () => void emit(marker, "click"));
  expect(dom.container.textContent).toContain("3 photos, the newest 2 shown");
  act(() => void emit(all((el) => el.getAttribute("aria-label") === "Open b.jpg")[0], "click"));
  expect(opened).toEqual(["D:\\Photos\\b.jpg"]);

  const id = backend.open.mock.calls[0][0];
  act(() => root?.unmount());
  root = null;
  expect(backend.close).toHaveBeenCalledWith(id);
});

it("searches again under a new id without subfolders", async () => {
  backend.open.mockResolvedValue({ scanned: 0, placed: 0, capped: false, online: 0, bounds: null });
  await mount();
  const box = all((el) => el.localName === "input")[0];
  await act(async () => {
    (box as unknown as HTMLInputElement).checked = false;
    emit(box, "click");
  });
  expect(backend.open.mock.calls.map((c) => c.slice(1))).toEqual([["D:\\Photos", true], ["D:\\Photos", false]]);
  expect(backend.close).toHaveBeenCalledWith(backend.open.mock.calls[0][0]);
});
