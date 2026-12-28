// A folder pane and its view in Rust: listed when it comes on screen, suspended in the background,
// closed when it goes, and told only about its own folder's changes.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { installMiniDom } from "../test/miniDom";
import type { ViewChange } from "../lib/api";
import type { Entry, OpenResult } from "../lib/types";

const calls: string[] = [];
let changed: ((c: ViewChange) => void) | null = null;
const file = (path: string): Entry => ({ path, name: path.split("\\").pop()!, kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: path });
const listings = new Map<string, string[]>();
/** Folders whose drive is unplugged: nothing of their path is there. */
const unplugged = new Set<string>();
let drives: ((now: number, before: number) => void)[] = [];
const errors: string[] = [];
const list = (folder: string): OpenResult => ({
  listing: { path: folder, folders: [], files: (listings.get(folder) ?? []).map((n) => file(`${folder}\\${n}`)) },
  fellBackFrom: null,
});

vi.mock("../lib/api", () => ({
  openFolder: (view: string, path: string) => {
    calls.push(`open ${view} ${path}`);
    return unplugged.has(path) ? Promise.reject({ kind: "NotFound", message: path }) : Promise.resolve(list(path));
  },
  driveLetters: () => Promise.resolve(0),
  suspendView: (view: string) => {
    calls.push(`suspend ${view}`);
    return Promise.resolve(null);
  },
  closeView: (view: string) => {
    calls.push(`close ${view}`);
    return Promise.resolve(null);
  },
  getViewState: () => Promise.resolve(null),
  saveViewState: () => Promise.resolve(null),
  saveFolderSort: (folder: string, sort: string, desc: boolean) => {
    calls.push(`sort ${folder} ${sort} ${desc}`);
    return Promise.resolve(null);
  },
  getMeta: () => Promise.resolve({}),
  getEdits: () => Promise.resolve({ records: {}, reset: [] }),
  folderTags: () => Promise.resolve([]),
  datesTaken: () => Promise.resolve({}),
  searchLibrary: () => Promise.resolve({ files: [], capped: false }),
  onFolderChanged: (cb: (c: ViewChange) => void) => {
    changed = cb;
    return Promise.resolve(() => {});
  },
  onWatchFailed: () => Promise.resolve(() => {}),
}));

vi.mock("../places/driveWatch", async (original) => ({
  ...(await original<typeof import("../places/driveWatch")>()),
  driveWatch: {
    subscribe: (l: (now: number, before: number) => void) => {
      drives.push(l);
      return () => {
        drives = drives.filter((x) => x !== l);
      };
    },
  },
}));

const dom = installMiniDom();
const { usePane, usePaneEvents } = await import("./usePane");
const { thumbStore } = await import("../grid/thumbStore");
type Pane = ReturnType<typeof usePane>;

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(async () => {
  await act(async () => root?.unmount());
  root = null;
  calls.length = 0;
  listings.clear();
  unplugged.clear();
  errors.length = 0;
});

const panes: Record<string, Pane> = {};
const notify = (n: { text: string }) => errors.push(n.text);
const showMessage = () => {};
function Probe({ view, live, folder }: { view: string; live: boolean; folder: string | null }) {
  panes[view] = usePane({ view, live, initialFolder: folder, autoOpen: true, onGrid: live, notify, showMessage });
  return null;
}
function Window({ show }: { show: { view: string; live: boolean; folder: string | null }[] }) {
  usePaneEvents();
  return (
    <>
      {show.map((p) => (
        <Probe key={p.view} {...p} />
      ))}
    </>
  );
}
const render = (show: { view: string; live: boolean; folder: string | null }[]) => act(async () => root!.render(<Window show={show} />));
const A = "C:\\A";
const Bf = "D:\\B";

const D_DRIVE = 1 << 3;
const C_DRIVE = 1 << 2;
const driveChange = (now: number, before: number) => act(async () => drives.forEach((l) => l(now, before)));

