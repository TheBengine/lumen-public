import { describe, expect, it } from "vitest";
import { fileKeyAction } from "../app/fileKeys";
import { advancesAfterRating, resolveIndex, shownIndex, viewerChildKeys, viewerKeyAction, viewerKeyRoute } from "./keys";

const body = { tagName: "BODY" };
const range = { tagName: "INPUT", type: "range" };
const button = { tagName: "BUTTON" };

describe("viewerKeyAction", () => {
  it("maps K to compare", () => {
    expect(viewerKeyAction("k", body)).toBe("compare");
    expect(viewerKeyAction("K", { tagName: "INPUT", type: "text" })).toBeNull();
  });
  it("maps I to info and S to the slideshow, not in fields", () => {
    expect(viewerKeyAction("i", body)).toBe("info");
    expect(viewerKeyAction("S", body)).toBe("slideshow");
    expect(viewerKeyAction("s", { tagName: "INPUT", type: "text" })).toBeNull();
  });
  it("maps L to link (repeat on a sound) and U to shuffle, not in fields", () => {
    expect(viewerKeyAction("l", body)).toBe("link");
    expect(viewerKeyAction("U", body)).toBe("shuffle");
    expect(viewerKeyAction("u", { tagName: "INPUT", type: "text" })).toBeNull();
    expect(viewerKeyRoute(press("l"), body)).toEqual({ to: "viewer", action: "link" });
  });
  it("maps Shift+Enter to movie mode", () => {
    expect(viewerKeyAction("Enter", body, { shift: true })).toBe("movie");
    expect(viewerKeyAction("Enter", button, { shift: true })).toBeNull();
  });
  it("maps the fullscreen keys", () => {
    expect(viewerKeyAction("F11", body)).toBe("fullscreen");
    expect(viewerKeyAction("F11", range)).toBe("fullscreen");
    expect(viewerKeyAction("Enter", body)).toBe("fullscreen");
    expect(viewerKeyAction("Enter", button)).toBeNull();
    expect(viewerKeyAction("Enter", range)).toBeNull();
  });
  it("maps the video keys", () => {
    expect(viewerKeyAction("d", body)).toBe("framePrev");
    expect(viewerKeyAction("F", body)).toBe("frameNext");
    expect(viewerKeyAction("f", { tagName: "INPUT", type: "text" })).toBeNull();
    expect(viewerKeyAction("e", body, { ctrl: true })).toBe("screenshot");
    expect(viewerKeyAction("ArrowRight", body, { shift: true })).toBe("seekForward");
    expect(viewerKeyAction("ArrowLeft", body, { ctrl: true })).toBe("seekBackLong");
    expect(viewerKeyAction("ArrowRight", range, { shift: true })).toBeNull();
    expect(viewerKeyAction("ArrowUp", body)).toBe("volumeUp");
    expect(viewerKeyAction("ArrowUp", range)).toBeNull();
    expect(viewerKeyAction("PageDown", body)).toBe("pageNext");
    expect(viewerKeyAction("PageUp", body)).toBe("pagePrev");
    expect(viewerKeyAction("PageDown", body, { ctrl: true })).toBe("next");
    expect(viewerKeyAction("PageUp", body, { ctrl: true })).toBe("prev");
    expect(viewerKeyAction("z", body)).toBe("speedReset");
    expect(viewerKeyAction("z", body, { ctrl: true })).toBeNull();
  });
  it("maps navigation keys", () => {
    expect(viewerKeyAction("ArrowRight", body)).toBe("next");
    expect(viewerKeyAction("ArrowLeft", body)).toBe("prev");
    expect(viewerKeyAction("Escape", body)).toBe("close");
    expect(viewerKeyAction(" ", body)).toBe("toggle");
  });
  it("leaves arrows to range inputs", () => {
    expect(viewerKeyAction("ArrowRight", range)).toBeNull();
    expect(viewerKeyAction("ArrowLeft", range)).toBeNull();
    expect(viewerKeyAction(" ", range)).toBeNull();
  });
  it("still closes from inside an input", () => {
    expect(viewerKeyAction("Escape", range)).toBe("close");
  });
  it("lets a focused button keep Space but not arrows", () => {
    expect(viewerKeyAction(" ", button)).toBeNull();
    expect(viewerKeyAction("ArrowRight", button)).toBe("next");
  });
  it("maps e to edit, not inside inputs", () => {
    expect(viewerKeyAction("e", body)).toBe("edit");
    expect(viewerKeyAction("E", body)).toBe("edit");
    expect(viewerKeyAction("e", { tagName: "INPUT", type: "search" })).toBeNull();
    expect(viewerKeyAction("e", { tagName: "TEXTAREA" })).toBeNull();
  });
  it("maps the movie player keys", () => {
    expect(viewerKeyAction("m", body, { ctrl: true })).toBe("mute");
    expect(viewerKeyAction("G", body, { ctrl: true })).toBe("goTo");
    expect(viewerKeyAction("g", { tagName: "INPUT", type: "text" }, { ctrl: true })).toBeNull();
    expect(viewerKeyAction("[", body)).toBe("abA");
    expect(viewerKeyAction("]", body)).toBe("abB");
    expect(viewerKeyAction("\\", body)).toBe("abClear");
    expect(viewerKeyAction("a", body)).toBe("aspect");
    expect(viewerKeyAction("P", body)).toBe("settings");
    expect(viewerKeyAction("p", { tagName: "INPUT", type: "checkbox" })).toBeNull();
    expect(viewerKeyAction("F1", body, { ctrl: true })).toBe("subDelayDown");
    expect(viewerKeyAction("F2", body, { ctrl: true })).toBe("subDelayUp");
    // From a focused slider too: F-keys type nothing.
    expect(viewerKeyAction("F2", range, { ctrl: true })).toBe("subDelayUp");
    expect(viewerKeyAction("F2", body, { ctrl: true, shift: true })).toBeNull();
    // F2 alone is Rename (a file key), never a viewer key; F1 alone does nothing.
    expect(viewerKeyAction("F1", body)).toBeNull();
    expect(viewerKeyAction("F2", body)).toBeNull();
  });
  it("ignores other keys", () => {
    expect(viewerKeyAction("q", body)).toBeNull();
  });
});

