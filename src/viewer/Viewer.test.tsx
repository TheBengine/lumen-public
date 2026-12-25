// The real Viewer under the real React reconciler (in a minimal DOM): which file it shows when the
// app opens another one while it is open, and that one player plays at a time.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act, useEffect, useImperativeHandle, type Ref } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom } from "../test/miniDom";
import type { Entry } from "../lib/types";
import { testSortKey } from "../test/sortKey";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setFullscreen: () => Promise.resolve(), setAlwaysOnTop: () => Promise.resolve() }),
}));
vi.mock("../lib/api", () => ({
  getViewerPrefs: () => new Promise(() => {}),
  setViewerPrefs: () => Promise.resolve(null),
  saveScreenshot: () => Promise.resolve(null),
  // Photos (the slideshow tests): headers and frames that never arrive, the display kept awake.
  imageHeader: () => new Promise(() => {}),
  animationInfo: () => new Promise(() => {}),
  keepDisplayAwake: () => Promise.resolve(null),
}));

/** Players that are mounted (their effects ran and were not cleaned up): what still plays. */
const livePlayers = new Set<string>();
/** The player actions the viewer asked for, in order. */
const playerActs: string[] = [];
/** Every player mount, in order: what started loading at some point. */
const mountedPlayers: string[] = [];
vi.mock("./MediaPlayer", () => ({
  default: function FakePlayer({ entry, handle }: { entry: Entry; handle: Ref<unknown> }) {
    useImperativeHandle(handle, () => ({
      toggle() {},
      act: (a: string) => void playerActs.push(a),
      capture: () => null,
      chapter: () => false,
      escape: () => false,
    }));
    useEffect(() => {
      livePlayers.add(entry.path);
      mountedPlayers.push(entry.path);
      return () => void livePlayers.delete(entry.path);
    }, [entry.path]);
    return <div className="media-player" data-path={entry.path} />;
  },
}));
vi.mock("./ImageView", () => ({ default: ({ entry }: { entry: Entry }) => <div className="image-view" data-path={entry.path} /> }));
vi.mock("./CompareView", () => ({ default: () => <div className="compare" /> }));
vi.mock("./InfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("./player/MediaInfoPanel", () => ({ default: ({ entry }: { entry: Entry }) => <aside className="info-panel" data-path={entry.path} /> }));
vi.mock("./usePrefetch", () => ({ usePrefetch: () => {} }));
vi.mock("./usePhotoSize", () => ({ usePhotoSize: () => null }));
vi.mock("./player/useMediaProbe", () => ({ useMediaProbe: () => ({ state: "loading" }) }));

const dom = installMiniDom();
const { default: Viewer } = await import("./Viewer");

const video = (dir: string, name: string): Entry => ({ path: `${dir}\\${name}`, name, kind: "video", ext: name.split(".").pop()!, size: 1, modifiedMs: 1, sortKey: name.toLowerCase() });
// Folder A: the movie playing at index 2. Folder B: the 12 test videos, sorted by name.
const A = ["a.mp4", "b.mp4", "movie.mkv", "trailer.mp4"].map((n) => video("C:\\hdr", n));
const B = [
  "h264_80mbit.mp4", "h264_aac_71.mp4", "h264_ac3_51.mp4", "h264_dts.mkv", "h264_eac3_51.mp4", "h264_flac_71.mp4",
  "h264_opus_71.mp4", "h264_truehd71.mkv", "hevc10.mp4", "hevc10_eac3.mkv", "hevc8.mp4", "vp9_10.webm",
].map((n) => video("C:\\B", n));
const TRUEHD = 7;

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  livePlayers.clear();
  playerActs.length = 0;
  mountedPlayers.length = 0;
  dom.storage.clear();
});

const folderOf = (files: Entry[]) => files[0].path.slice(0, files[0].path.lastIndexOf("\\"));

/**
 * Renders the viewer as App does: `index` follows what the viewer reports, `openId` and `folder`
 * (the listing's path) are the app's.
 */