describe("a pane whose drive is unplugged", () => {
  it("says its folder is away instead of listing old files, and lists it again when the drive is back", async () => {
    listings.set(Bf, ["x.jpg"]);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([{ view: "t1l", live: true, folder: Bf }]);
    expect(panes.t1l.away).toBeNull();
    unplugged.add(Bf);
    await driveChange(C_DRIVE, C_DRIVE | D_DRIVE);
    expect(panes.t1l.away).toBe(Bf);
    expect(panes.t1l.listing).toEqual({ path: Bf, folders: [], files: [] });
    expect(panes.t1l.home).toBe(Bf);
    expect(errors).toEqual([]);
    // Back: the folder is listed again without the user doing anything.
    unplugged.delete(Bf);
    listings.set(Bf, ["x.jpg", "y.jpg"]);
    await driveChange(C_DRIVE | D_DRIVE, C_DRIVE);
    expect(panes.t1l.away).toBeNull();
    expect(panes.t1l.listing?.files.map((f) => f.name)).toEqual(["x.jpg", "y.jpg"]);
  });

  it("leaves a pane on another drive alone", async () => {
    listings.set(A, ["1.jpg"]);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([{ view: "t1l", live: true, folder: A }]);
    calls.length = 0;
    await driveChange(C_DRIVE, C_DRIVE | D_DRIVE);
    expect(calls).toEqual([]);
    expect(panes.t1l.away).toBeNull();
  });

  it("keeps a remembered tab on its folder when the drive is not there at start", async () => {
    unplugged.add(Bf);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([{ view: "t1l", live: true, folder: Bf }]);
    expect(panes.t1l.away).toBe(Bf);
    expect(panes.t1l.home).toBe(Bf);
    expect(panes.t1l.listing?.files).toEqual([]);
    expect(errors).toEqual([]);
    // "Try again" while it is still away changes nothing and shows no error.
    await act(async () => panes.t1l.recheckAway());
    expect(panes.t1l.away).toBe(Bf);
    expect(errors).toEqual([]);
    unplugged.delete(Bf);
    listings.set(Bf, ["x.jpg"]);
    await act(async () => panes.t1l.recheckAway());
    expect(panes.t1l.away).toBeNull();
    expect(panes.t1l.listing?.files.map((f) => f.name)).toEqual(["x.jpg"]);
  });

  it("still reports a folder that cannot be opened from a folder that is there", async () => {
    listings.set(A, ["1.jpg"]);
    unplugged.add(Bf);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([{ view: "t1l", live: true, folder: A }]);
    await act(async () => panes.t1l.openTo(Bf, "push"));
    expect(panes.t1l.away).toBeNull();
    expect(panes.t1l.listing?.path).toBe(A);
    expect(errors).toEqual(["Folder not found."]);
  });
});