interface Press {
  ctrl?: boolean;
  shift?: boolean;
  alt?: boolean;
  repeat?: boolean;
  code?: string;
}
const press = (key: string, p: Press = {}) => ({
  key,
  code: p.code ?? (key.length === 1 && /[0-9]/.test(key) ? `Digit${key}` : key.length === 1 ? `Key${key.toUpperCase()}` : key),
  ctrlKey: !!p.ctrl,
  shiftKey: !!p.shift,
  altKey: !!p.alt,
  metaKey: false,
  repeat: !!p.repeat,
});

describe("viewerKeyRoute: one owner per key", () => {
  it("gives F2 to rename only", () => {
    expect(viewerKeyRoute(press("F2"), body)).toEqual({ to: "file", action: { type: "rename" } });
    expect(viewerKeyRoute(press("F2", { shift: true }), body)).toEqual({ to: "file", action: { type: "renameMany" } });
  });
  it("gives Ctrl+F1 / Ctrl+F2 to the subtitle delay only", () => {
    expect(viewerKeyRoute(press("F2", { ctrl: true }), body)).toEqual({ to: "viewer", action: "subDelayUp" });
    expect(viewerKeyRoute(press("F1", { ctrl: true }), body)).toEqual({ to: "viewer", action: "subDelayDown" });
    expect(fileKeyAction(press("F2", { ctrl: true }), body)).toBeNull();
    expect(fileKeyAction(press("F1", { ctrl: true }), body)).toBeNull();
  });
  it("keeps a held file key from falling through to a viewer action", () => {
    expect(viewerKeyRoute(press("F2", { repeat: true }), body)).toEqual({ to: "held" });
    expect(viewerKeyRoute(press("Delete", { repeat: true }), body)).toEqual({ to: "held" });
  });
  it("routes the file keys to the file actions in the viewer", () => {
    expect(viewerKeyRoute(press("Delete"), body)).toEqual({ to: "file", action: { type: "recycle" } });
    expect(viewerKeyRoute(press("c", { ctrl: true }), body)).toEqual({ to: "file", action: { type: "copy" } });
    expect(viewerKeyRoute(press("3"), body)).toEqual({ to: "file", action: { type: "rate", stars: 3 } });
    expect(viewerKeyRoute(press("x"), body)).toEqual({ to: "file", action: { type: "reject" } });
    expect(viewerKeyRoute(press("t"), body)).toEqual({ to: "file", action: { type: "tags" } });
    expect(viewerKeyRoute(press("m", { ctrl: true }), body)).toEqual({ to: "viewer", action: "mute" });
  });
  it("leaves file keys to the tag popover", () => {
    expect(viewerKeyRoute(press("t"), body, true)).toBeNull();
    expect(viewerKeyRoute(press("Escape"), body, true)).toEqual({ to: "viewer", action: "close" });
  });
  it("lets AltGr type the A-B keys", () => {
    const altGr = { ...press("[", { ctrl: true, alt: true, code: "Digit8" }), getModifierState: (k: string) => k === "AltGraph" };
    expect(viewerKeyRoute(altGr, body)).toEqual({ to: "viewer", action: "abA" });
    expect(viewerKeyRoute(press("ArrowRight", { alt: true }), body)).toBeNull();
  });

  it("never has a key that is both a file key and a viewer key", () => {
    const keys = [
      ..."abcdefghijklmnopqrstuvwxyz0123456789[]\-+=?/ ",
      ...["Enter", "Escape", "Tab", "Delete", "Backspace", "Home", "End", "PageUp", "PageDown", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "ContextMenu"],
      ...Array.from({ length: 12 }, (_, i) => `F${i + 1}`),
    ];
    const both: string[] = [];
    for (const key of keys)
      for (const ctrl of [false, true])
        for (const shift of [false, true]) {
          const k = shift && key.length === 1 ? key.toUpperCase() : key;
          const file = fileKeyAction(press(k, { ctrl, shift, code: press(key).code }), body);
          const viewer = viewerKeyAction(k, body, { ctrl, shift });
          if (file && viewer) both.push(`${ctrl ? "Ctrl+" : ""}${shift ? "Shift+" : ""}${k}: ${file.type} / ${viewer}`);
        }
    expect(both).toEqual([]);
  });
});