function mount(files: Entry[], index: number) {
  const state = { files, folder: folderOf(files), index, openId: 0, reported: [] as number[], closed: 0, fileActions: [] as { type: string }[] };
  const onIndex = (i: number) => {
    state.index = i;
    state.reported.push(i);
    draw();
  };
  const noop = () => {};
  const draw = () =>
    root!.render(
      <Viewer
        files={state.files}
        folder={state.folder}
        index={state.index}
        openId={state.openId}
        onIndex={onIndex}
        onClose={() => void state.closed++}
        onEdit={noop}
        onEditMedia={noop}
        onFileAction={(a) => void state.fileActions.push(a)}
        onContextMenu={noop}
        onMessage={noop}
      />,
    );
  root = createRoot(dom.container as unknown as HTMLElement);
  act(draw);
  return {
    state,
    /** handleLaunch: another folder (or the same one again) with the launched file's index. */
    open(next: Entry[], at: number) {
      state.files = next;
      state.folder = folderOf(next);
      state.index = at;
      state.openId++;
      act(draw);
    },
    /**
     * openTo publishing a launched file's folder before placing the file (its saved view sorts or
     * filters by rating, so the meta load comes first): new listing, old index and openId.
     */
    publish(next: Entry[]) {
      state.files = next;
      state.folder = folderOf(next);
      act(draw);
    },
    /** The launch's placement once the meta is in: index and openId, the listing as it is. */
    place(at: number) {
      state.index = at;
      state.openId++;
      act(draw);
    },
    /** A list change that is not an open (a file added or removed by the watcher). */
    relist(next: Entry[]) {
      state.files = next;
      act(draw);
    },
    /** The viewer's own → key. */
    next() {
      act(() => dom.pressKey("ArrowRight"));
    },
  };
}

const players = () => findAll(dom.container, (el) => hasClass(el, "media-player"));
const shownName = () => findAll(dom.container, (el) => hasClass(el, "viewer-name"))[0]?.textContent;

describe("Viewer: a file opened while the viewer is open", () => {
  it("shows the launched file of the other folder, not the one at the old index", () => {
    const v = mount(A, 2);
    expect(shownName()).toBe("movie.mkv");
    v.open(B, TRUEHD);
    expect(shownName()).toBe("h264_truehd71.mkv");
    expect(v.state.index).toBe(TRUEHD);
  });

  it("follows a second launch into the same folder", () => {
    const v = mount(A, 2);
    v.open(B, TRUEHD);
    v.relist(B); // nothing asked: stays
    expect(shownName()).toBe("h264_truehd71.mkv");
    v.open(B, 0);
    expect(shownName()).toBe("h264_80mbit.mp4");
    v.open(B, TRUEHD);
    expect(shownName()).toBe("h264_truehd71.mkv");
  });

  it("still keeps the shown file when only the list changes", () => {
    const v = mount(B, TRUEHD);
    v.relist(B.filter((_, i) => i !== 0)); // a file before it was deleted
    expect(shownName()).toBe("h264_truehd71.mkv");
    expect(v.state.index).toBe(TRUEHD - 1);
  });
});

describe("Viewer: one player at a time", () => {
  it("unmounts the old player on a launch while the video info panel is open", () => {
    dom.storage.set("lumen.infoOpen", "1");
    const v = mount(A, 2);
    expect([...livePlayers]).toEqual([A[2].path]);
    v.open(B, TRUEHD);
    expect([...livePlayers]).toEqual([B[TRUEHD].path]);
    expect(players().map((p) => p.getAttribute("data-path"))).toEqual([B[TRUEHD].path]);
  });

  it("unmounts the old player when stepping to the next video with the info panel open", () => {
    dom.storage.set("lumen.infoOpen", "1");
    const v = mount(B, 0);
    v.next();
    v.next();
    expect(shownName()).toBe("h264_ac3_51.mp4");
    expect(v.state.index).toBe(2);
    expect([...livePlayers]).toEqual([B[2].path]);
    expect(players()).toHaveLength(1);
  });
});

