// The real Viewer under the real React reconciler (in a minimal DOM): the overlay's hold follows
// what lies under a pointer that does not move, and a select holds only while it is in use.
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { act, useEffect, useImperativeHandle, useState } from "react";
import type { Ref } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom, type MiniElement } from "../test/miniDom";
import type { Entry } from "../lib/types";
import type { PlayerHandle } from "./MediaPlayer";
import { OVERLAY_FADE_MS } from "./overlay";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => new Promise(() => {}), convertFileSrc: (p: string) => p }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setFullscreen: () => Promise.resolve(), setAlwaysOnTop: () => Promise.resolve() }),
}));
vi.mock("../lib/api", () => ({
  getViewerPrefs: () => new Promise(() => {}),
  setViewerPrefs: () => Promise.resolve(null),
  saveScreenshot: () => Promise.resolve(null),
  imageHeader: () => new Promise(() => {}),
  keepDisplayAwake: () => Promise.resolve(null),
}));

interface FakeProps {
  entry: Entry;
  handle: Ref<PlayerHandle>;
  onPlaying?(on: boolean): void;
  onLayoutChange?(): void;
}

/**
 * A playing video with the parts the overlay cares about: the controls bar with a select, and a
 * settings panel (P, Esc) with a select, reported through onLayoutChange as the real player does.
 */
vi.mock("./MediaPlayer", () => ({
  default: function FakePlayer({ entry, handle, onPlaying, onLayoutChange }: FakeProps) {
    const [settings, setSettings] = useState(false);
    useEffect(() => onPlaying?.(true), [onPlaying]);
    const [shown, setShown] = useState(settings);
    useEffect(() => {
      if (shown === settings) return;
      setShown(settings);
      onLayoutChange?.();
    }, [settings, shown, onLayoutChange]);
    useImperativeHandle(handle, () => ({
      toggle() {},
      act: (a) => {
        if (a === "settings") setSettings((o) => !o);
      },
      capture: () => null,
      chapter: () => false,
      subtitlesShowing: () => false,
      escape: () => {
        if (!settings) return false;
        setSettings(false);
        return true;
      },
    }));
    return (
      <div className="media-player" data-path={entry.path}>
        <div className="media-controls">
          <select aria-label="Playback speed" onChange={(e) => e.currentTarget.blur()}>
            <option>1x</option>
            <option>2x</option>
          </select>
        </div>
        {settings && (
          <section className="player-settings">
            <select aria-label="Aspect">
              <option>Fit</option>
            </select>
          </section>
        )}
      </div>
    );
  },
}));
vi.mock("./ImageView", () => ({ default: ({ entry }: { entry: Entry }) => <div className="image-view" data-path={entry.path} /> }));
vi.mock("./CompareView", () => ({ default: () => <div className="compare" /> }));
vi.mock("./InfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("./player/MediaInfoPanel", () => ({ default: () => <aside className="info-panel" /> }));
vi.mock("./usePrefetch", () => ({ usePrefetch: () => {} }));
vi.mock("./usePhotoSize", () => ({ usePhotoSize: () => null }));
vi.mock("./player/useMediaProbe", () => ({ useMediaProbe: () => ({ state: "loading" }) }));

const dom = installMiniDom();
const { default: Viewer } = await import("./Viewer");

const file = (name: string, kind: Entry["kind"]): Entry => ({ path: `C:\\f\\${name}`, name, kind, ext: name.split(".").pop()!, size: 1, modifiedMs: 1, sortKey: name.toLowerCase() });
const FILES = [file("clip.mp4", "video"), file("photo.jpg", "image")];

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  dom.document.hitTest = () => null;
  dom.document.activeElement = dom.document.body;
  vi.useRealTimers();
});

