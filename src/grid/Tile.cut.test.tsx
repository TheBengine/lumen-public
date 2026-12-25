// Cut tiles under the real React reconciler (in a minimal DOM): a file or folder on the clipboard
// as a cut gets the `cut` class (its picture fades) and says so to screen readers, and loses both
// when the clipboard changes.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { findAll, hasClass, installMiniDom } from "../test/miniDom";
import type { Entry, FolderEntry } from "../lib/types";
import { cutStore } from "../fileops/cutStore";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: () => Promise.resolve() }));

const dom = installMiniDom();
const { default: Tile } = await import("./Tile");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  cutStore.set([]);
});

const photo: Entry = { path: "D:\\pics\\a.jpg", name: "a.jpg", kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: "a.jpg" };
const other: Entry = { ...photo, path: "D:\\pics\\b.jpg", name: "b.jpg", sortKey: "b.jpg" };
const trip: FolderEntry = { path: "D:\\pics\\Trip", name: "Trip", modifiedMs: 1, sortKey: "trip" };

function mount() {
  const tile = (entry: Entry | FolderEntry, index: number, isFolder = false) => (
    <Tile
      id={`tile-${index}`}
      index={index}
      entry={entry}
      isFolder={isFolder}
      selected={false}
      marked={false}
      edited={false}
      onActivate={() => {}}
      onContext={() => {}}
      onPress={() => {}}
      renaming={false}
      onRename={() => Promise.resolve(null)}
      onRenameCancel={() => {}}
      onMessage={() => {}}
    />
  );
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() =>
    root!.render(
      <>
        {tile(trip, 0, true)}
        {tile(photo, 1)}
        {tile(other, 2)}
      </>,
    ),
  );
  const tiles = () => findAll(dom.container, (el) => hasClass(el, "tile"));
  return { cut: () => tiles().map((t) => hasClass(t, "cut")), labels: () => tiles().map((t) => t.getAttribute("aria-label")) };
}

describe("cut tiles", () => {
  it("are plain until something is cut", () => {
    const m = mount();
    expect(m.cut()).toEqual([false, false, false]);
    expect(m.labels()).toEqual(["Folder Trip", "a.jpg", "b.jpg"]);
  });

  it("dim the cut file and folder, whoever cut them, and say so", () => {
    const m = mount();
    // As Explorer writes them: its own case for the drive and the names.
    act(() => cutStore.set(["d:\\Pics\\A.JPG", "D:\\pics\\Trip"]));
    expect(m.cut()).toEqual([true, true, false]);
    expect(m.labels()).toEqual(["Folder Trip, cut", "a.jpg, cut", "b.jpg"]);
  });

  it("end when the clipboard is pasted or replaced", () => {
    const m = mount();
    act(() => cutStore.set([photo.path]));
    expect(m.cut()).toEqual([false, true, false]);
    act(() => cutStore.set([other.path])); // another cut replaces it
    expect(m.cut()).toEqual([false, false, true]);
    act(() => cutStore.set([])); // pasted, or something else was copied
    expect(m.cut()).toEqual([false, false, false]);
  });
});
