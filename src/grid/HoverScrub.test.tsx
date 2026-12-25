// The real HoverScrub under the real React reconciler (in a minimal DOM, with a recording 2D
// context): the pointer's place across the tile picks the frame Rust's sheet shows, and a press
// or leaving the tile brings the poster back.
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, hasClass, installMiniDom, MiniElement } from "../test/miniDom";
import type { Entry } from "../lib/types";
import { createHoverScrub, HOVER_DWELL_MS, HOVER_NOTE_MS, type StripReply } from "./hoverStrips";

const dom = installMiniDom();
/** Every frame drawn: the sheet rectangle it was taken from. */
const drawn: { sx: number; sy: number; sw: number; sh: number; dw: number; dh: number }[] = [];
Object.assign(MiniElement.prototype, {
  getContext() {
    return {
      drawImage(_img: unknown, sx: number, sy: number, sw: number, sh: number, _dx: number, _dy: number, dw: number, dh: number) {
        drawn.push({ sx, sy, sw, sh, dw, dh });
      },
    };
  },
});

const { default: HoverScrub } = await import("./HoverScrub");

const entry: Entry = { path: "C:\\v\\a.mp4", name: "a.mp4", kind: "video", ext: "mp4", size: 22, modifiedMs: 11, sortKey: "a" };
const ready: StripReply = { state: "ready", frames: 16, columns: 4, modifiedMs: 11, size: 22 };

function fakeScrub() {
  const asked: { id: number; answer(r: StripReply): void }[] = [];
  const cancelled: number[] = [];
  const scrub = createHoverScrub<{ width: number; height: number }>({
    request: (_path, id) => new Promise((answer) => asked.push({ id, answer })),
    cancel: (id) => void cancelled.push(id),
    load: () => Promise.resolve({ width: 1280, height: 720 }),
    enabled: () => Promise.resolve(true),
    log: (m) => {
      throw new Error(m);
    },
    firstRequest: 0,
  });
  return { scrub, asked, cancelled };
}

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
beforeEach(() => {
  vi.useFakeTimers();
  drawn.length = 0;
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  vi.useRealTimers();
});

/** A video tile 200 px wide whose left edge is at x = 100, with the scrubber in its art. */
function mount(t: ReturnType<typeof fakeScrub>, durationMs: number | null = 60_000) {
  root = createRoot(dom.container as unknown as Element);
  act(() =>
    root!.render(
      <div className="tile file video">
        <div className="tile-art">
          <HoverScrub entry={entry} durationMs={durationMs} scrub={t.scrub as never} />
        </div>
        <span className="tile-name">a.mp4</span>
      </div>,
    ),
  );
  const tile = findAll(dom.container, (el) => hasClass(el, "tile"))[0];
  tile.getBoundingClientRect = () => ({ left: 100, right: 300, top: 0, bottom: 200, x: 100, y: 0, width: 200, height: 200 });
  const one = (cls: string) => findAll(dom.container, (el) => hasClass(el, cls))[0] as MiniElement | undefined;
  const pointer = (type: string, x: number, more: Record<string, unknown> = {}) => act(() => void emit(tile, type, { clientX: x, pointerType: "mouse", ...more }));
  return { tile, one, pointer };
}

/** The pointer rests on the tile until the strip is there. */
async function hoverUntilReady(t: ReturnType<typeof fakeScrub>, m: ReturnType<typeof mount>, x: number) {
  m.pointer("pointerenter", x);
  await act(() => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS));
  t.asked[t.asked.length - 1].answer(ready);
  await act(() => vi.advanceTimersByTimeAsync(0));
}