function mount(index = 0) {
  const state = { index };
  const noop = () => {};
  const draw = () =>
    root!.render(
      <Viewer
        files={FILES}
        folder={FILES[0].path.slice(0, FILES[0].path.lastIndexOf("\\"))}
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
}

const one = (cls: string) => findAll(dom.container, (el) => hasClass(el, cls))[0];
const selectIn = (cls: string) => findAll(one(cls), (el) => el.localName === "select")[0];
const viewerIdle = () => hasClass(one("viewer"), "idle");
/** The pointer moves onto `el` at (x, y); the page's hit test finds it there from now on. */
function pointTo(el: MiniElement, x = 500, y = 900) {
  dom.document.hitTest = () => el;
  act(() => void emit(el, "mousemove", { clientX: x, clientY: y }));
}
/** The page changed under the pointer: `under` is what lies there now. */
const nowUnder = (under: () => MiniElement | null) => (dom.document.hitTest = () => under());
const press = (key: string) => act(() => dom.pressKey(key));
const nextFrame = () => act(() => dom.frame());
const waitFade = () => act(() => void vi.advanceTimersByTime(OVERLAY_FADE_MS + 10));

describe("Viewer: the hold follows what is under a still pointer", () => {
  it("hides the bar and cursor once a photo replaces the video whose controls the pointer rested on", () => {
    mount(0);
    pointTo(one("media-controls"));
    waitFade();
    expect(viewerIdle()).toBe(false);
    nowUnder(() => one("image-view"));
    press("ArrowRight");
    expect(one("image-view")).toBeDefined();
    nextFrame();
    waitFade();
    expect(viewerIdle()).toBe(true);
  });

  it("hides them once the settings panel under the pointer is closed with P", () => {
    mount(0);
    press("p");
    pointTo(one("player-settings"));
    waitFade();
    expect(viewerIdle()).toBe(false);
    nowUnder(() => one("media-player"));
    press("p");
    expect(one("player-settings")).toBeUndefined();
    nextFrame();
    waitFade();
    expect(viewerIdle()).toBe(true);
  });

  it("keeps holding when the controls are still under the pointer after the change", () => {
    mount(0);
    press("p");
    pointTo(one("media-controls"));
    press("p");
    nextFrame();
    waitFade();
    expect(viewerIdle()).toBe(false);
  });

  it("does nothing for a pointer that left the viewer", () => {
    mount(0);
    pointTo(one("media-controls"));
    act(() => void emit(one("viewer"), "mouseout", { relatedTarget: null }));
    nowUnder(() => one("media-controls"));
    press("p");
    nextFrame();
    waitFade();
    expect(viewerIdle()).toBe(true);
  });
});

describe("Viewer: a select holds only while it is in use", () => {
  it("holds while its menu may be open and lets go once a value is chosen", () => {
    mount(0);
    pointTo(one("media-player"));
    const speed = selectIn("media-controls");
    act(() => speed.focus());
    waitFade();
    expect(viewerIdle()).toBe(false);
    act(() => void emit(speed, "change"));
    waitFade();
    expect(viewerIdle()).toBe(true);
  });

  it("lets go when the same option was picked (no change) and the pointer moves on", () => {
    mount(0);
    const speed = selectIn("media-controls");
    act(() => speed.focus());
    pointTo(one("media-player"));
    waitFade();
    expect(viewerIdle()).toBe(true);
  });

  it("lets go after Esc", () => {
    mount(0);
    pointTo(one("media-player"));
    const speed = selectIn("media-controls");
    act(() => speed.focus());
    act(() => void emit(speed, "keydown", { key: "Escape" }));
    waitFade();
    expect(viewerIdle()).toBe(true);
  });

  it("lets go when its settings panel closes while it is in use (no blur comes)", () => {
    mount(0);
    press("p");
    pointTo(one("media-player"));
    const aspect = selectIn("player-settings");
    act(() => aspect.focus());
    press("Escape");
    expect(one("player-settings")).toBeUndefined();
    nextFrame();
    waitFade();
    expect(viewerIdle()).toBe(true);
  });
});
