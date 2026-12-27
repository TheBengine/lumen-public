// The viewer as a sound player: the play queue (Rust's order), Repeat (L) and shuffle (U), and the
// next sound's playable copy prepared while this one plays.
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { act, useEffect, useImperativeHandle, type Ref } from "react";
import type { Root } from "react-dom/client";
import { installMiniDom } from "../test/miniDom";
import type { Entry } from "../lib/types";
import { testSortKey } from "../test/sortKey";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setFullscreen: () => Promise.resolve(), setAlwaysOnTop: () => Promise.resolve() }),
}));
const calls: { order: { paths: string[]; mode: string; first?: string | null }[]; prepared: string[]; cancelled: string[] } = { order: [], prepared: [], cancelled: [] };
vi.mock("../lib/api", () => ({
  getViewerPrefs: () => new Promise(() => {}),
  setViewerPrefs: () => Promise.resolve(null),
  saveScreenshot: () => Promise.resolve(null),
  // The photo: a header and frames that never arrive, the display kept awake.
  imageHeader: () => new Promise(() => {}),
  animationInfo: () => new Promise(() => {}),
  keepDisplayAwake: () => Promise.resolve(null),
  // Tag order: the folder lists b before a, the tags say a, b, c. The fake shuffle reverses the
  // listing and puts the sound playing first, as Rust does.
  audioQueueOrder: (paths: string[], mode: string, _seed: number, first: string | null) => {
    calls.order.push(mode === "folder" ? { paths, mode } : { paths, mode, first });
    if (mode === "folder") return Promise.resolve([...paths].sort());
    const shuffled = [...paths].reverse().filter((p) => p !== first);
    return Promise.resolve(first ? [first, ...shuffled] : shuffled);
  },
  prepareAudio: (p: string) => {
    calls.prepared.push(p);
    return new Promise(() => {});
  },
  cancelAudio: (p: string) => {
    calls.cancelled.push(p);
    return Promise.resolve(null);
  },
}));

let ended: (() => void) | undefined;
let following: { next?: string | null; order?: string[] | null } = {};
const playerActs: string[] = [];
const shownPlayers: string[] = [];
vi.mock("./VideoPlayer", () => ({
  default: function FakePlayer({ entry, handle, onEnded, next, order }: { entry: Entry; handle: Ref<unknown>; onEnded?(): void; next?: string | null; order?: string[] | null }) {
    useImperativeHandle(handle, () => ({
      toggle: () => void playerActs.push("toggle"),
      act: (a: string) => void playerActs.push(a),
      capture: () => null,
      chapter: () => false,
      escape: () => false,
    }));
    useEffect(() => {
      shownPlayers.push(entry.path);
    }, [entry.path]);
    ended = onEnded;
    following = { next, order };
    return <div className="media-player" data-path={entry.path} />;
  },
}));
vi.mock("./ImageView", () => ({ default: () => <div className="image-view" /> }));
vi.mock("./CompareView", () => ({ default: () => <div className="compare" /> }));
vi.mock("./InfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("./player/MediaInfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("../audio/AudioInfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("./usePrefetch", () => ({ usePrefetch: () => {} }));
vi.mock("./usePhotoSize", () => ({ usePhotoSize: () => null }));
vi.mock("./player/useMediaProbe", () => ({ useMediaProbe: () => ({ state: "loading" }) }));

const dom = installMiniDom();
const { default: Viewer } = await import("./Viewer");

const sound = (name: string): Entry => ({ path: `C:\\m\\${name}`, name, kind: "audio", ext: name.split(".").pop()!, size: 1, modifiedMs: 1, sortKey: testSortKey(name) });
const FILES = [sound("b.mp3"), sound("a.mp3"), sound("c.wma"), { ...sound("d.jpg"), kind: "image" as const }];

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  ended = undefined;
  playerActs.length = 0;
  shownPlayers.length = 0;
  calls.order.length = 0;
  calls.prepared.length = 0;
  calls.cancelled.length = 0;
  dom.storage.clear();
  vi.useRealTimers();
});

