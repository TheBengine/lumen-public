// The real PlayerControls under the real React reconciler (in a minimal DOM): the subtitles and sound
// track menus follow one rule, a small visible name before the select and the choices alone inside.
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act, type ComponentProps } from "react";
import type { Root } from "react-dom/client";
import { findAll, hasClass, installMiniDom, type MiniElement } from "../../test/miniDom";

vi.mock("./SeekBar", () => ({ default: () => <div className="seek-wrap" /> }));

const dom = installMiniDom();
const { default: PlayerControls } = await import("./PlayerControls");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
});

type Props = ComponentProps<typeof PlayerControls>;
const noop = () => {};
const base: Props = {
  over: false,
  playing: false,
  onToggle: noop,
  time: 0,
  duration: 60,
  onSeek: noop,
  chapters: [],
  ab: { a: null, b: null },
  previewPath: null,
  volume: 1,
  muted: false,
  onVolume: noop,
  onMute: noop,
  subtitles: [
    { key: "file:0", label: "English" },
    { key: "emb:2", label: "Dansk (built-in)" },
  ],
  subtitle: "",
  onSubtitle: noop,
  tracks: [
    { key: "0", label: "English · Dolby Digital Plus 5.1" },
    { key: "1", label: "Dansk · AAC stereo" },
  ],
  track: "0",
  onTrack: noop,
  speed: 1,
  onSpeed: noop,
  settingsOpen: false,
  onSettings: noop,
};

function render(over: Partial<Props> = {}) {
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<PlayerControls {...base} {...over} />));
}

const selectNamed = (name: string) => findAll(dom.container, (el) => el.localName === "select" && el.getAttribute("aria-label") === name)[0];
const options = (select: MiniElement) => findAll(select, (el) => el.localName === "option").map((o) => o.textContent);
/** The visible name next to a select: the text of its label apart from the select itself. */
const visibleName = (select: MiniElement) => {
  const label = select.parentNode as MiniElement;
  expect(label.localName).toBe("label");
  expect(hasClass(label, "media-pick")).toBe(true);
  return findAll(label, (el) => hasClass(el, "media-pick-name")).map((n) => n.textContent);
};

describe("PlayerControls: subtitles and sound track menus", () => {
  it("give both menus a small visible name and keep their accessible names", () => {
    render();
    const subs = selectNamed("Subtitles");
    const sound = selectNamed("Sound track");
    expect(subs).toBeDefined();
    expect(sound).toBeDefined();
    expect(visibleName(subs)).toEqual(["Subtitles"]);
    expect(visibleName(sound)).toEqual(["Sound"]);
    // The accessible name holds the visible one (WCAG 2.5.3).
    for (const s of [subs, sound]) {
      const shown = visibleName(s)[0]!;
      expect(s.getAttribute("aria-label")).toContain(shown);
    }
  });

  it("list the choices alone, with no prefix in either menu", () => {
    render();
    expect(options(selectNamed("Subtitles"))).toEqual(["Off", "English", "Dansk (built-in)"]);
    expect(options(selectNamed("Sound track"))).toEqual(["English · Dolby Digital Plus 5.1", "Dansk · AAC stereo"]);
    const all = findAll(dom.container, (el) => el.localName === "option").map((o) => o.textContent ?? "");
    expect(all.filter((t) => /^(Subtitles|Sound|Audio):/.test(t))).toEqual([]);
  });

  it("show the current choice of each menu", () => {
    render({ subtitle: "emb:2", track: "1" });
    expect(selectNamed("Subtitles").value).toBe("emb:2");
    expect(selectNamed("Sound track").value).toBe("1");
    act(() => root!.render(<PlayerControls {...base} subtitle="" track="0" />));
    expect(selectNamed("Subtitles").value).toBe("");
    expect(selectNamed("Sound track").value).toBe("0");
  });

  it("hand the picked key to its own handler", () => {
    const onSubtitle = vi.fn();
    const onTrack = vi.fn();
    render({ onSubtitle, onTrack });
    const pick = (select: MiniElement, value: string) =>
      act(() => {
        const target = Object.assign(select, { value });
        // React listens at the root container; the change reaches it as the browser would send it.
        (dom.container as unknown as { dispatch(type: string, e: unknown): void }).dispatch("change", changeEvent(target));
      });
    pick(selectNamed("Subtitles"), "emb:2");
    pick(selectNamed("Sound track"), "1");
    expect(onSubtitle).toHaveBeenCalledWith("emb:2");
    expect(onTrack).toHaveBeenCalledWith("1");
  });

  it("shows no menu without choices, and no sound menu for a single track", () => {
    render({ subtitles: [], tracks: [{ key: "0", label: "English · AAC stereo" }] });
    expect(selectNamed("Subtitles")).toBeUndefined();
    expect(selectNamed("Sound track")).toBeUndefined();
    expect(findAll(dom.container, (el) => hasClass(el, "media-pick"))).toEqual([]);
  });
});

function changeEvent(target: MiniElement) {
  return {
    type: "change",
    target,
    srcElement: target,
    bubbles: true,
    cancelable: false,
    timeStamp: 0,
    defaultPrevented: false,
    eventPhase: 3,
    isTrusted: true,
    preventDefault() {},
    stopPropagation() {},
  };
}