describe("HoverScrub", () => {
  it("shows nothing until the pointer has rested on the tile and the strip is there", async () => {
    const t = fakeScrub();
    const m = mount(t);
    expect(m.one("tile-scrub")).toBeDefined();
    expect(m.one("tile-scrub")!.getAttribute("aria-hidden")).toBe("true");
    expect(m.one("tile-scrub-frame")).toBeUndefined();
    m.pointer("pointerenter", 150);
    await act(() => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS));
    // Asked for, quick so far: still only the poster, no note.
    expect(t.asked.length).toBe(1);
    expect(m.one("tile-scrub-frame")).toBeUndefined();
    expect(m.one("tile-scrub-note")).toBeUndefined();
    t.asked[0].answer(ready);
    await act(() => vi.advanceTimersByTimeAsync(0));
    const canvas = m.one("tile-scrub-frame")!;
    expect(canvas.localName).toBe("canvas");
    expect([canvas.getAttribute("width"), canvas.getAttribute("height")]).toEqual(["320", "180"]);
    expect(hasClass(m.one("tile-scrub")!, "on")).toBe(true);
    // 50 px into a 200 px tile: a quarter of the video, frame 4 (second row, first cell).
    expect(drawn).toEqual([{ sx: 0, sy: 180, sw: 320, sh: 180, dw: 320, dh: 180 }]);
    expect(m.one("tile-scrub-pos")!.childNodes[0]).toMatchObject({ style: { width: "25.00%" } });
  });

  it("moving across the tile scrubs: a new frame only when the pointer reaches the next one", async () => {
    const t = fakeScrub();
    const m = mount(t);
    await hoverUntilReady(t, m, 100);
    expect(drawn).toEqual([{ sx: 0, sy: 0, sw: 320, sh: 180, dw: 320, dh: 180 }]);
    const fill = m.one("tile-scrub-pos")!.childNodes[0] as MiniElement;
    // 6 px on: still the first sixteenth, the line follows the pointer.
    m.pointer("pointermove", 106);
    expect(drawn.length).toBe(1);
    expect(fill.style.width).toBe("3.00%");
    m.pointer("pointermove", 113);
    expect(drawn[1]).toMatchObject({ sx: 320, sy: 0 });
    m.pointer("pointermove", 299);
    expect(drawn[2]).toMatchObject({ sx: 960, sy: 540 });
    expect(fill.style.width).toBe("99.50%");
    expect(t.asked.length).toBe(1);
  });

  it("leaving the tile brings the poster back", async () => {
    const t = fakeScrub();
    const m = mount(t);
    await hoverUntilReady(t, m, 150);
    m.pointer("pointerleave", 350);
    expect(m.one("tile-scrub-frame")).toBeUndefined();
    expect(hasClass(m.one("tile-scrub")!, "on")).toBe(false);
  });

  it("a press stops the preview (the click, the mark or the drag is the tile's), and it returns with the next move", async () => {
    const t = fakeScrub();
    const m = mount(t);
    await hoverUntilReady(t, m, 150);
    const press = emit(m.tile, "pointerdown", { clientX: 150, pointerType: "mouse", buttons: 1 });
    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(press.defaultPrevented).toBe(false);
    expect(m.one("tile-scrub-frame")).toBeUndefined();
    // Moves with the button held (a drag starting) show nothing.
    m.pointer("pointermove", 170, { buttons: 1 });
    await act(() => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS));
    expect(m.one("tile-scrub-frame")).toBeUndefined();
    // Released and moved: the kept strip shows again after the dwell, without asking Rust.
    m.pointer("pointermove", 250);
    await act(() => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS));
    expect(m.one("tile-scrub-frame")).toBeDefined();
    expect(drawn[drawn.length - 1]).toMatchObject({ sx: 0, sy: 540 });
    expect(t.asked.length).toBe(1);
  });

  it("says Loading only when the strip takes long, and cancels it when the pointer leaves", async () => {
    const t = fakeScrub();
    const m = mount(t);
    m.pointer("pointerenter", 150);
    await act(() => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS + HOVER_NOTE_MS - 1));
    expect(m.one("tile-scrub-note")).toBeUndefined();
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(m.one("tile-scrub-note")!.textContent).toBe("Loading…");
    expect(m.one("tile-scrub-frame")).toBeUndefined();
    m.pointer("pointerleave", 400);
    expect(m.one("tile-scrub-note")).toBeUndefined();
    expect(t.cancelled).toEqual([t.asked[0].id]);
  });

  it("a finger does not scrub, and a tile that goes away stops its strip", async () => {
    const t = fakeScrub();
    const m = mount(t);
    m.pointer("pointerenter", 150, { pointerType: "touch" });
    await act(() => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS));
    expect(t.asked).toEqual([]);
    m.pointer("pointerenter", 150);
    await act(() => vi.advanceTimersByTimeAsync(HOVER_DWELL_MS));
    expect(t.asked.length).toBe(1);
    act(() => root?.unmount());
    root = null;
    expect(t.cancelled).toEqual([t.asked[0].id]);
  });

  it("the video's length arriving while the pointer rests does not restart the preview", async () => {
    const t = fakeScrub();
    const m = mount(t, null);
    await hoverUntilReady(t, m, 150);
    act(() =>
      root!.render(
        <div className="tile file video">
          <div className="tile-art">
            <HoverScrub entry={entry} durationMs={60_000} scrub={t.scrub as never} />
          </div>
          <span className="tile-name">a.mp4</span>
        </div>,
      ),
    );
    expect(m.one("tile-scrub-frame")).toBeDefined();
    expect(t.cancelled).toEqual([]);
  });
});