function mount(index: number) {
  const state = { index, messages: [] as string[], files: FILES, draw: () => {} };
  const noop = () => {};
  const draw = () =>
    root!.render(
      <Viewer
        files={state.files}
        folder="C:\m"
        index={state.index}
        openId={0}
        onIndex={(i) => {
          state.index = i;
          draw();
        }}
        onClose={noop}
        onEdit={noop}
        onEditMedia={noop}
        onFileAction={noop}
        onContextMenu={noop}
        onMessage={(m) => void state.messages.push(m)}
      />,
    );
  state.draw = draw;
  root = createRoot(dom.container as unknown as HTMLElement);
  act(draw);
  return state;
}

const last = <T,>(list: T[]): T | undefined => list[list.length - 1];

/** Lets the queue order promise settle and React re-render. */
const settle = async () => {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
};

it("plays the folder in tag order and stops at the end", async () => {
  const v = mount(1); // a.mp3
  await settle();
  expect(calls.order[0]).toEqual({ paths: FILES.slice(0, 3).map((f) => f.path), mode: "folder" });
  act(() => ended?.());
  expect(v.index).toBe(0); // b.mp3 follows a.mp3 by its tags, though it is listed first
  act(() => ended?.());
  expect(v.index).toBe(2);
  act(() => ended?.());
  expect(v.index).toBe(2); // c.wma was the last: nothing more
});

it("L cycles repeat: folder wraps, this sound restarts", async () => {
  const v = mount(2); // c.wma, last in tag order
  await settle();
  act(() => dom.pressKey("l"));
  expect(last(v.messages)).toBe("Repeat folder");
  act(() => ended?.());
  expect(v.index).toBe(1); // back to a.mp3
  act(() => dom.pressKey("L"));
  expect(last(v.messages)).toBe("Repeat this sound");
  act(() => ended?.());
  expect(v.index).toBe(1);
  expect(playerActs).toEqual(["restart", "toggle"]);
  act(() => dom.pressKey("l"));
  expect(last(v.messages)).toBe("Repeat off");
  expect(JSON.parse(dom.storage.get("lumen.soundQueue")!)).toEqual({ repeat: "off", shuffle: false });
});

it("U shuffles with Rust's order, starting with the sound playing", async () => {
  const v = mount(1);
  await settle();
  act(() => dom.pressKey("u"));
  await settle();
  expect(last(v.messages)).toBe("Shuffle on");
  expect(last(calls.order)).toMatchObject({ mode: "shuffle", first: FILES[1].path });
  // a first, then the reversed listing without it: c, b. Repeat off plays both, then stops.
  act(() => ended?.());
  expect(v.index).toBe(2);
  act(() => ended?.());
  expect(v.index).toBe(0);
  act(() => ended?.());
  expect(v.index).toBe(0);
});

it("a rebuilt list of the same sounds (a rating) keeps the order and doesn't ask again", async () => {
  const v = mount(1);
  await settle();
  expect(calls.order).toHaveLength(1);
  v.files = FILES.map((f) => ({ ...f }));
  act(v.draw);
  await settle();
  expect(calls.order).toHaveLength(1);
  act(() => ended?.());
  expect(v.index).toBe(0); // still the tag order: b follows a
});

it("prepares the next sound when the webview can't play it, and drops that when you move away", async () => {
  vi.useFakeTimers();
  const v = mount(0); // b.mp3; next by tags is c.wma
  await settle();
  act(() => void vi.advanceTimersByTime(2000));
  expect(calls.prepared).toEqual(["C:\\m\\c.wma"]);
  // Moving back to a.mp3: its next is b.mp3 (playable), so the wma copy is no longer wanted.
  act(() => dom.pressKey("ArrowRight"));
  expect(v.index).toBe(1);
  expect(calls.cancelled).toEqual(["C:\\m\\c.wma"]);
});

it("leaves L and U alone on a photo", async () => {
  const v = mount(3);
  await settle();
  act(() => dom.pressKey("l"));
  expect(v.messages).toEqual([]);
});

it("tells the player what follows and the album order around it", async () => {
  mount(1); // a.mp3
  expect(following.order).toBe(null);
  await settle();
  expect(following).toEqual({ next: "C:\\m\\b.mp3", order: ["C:\\m\\a.mp3", "C:\\m\\b.mp3", "C:\\m\\c.wma"] });
});
