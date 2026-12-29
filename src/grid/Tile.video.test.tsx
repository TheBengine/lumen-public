// A video tile carries its play mark with and without a thumbnail, and says "video" to screen
// readers; photos and sounds do neither.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { findAll, hasClass, installMiniDom } from "../test/miniDom";
import type { Entry } from "../lib/types";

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
});

function mount(entry: Entry) {
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() =>
    root!.render(
      <Tile
        id="tile-0"
        index={0}
        entry={entry}
        isFolder={false}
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
      />,
    ),
  );
  const count = (cls: string) => findAll(dom.container, (n) => hasClass(n, cls)).length;
  const tile = findAll(dom.container, (n) => hasClass(n, "tile"))[0];
  return { marks: count("tile-play"), icons: count("tile-icon"), label: tile.getAttribute("aria-label") };
}

const file = (name: string, kind: Entry["kind"], thumb: boolean): Entry => ({
  path: `D:\\pics\\${name}`,
  name,
  kind,
  ext: name.split(".")[1],
  size: 1,
  modifiedMs: 1,
  sortKey: name,
  thumb,
});

describe("video tiles", () => {
  it("have the play mark over their thumbnail", () => {
    expect(mount(file("a.mp4", "video", true))).toEqual({ marks: 1, icons: 0, label: "a.mp4, video" });
  });
  it("have it without a thumbnail too", () => {
    expect(mount(file("b.mp4", "video", false))).toEqual({ marks: 1, icons: 1, label: "b.mp4, video" });
  });
  it("are the only ones with it", () => {
    expect(mount(file("c.jpg", "image", true))).toMatchObject({ marks: 0, label: "c.jpg" });
    act(() => root?.unmount());
    expect(mount(file("d.mp3", "audio", false))).toMatchObject({ marks: 0, label: "d.mp3" });
  });
});
