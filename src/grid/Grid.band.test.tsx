// The grid's pointer gestures under the real React reconciler (in a minimal DOM with a fixed
// layout): Ctrl + drag is a rubber band from anywhere, a plain press on a tile stays a file drag,
// and the release that ends a band never opens or marks the tile under the pointer.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom, MiniElement } from "../test/miniDom";
import type { Entry, FolderEntry, ViewState } from "../lib/types";
import type { BandBase } from "./useMarks";
import { clear } from "./marks";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: () => Promise.resolve() }));
vi.mock("../lib/api", () => ({ setVisibleThumbs: () => Promise.resolve(null), mediaInfo: () => new Promise(() => {}) }));

const dom = installMiniDom();
// Layout the minimal DOM does not have: a 460 x 400 px grid at the window's top left corner
// (100 px tiles in 4 columns), never scrolled.
const captured: number[] = [];
Object.defineProperties(MiniElement.prototype, {
  clientWidth: { get: () => 460 },
  clientHeight: { get: () => 400 },
  offsetWidth: { get: () => 460 },
  offsetHeight: { get: () => 400 },
  scrollTop: { value: 0, writable: true },
  scrollTo: { value() {} },
  setPointerCapture: { value: (id: number) => void captured.push(id) },
});
class NoResize {
  observe() {}
  unobserve() {}
  disconnect() {}
}
const g = globalThis as Record<string, unknown>;
g.ResizeObserver = NoResize;
g.requestAnimationFrame = (window as unknown as { requestAnimationFrame: unknown }).requestAnimationFrame;
g.cancelAnimationFrame = (window as unknown as { cancelAnimationFrame: unknown }).cancelAnimationFrame;

const { default: Grid } = await import("./Grid");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  captured.length = 0;
  vi.useRealTimers();
});

const DIR = "D:\\pics";
const folder: FolderEntry = { path: `${DIR}\\Trip`, name: "Trip", modifiedMs: 1, sortKey: "trip" };
const file = (name: string): Entry => ({ path: `${DIR}\\${name}`, name, kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: name });
// Cells: Trip, a, b, c in the first row; d, e, f, g in the second.
const files = ["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg", "g.jpg"].map(file);
const view: ViewState = { folder: DIR, scrollOffset: 0, selectedPath: null, sort: "name", sortDesc: false, filter: "all", thumbSize: 100, ratingFilter: "any", tagFilter: null };

/** The middle of the cell in `col`, `row` (window px; the grid is at 0, 0). */
const at = (col: number, row: number) => ({ clientX: 10 + col * 110 + 50, clientY: 10 + row * 110 + 50 });

function mount() {
  const log = {
    presses: [] as string[],
    marked: [] as string[],
    opened: [] as number[],
    folders: [] as string[],
    selected: [] as string[],
    starts: 0,
    updates: [] as { paths: string[]; additive: boolean }[],
    cancels: 0,
  };
  const base: BandBase = { marks: clear(), markMode: false };
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() =>
    root!.render(
      <Grid
        items={{ folders: [folder], files }}
        viewState={view}
        viewId="v0"
        onOpenFile={(i) => log.opened.push(i)}
        onOpenFolder={(p) => log.folders.push(p)}
        onSelect={(p) => log.selected.push(p)}
        onScroll={() => {}}
        onMessage={() => {}}
        markMode={false}
        marks={clear()}
        edited={new Set()}
        onMark={(p) => log.marked.push(p)}
        onMarkAll={() => {}}
        onMarkRange={() => {}}
        onToggleMarkMode={() => {}}
        onExitMarkMode={() => {}}
        onFileAction={() => {}}
        onContextMenu={() => {}}
        onTilePress={(p) => log.presses.push(p)}
        renamingPath={null}
        onRename={() => Promise.resolve(null)}
        onRenameCancel={() => {}}
        band={{
          start: () => (log.starts++, base),
          update: (b, paths, additive) => {
            expect(b).toBe(base);
            log.updates.push({ paths, additive });
          },
          cancel: (b) => {
            expect(b).toBe(base);
            log.cancels++;
          },
        }}
      />,
    ),
  );
  const scroll = findAll(dom.container, (el) => hasClass(el, "grid-scroll"))[0];
  const tiles = findAll(dom.container, (el) => hasClass(el, "tile"));
  expect(tiles).toHaveLength(8);
  const tile = (name: string) => tiles.find((t) => t.getAttribute("aria-label")?.includes(name))!;
  const send = (target: MiniElement, type: string, init: Record<string, unknown>) =>
    act(() => void emit(target, type, { pointerId: 7, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...init }));
  const band = () => findAll(dom.container, (el) => hasClass(el, "grid-band"));
  /** The file names under the band at its last update. */
  const hits = () => log.updates[log.updates.length - 1].paths.map((p) => p.slice(DIR.length + 1));
  return { log, scroll, tile, send, band, hits };
}