describe("Viewer: keys have one owner", () => {
  it("F2 while a video plays opens Rename and does not touch the subtitles", () => {
    const v = mount(A, 2);
    act(() => dom.pressKey("F2"));
    expect(v.state.fileActions).toEqual([{ type: "rename" }]);
    expect(playerActs).toEqual([]);
  });

  it("Ctrl+F1 / Ctrl+F2 shift the subtitles and never rename", () => {
    const v = mount(A, 2);
    act(() => dom.pressKey("F2", { ctrl: true }));
    act(() => dom.pressKey("F1", { ctrl: true }));
    expect(playerActs).toEqual(["subDelayUp", "subDelayDown"]);
    expect(v.state.fileActions).toEqual([]);
  });

  it("a held F2 neither renames again nor reaches the player", () => {
    const v = mount(A, 2);
    act(() => dom.pressKey("F2"));
    act(() => dom.pressKey("F2", { repeat: true }));
    expect(v.state.fileActions).toEqual([{ type: "rename" }]);
    expect(playerActs).toEqual([]);
  });

  it("Delete, Ctrl+C, digits, X and T are file actions only", () => {
    const v = mount(A, 2);
    act(() => {
      dom.pressKey("Delete");
      dom.pressKey("c", { ctrl: true });
      dom.pressKey("4");
      dom.pressKey("x");
      dom.pressKey("t");
    });
    expect(v.state.fileActions.map((a) => a.type)).toEqual(["recycle", "copy", "rate", "reject", "tags"]);
    expect(playerActs).toEqual([]);
  });
});

describe("Viewer: a launch that waits for ratings before placing the file", () => {
  // B by rating: the launched TrueHD file sorts first, so at no index the old one had.
  const byRating = [B[TRUEHD], ...B.filter((_, i) => i !== TRUEHD)];

  it("never mounts a player for any file but the launched one", () => {
    dom.storage.set("lumen.infoOpen", "1");
    const v = mount(A, 2);
    v.publish(B); // listing first, by name until the ratings are in
    expect(players()).toHaveLength(0);
    expect([...livePlayers]).toEqual([]);
    v.relist(byRating); // the meta load re-sorts it
    v.next(); // a key in the window moves nothing
    expect(players()).toHaveLength(0);
    v.place(0);
    expect(shownName()).toBe("h264_truehd71.mkv");
    expect(mountedPlayers).toEqual([A[2].path, B[TRUEHD].path]);
    expect([...livePlayers]).toEqual([B[TRUEHD].path]);
  });

  it("reports no index for the other folder before the placement", () => {
    const v = mount(A, 2);
    v.publish(B);
    v.relist(byRating);
    expect(v.state.reported).toEqual([]);
    v.place(0);
    expect(v.state.reported).toEqual([]);
    expect(v.state.index).toBe(0);
  });

  it("keeps the viewer up (no close) on a neutral, busy stage meanwhile", () => {
    const onScreen = () => findAll(dom.container, (el) => hasClass(el, "viewer"));
    const v = mount(A, 2);
    v.publish(B);
    expect(onScreen()).toHaveLength(1);
    expect(onScreen()[0].getAttribute("aria-busy")).toBe("true");
    expect(shownName()).toBeUndefined();
    v.place(0);
    expect(onScreen()[0].getAttribute("aria-busy")).toBeNull();
    expect(v.state.closed).toBe(0);
  });
});

describe("Viewer: slideshow controls never keep focus", () => {
  const photo = (name: string): Entry => ({ path: `C:\P\${name}`, name, kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: testSortKey(name) });
  const button = (label: string) =>
    findAll(dom.container, (el) => el.tagName === "BUTTON" && el.textContent === label)[0];

  it("a click on Shuffle, Pause or Stop leaves focus on the viewer, so Space still pauses", () => {
    mount(["a.jpg", "b.jpg", "c.jpg"].map(photo), 0);
    act(() => dom.pressKey("s"));
    for (const label of ["Shuffle", "Pause", "Stop"]) {
      const el = button(label);
      expect(el, label).toBeDefined();
      // A prevented mousedown is what keeps the browser from focusing the button.
      let down: { defaultPrevented: boolean } | undefined;
      act(() => void (down = emit(el, "mousedown")));
      expect(down?.defaultPrevented, label).toBe(true);
    }
    // The drop-down is the exception: its list only opens on a mousedown that was not prevented.
    const seconds = findAll(dom.container, (el) => el.tagName === "SELECT" && el.getAttribute("aria-label") === "Seconds per photo")[0];
    let down: { defaultPrevented: boolean } | undefined;
    act(() => void (down = emit(seconds, "mousedown")));
    expect(down?.defaultPrevented).toBe(false);
    act(() => emit(button("Shuffle"), "click"));
    expect(button("Shuffle").getAttribute("aria-pressed")).toBe("true");
    act(() => dom.pressKey(" "));
    expect(button("Resume")).toBeDefined();
    expect(button("Shuffle").getAttribute("aria-pressed")).toBe("true");
  });
});
