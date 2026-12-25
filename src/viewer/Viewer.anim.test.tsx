// The real Viewer with an animated GIF: Space pauses at a frame, D / F step, Space plays again,
// and a still photo keeps Space for "next photo".
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { findAll, hasClass, installMiniDom } from "../test/miniDom";
import type { Entry } from "../lib/types";
import { testSortKey } from "../test/sortKey";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setFullscreen: () => Promise.resolve(), setAlwaysOnTop: () => Promise.resolve() }),
}));
const infoCalls: string[] = [];
const shots: { path: string; frame: number | null }[] = [];
vi.mock("../lib/api", () => ({
  getViewerPrefs: () => new Promise(() => {}),
  setViewerPrefs: () => Promise.resolve(null),
  saveScreenshot: () => Promise.resolve(null),
  saveImageRegion: (path: string, _page: number, _region: unknown, _quarter: number, frame: number | null) => {
    shots.push({ path, frame });
    return Promise.resolve("shot.png");
  },
  keepDisplayAwake: () => Promise.resolve(null),
  imageHeader: (path: string) =>
    Promise.resolve({ width: 8, height: 4, format: path.endsWith(".gif") ? "gif" : "jpg", alpha: false, animated: path.endsWith(".gif"), pages: 1 }),
  animationInfo: (path: string) => {
    infoCalls.push(path);
    return Promise.resolve({ frames: 4, delaysMs: [100, 100, 100, 100] });
  },
}));
vi.mock("./ImageView", async () => {
  const { useImperativeHandle } = await vi.importActual<typeof import("react")>("react");
  type Handle = { region(): { region: { x: number; y: number; w: number; h: number }; quarter: number; page: number } };
  return {
    default: function ImageView({ entry, frame, handle }: { entry: Entry; frame?: number | null; handle?: import("react").Ref<Handle> }) {
      useImperativeHandle(handle, () => ({ region: () => ({ region: { x: 0, y: 0, w: 8, h: 4 }, quarter: 0, page: 0 }) }));
      return <div className="image-view" data-path={entry.path} data-frame={frame === null || frame === undefined ? "playing" : String(frame)} />;
    },
  };
});
vi.mock("./MediaPlayer", () => ({ default: () => <div className="media-player" /> }));
vi.mock("./CompareView", () => ({ default: () => <div className="compare" /> }));
vi.mock("./InfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("./player/MediaInfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("./usePrefetch", () => ({ usePrefetch: () => {} }));
vi.mock("./usePhotoSize", () => ({ usePhotoSize: () => null }));
vi.mock("./player/useMediaProbe", () => ({ useMediaProbe: () => ({ state: "loading" }) }));

const dom = installMiniDom();
const { default: Viewer } = await import("./Viewer");

const photo = (name: string): Entry => ({ path: `C:\\p\\${name}`, name, kind: "image", ext: name.split(".").pop()!, size: 1, modifiedMs: 1, sortKey: testSortKey(name) });
const FILES = [photo("dance.gif"), photo("still.jpg")];

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  infoCalls.length = 0;
  shots.length = 0;
});

const flush = () => act(async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve();
});

async function mount(index: number) {
  const state = { index };
  const noop = () => {};
  const draw = () =>
    root!.render(
      <Viewer
        files={FILES}
        folder="C:\p"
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
        onMessage={noop}
      />,
    );
  root = createRoot(dom.container as unknown as HTMLElement);
  act(draw);
  await flush();
  return state;
}

const view = () => findAll(dom.container, (el) => hasClass(el, "image-view"))[0];
const hints = () => findAll(dom.container, (el) => hasClass(el, "viewer-hint")).map((h) => h.textContent);
const press = async (key: string) => {
  act(() => dom.pressKey(key));
  await flush();
};

describe("Viewer: animated images", () => {
  it("Space pauses, F and D step round the frames, Space plays again", async () => {
    await mount(0);
    expect(view().getAttribute("data-frame")).toBe("playing");
    await press(" ");
    expect(infoCalls).toEqual([FILES[0].path]);
    const at = Number(view().getAttribute("data-frame"));
    expect(at).toBeGreaterThanOrEqual(0);
    expect(hints()).toContain(`Frame ${at + 1} / 4, paused`);
    await press("f");
    expect(view().getAttribute("data-frame")).toBe(String((at + 1) % 4));
    await press("d");
    await press("d");
    expect(view().getAttribute("data-frame")).toBe(String((at + 3) % 4));
    await press(" ");
    expect(view().getAttribute("data-frame")).toBe("playing");
    expect(hints().some((h) => h?.startsWith("Frame"))).toBe(false);
  });

  it("Ctrl+E saves the frame on screen, not the first one", async () => {
    await mount(0);
    await press(" ");
    await press("f");
    const at = Number(view().getAttribute("data-frame"));
    act(() => dom.pressKey("e", { ctrl: true }));
    await flush();
    expect(shots).toEqual([{ path: FILES[0].path, frame: at }]);
    // A still photo sends no frame.
    await press("ArrowRight");
    act(() => dom.pressKey("e", { ctrl: true }));
    await flush();
    expect(shots[1]).toEqual({ path: FILES[1].path, frame: null });
  });

  it("a still photo keeps Space for the next photo and D / F do nothing", async () => {
    const state = await mount(1);
    await press("f");
    expect(infoCalls).toEqual([]);
    await press(" ");
    // The last photo: nowhere further to go, and still no animation was asked for.
    expect(state.index).toBe(1);
    expect(infoCalls).toEqual([]);
  });

  it("moving to another file plays the animation again", async () => {
    const state = await mount(0);
    await press(" ");
    expect(view().getAttribute("data-frame")).not.toBe("playing");
    await press("ArrowRight");
    expect(state.index).toBe(1);
    await press("ArrowLeft");
    expect(view().getAttribute("data-frame")).toBe("playing");
  });
});