describe("a folder pane", () => {
  it("lists its folder when it comes on screen, not before", async () => {
    listings.set(A, ["1.jpg", "2.jpg"]);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([{ view: "t1l", live: false, folder: A }]);
    expect(calls).toEqual([]);
    expect(panes.t1l.listing).toBeNull();
    // What it will show is known for its label all the same.
    expect(panes.t1l.home).toBe(A);
    await render([{ view: "t1l", live: true, folder: A }]);
    expect(calls).toEqual([`open t1l ${A}`]);
    expect(panes.t1l.listing?.files.map((f) => f.name)).toEqual(["1.jpg", "2.jpg"]);
    expect(panes.t1l.folder).toBe(A);
  });

  it("in the background gives up its watcher and thumbnail work, and lists again when it returns", async () => {
    listings.set(A, ["1.jpg"]);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([{ view: "t1l", live: true, folder: A }]);
    await render([{ view: "t1l", live: false, folder: A }]);
    expect(calls).toEqual([`open t1l ${A}`, "suspend t1l"]);
    // What it showed is still there the moment it returns; the folder is listed again behind it.
    listings.set(A, ["1.jpg", "new.jpg"]);
    expect(panes.t1l.listing?.files).toHaveLength(1);
    await render([{ view: "t1l", live: true, folder: A }]);
    expect(calls).toEqual([`open t1l ${A}`, "suspend t1l", `open t1l ${A}`]);
    expect(panes.t1l.listing?.files.map((f) => f.name)).toEqual(["1.jpg", "new.jpg"]);
  });

  it("closes its view when it goes for good", async () => {
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([
      { view: "t1l", live: true, folder: A },
      { view: "t2l", live: false, folder: Bf },
    ]);
    await render([{ view: "t1l", live: true, folder: A }]);
    // The tab that was never shown had no view to suspend; closing one is always safe.
    expect(calls).toEqual([`open t1l ${A}`, "close t2l"]);
  });

  it("hears only about its own folder", async () => {
    listings.set(A, ["1.jpg"]);
    listings.set(Bf, ["x.jpg"]);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([
      { view: "t1l", live: true, folder: A },
      { view: "t1r", live: true, folder: Bf },
    ]);
    const add = (view: string, folder: string, name: string) =>
      act(async () => changed!({ view, folder, added: [file(`${folder}\\${name}`)], removed: [], modified: [], foldersChanged: false }));
    await add("t1r", Bf, "y.jpg");
    expect(panes.t1r.listing?.files.map((f) => f.name)).toEqual(["x.jpg", "y.jpg"]);
    expect(panes.t1l.listing?.files.map((f) => f.name)).toEqual(["1.jpg"]);
    // A late event of a folder the pane has left changes nothing.
    await add("t1l", Bf, "z.jpg");
    expect(panes.t1l.listing?.files.map((f) => f.name)).toEqual(["1.jpg"]);
    // Neither does one for a view nobody has.
    await add("gone", A, "z.jpg");
    expect(panes.t1l.listing?.files).toHaveLength(1);
  });

  it("keeps the thumbnails of every folder some pane shows", async () => {
    listings.set(A, ["1.jpg"]);
    listings.set(Bf, ["x.jpg"]);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([
      { view: "t1l", live: true, folder: A },
      { view: "t2l", live: true, folder: Bf },
    ]);
    thumbStore.markReady(`${A}\\1.jpg`);
    thumbStore.markReady(`${Bf}\\x.jpg`);
    // One pane moves on: the other pane's thumbnails stay, also while its tab is in the background.
    await render([
      { view: "t1l", live: true, folder: A },
      { view: "t2l", live: false, folder: Bf },
    ]);
    await act(async () => panes.t1l.openTo("E:\\C", "push"));
    expect(panes.t1l.folder).toBe("E:\\C");
    expect(thumbStore.peek(`${A}\\1.jpg`)).toBeUndefined();
    expect(thumbStore.peek(`${Bf}\\x.jpg`)).toBeDefined();
    // Back goes to the folder it came from.
    expect(panes.t1l.canBack).toBe(true);
    await act(async () => panes.t1l.goBack());
    expect(panes.t1l.folder).toBe(A);
    // The other pane closes: its thumbnails go.
    await render([{ view: "t1l", live: true, folder: A }]);
    expect(thumbStore.peek(`${Bf}\\x.jpg`)).toBeUndefined();
  });
});

describe("what a folder is sorted by", () => {
  it("is saved when the user changes it, and only then", async () => {
    listings.set(A, ["1.jpg"]);
    root = createRoot(dom.container as unknown as HTMLElement);
    await render([{ view: "t1l", live: true, folder: A }]);
    calls.length = 0;
    await act(async () => panes.t1l.setViewState({ ...panes.t1l.viewState!, thumbSize: 200 }));
    await act(async () => panes.t1l.onSelectPath(`${A}\\1.jpg`));
    expect(calls).toEqual([]);
    await act(async () => panes.t1l.setViewState({ sort: "size" }));
    await act(async () => panes.t1l.setViewState({ sortDesc: true }));
    expect(calls).toEqual([`sort ${A} size false`, `sort ${A} size true`]);
  });
});