describe("grid: Ctrl + drag selects", () => {
  it("a plain press on a tile may become a file drag, and never a band", () => {
    const m = mount();
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1 });
    m.send(m.tile("a.jpg"), "pointermove", { ...at(3, 1), buttons: 1 });
    expect(m.log.presses).toEqual([`${DIR}\\a.jpg`]);
    expect(m.log.starts).toBe(0);
    expect(m.band()).toHaveLength(0);
  });

  it("a Ctrl press on a tile never starts a file drag", () => {
    const m = mount();
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("Trip"), "pointerdown", { ...at(0, 0), buttons: 1, ctrlKey: true });
    expect(m.log.presses).toEqual([]);
  });

  it("Ctrl + click without movement still marks the one file", () => {
    const m = mount();
    const a = m.tile("a.jpg");
    const p = at(1, 0);
    m.send(a, "pointerdown", { ...p, buttons: 1, ctrlKey: true });
    m.send(a, "pointermove", { clientX: p.clientX + 3, clientY: p.clientY + 2, buttons: 1, ctrlKey: true });
    m.send(a, "pointerup", { ...p, ctrlKey: true });
    m.send(a, "click", { ...p, ctrlKey: true });
    expect(m.log.starts).toBe(0);
    expect(m.log.marked).toEqual([`${DIR}\\a.jpg`]);
    // The press is over: moving on without a button draws nothing.
    m.send(m.tile("f.jpg"), "pointermove", { ...at(2, 1), ctrlKey: true });
    expect(m.log.starts).toBe(0);
  });

  it("Ctrl + drag from a tile draws a band that adds the files and folders it touches", () => {
    const m = mount();
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1, ctrlKey: true });
    expect(captured).toEqual([]); // not yet: a click must still reach the tile
    m.send(m.tile("f.jpg"), "pointermove", { ...at(2, 1), buttons: 1, ctrlKey: true });
    expect(m.log.starts).toBe(1);
    expect(captured).toEqual([7]);
    expect(m.band()).toHaveLength(1);
    expect(m.hits()).toEqual(["a.jpg", "b.jpg", "e.jpg", "f.jpg"]);
    expect(m.log.updates.every((u) => u.additive)).toBe(true);
    expect(m.log.presses).toEqual([]);
  });

  it("keeps adding when Ctrl is let go during the drag", () => {
    const m = mount();
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("b.jpg"), "pointermove", { ...at(2, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("g.jpg"), "pointermove", { ...at(3, 1), buttons: 1, ctrlKey: false });
    expect(m.hits()).toEqual(["a.jpg", "b.jpg", "c.jpg", "e.jpg", "f.jpg", "g.jpg"]);
    expect(m.log.updates.every((u) => u.additive)).toBe(true);
    expect(m.band()).toHaveLength(1);
  });

  it("the release that ends the band does not open or mark the tile under the pointer", () => {
    vi.useFakeTimers();
    const m = mount();
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("f.jpg"), "pointermove", { ...at(2, 1), buttons: 1, ctrlKey: true });
    m.send(m.scroll, "pointerup", { ...at(2, 1), ctrlKey: true });
    expect(m.band()).toHaveLength(0);
    // Whatever the browser picks as the click's target, nothing happens: with Ctrl or without.
    m.send(m.tile("f.jpg"), "click", { ...at(2, 1), ctrlKey: true });
    expect(m.log.marked).toEqual([]);
    expect(m.log.opened).toEqual([]);
    expect(m.log.cancels).toBe(0);
    // A later click is a click again.
    act(() => void vi.runAllTimers());
    m.send(m.tile("f.jpg"), "click", at(2, 1));
    expect(m.log.opened).toEqual([5]);
  });

  it("a band released without a click does not swallow the next real click", () => {
    vi.useFakeTimers();
    const m = mount();
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("f.jpg"), "pointermove", { ...at(2, 1), buttons: 1, ctrlKey: true });
    m.send(m.scroll, "pointerup", at(2, 1));
    act(() => void vi.runAllTimers());
    m.send(m.tile("b.jpg"), "click", at(2, 0));
    expect(m.log.opened).toEqual([1]);
  });

  it("Esc puts the marks back, and the release after it does nothing", () => {
    const m = mount();
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("f.jpg"), "pointermove", { ...at(2, 1), buttons: 1, ctrlKey: true });
    m.send(m.scroll, "keydown", { key: "Escape" });
    expect(m.log.cancels).toBe(1);
    expect(m.band()).toHaveLength(0);
    // Still holding the button: the band does not come back.
    m.send(m.scroll, "pointermove", { ...at(3, 1), buttons: 1, ctrlKey: true });
    expect(m.log.starts).toBe(1);
    m.send(m.scroll, "pointerup", { ...at(3, 1), ctrlKey: true });
    m.send(m.tile("g.jpg"), "click", { ...at(3, 1), ctrlKey: true });
    expect(m.log.marked).toEqual([]);
    expect(m.log.opened).toEqual([]);
  });

  it("Ctrl + click marks a folder; a plain click enters it and leaves the ring on it", () => {
    const m = mount();
    m.send(m.tile("Trip"), "click", { ...at(0, 0), ctrlKey: true });
    expect(m.log.marked).toEqual([folder.path]);
    expect(m.log.folders).toEqual([]);
    m.log.selected.length = 0;
    m.send(m.tile("Trip"), "click", at(0, 0));
    expect(m.log.folders).toEqual([folder.path]);
    expect(m.log.selected).toEqual([folder.path]);
  });

  it("starts on a folder tile too, without entering the folder", () => {
    const m = mount();
    m.send(m.tile("Trip"), "pointerdown", { ...at(0, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("d.jpg"), "pointermove", { ...at(1, 1), buttons: 1, ctrlKey: true });
    m.send(m.scroll, "pointerup", { ...at(1, 1), ctrlKey: true });
    m.send(m.tile("e.jpg"), "click", { ...at(1, 1), ctrlKey: true });
    expect(m.log.starts).toBe(1);
    expect(m.hits()).toEqual(["Trip", "a.jpg", "d.jpg", "e.jpg"]);
    expect(m.log.folders).toEqual([]);
    expect(m.log.presses).toEqual([]);
  });

  it("a plain drag from the space between tiles still replaces the marks", () => {
    const m = mount();
    // The gap between the two rows, under column 1.
    m.send(m.scroll, "pointerdown", { clientX: 10 + 110 + 50, clientY: 10 + 103, buttons: 1 });
    expect(captured).toEqual([7]);
    m.send(m.scroll, "pointermove", { ...at(2, 1), buttons: 1 });
    expect(m.log.starts).toBe(1);
    expect(m.hits()).toEqual(["e.jpg", "f.jpg"]);
    expect(m.log.updates.every((u) => !u.additive)).toBe(true);
  });

  it("a release the grid never saw does not leave a band waiting", () => {
    const m = mount();
    // Pressed on a tile, let go outside the window before the band began.
    m.send(m.tile("a.jpg"), "pointerdown", { ...at(1, 0), buttons: 1, ctrlKey: true });
    m.send(m.tile("f.jpg"), "pointermove", { ...at(2, 1), buttons: 0 });
    m.send(m.tile("g.jpg"), "pointermove", { ...at(3, 1), buttons: 0 });
    expect(m.log.starts).toBe(0);
    expect(m.band()).toHaveLength(0);
  });
});