describe("resolveIndex", () => {
  const paths = ["a", "b", "c", "d"];
  it("finds the anchor path", () => {
    expect(resolveIndex(paths, "c", 0)).toBe(2);
  });
  it("takes the file that took the position when removed", () => {
    expect(resolveIndex(["a", "c", "d"], "b", 1)).toBe(1);
  });
  it("clamps when the last file vanished", () => {
    expect(resolveIndex(["a", "b"], "d", 3)).toBe(1);
  });
  it("returns null when empty", () => {
    expect(resolveIndex([], "a", 0)).toBeNull();
  });
});

describe("shownIndex", () => {
  const b = ["b/0", "b/1", "b/2", "b/3", "b/4", "b/5", "b/6", "b/7"];
  it("goes to the asked index of a new open, even when the shown file is gone (another folder)", () => {
    // Viewer on a/movie at 2, a file at 7 of folder b is launched.
    expect(shownIndex(b, { path: "a/movie", index: 2 }, { index: 7, isNew: true })).toBe(7);
  });
  it("goes to the asked index of a new open in the same folder", () => {
    expect(shownIndex(b, { path: "b/2", index: 2 }, { index: 7, isNew: true })).toBe(7);
  });
  it("keeps the shown file by path when nothing new was asked", () => {
    expect(shownIndex(b, { path: "b/2", index: 2 }, { index: 7, isNew: false })).toBe(2);
    expect(shownIndex(["b/0", "b/2"], { path: "b/2", index: 2 }, { index: 2, isNew: false })).toBe(1);
  });
  it("falls back to the shown file when the asked index is out of range", () => {
    expect(shownIndex(b, { path: "b/3", index: 3 }, { index: 99, isNew: true })).toBe(3);
  });
});

describe("viewerChildKeys", () => {
  it("never gives the picture and the info panel the same key", () => {
    const k = viewerChildKeys("C:\\v\\movie.mkv");
    expect(k.picture).not.toBe(k.info);
  });
});

describe("advancesAfterRating", () => {
  it("advances after rate and reject only when enabled", () => {
    expect(advancesAfterRating({ type: "rate" }, true)).toBe(true);
    expect(advancesAfterRating({ type: "reject" }, true)).toBe(true);
    expect(advancesAfterRating({ type: "rate" }, false)).toBe(false);
    expect(advancesAfterRating({ type: "reject" }, false)).toBe(false);
    expect(advancesAfterRating({ type: "tags" }, true)).toBe(false);
  });
});
