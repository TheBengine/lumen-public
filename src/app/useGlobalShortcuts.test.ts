import { describe, expect, it } from "vitest";
import { globalKeyAction, swallowsBrowserKey } from "./useGlobalShortcuts";

const open = {
  focusSearchEnabled: true,
  upEnabled: true,
  searchLibraryEnabled: true,
  refreshEnabled: true,
  settingsEnabled: true,
  paletteEnabled: true,
};
const closed = Object.fromEntries(Object.keys(open).map((k) => [k, false])) as typeof open;
const key = (k: string, mods: { ctrl?: boolean; shift?: boolean; alt?: boolean } = {}) => ({
  key: k,
  ctrlKey: !!mods.ctrl,
  shiftKey: !!mods.shift,
  altKey: !!mods.alt,
});
const div = { tagName: "DIV" } as unknown as EventTarget;
const input = { tagName: "INPUT" } as unknown as EventTarget;

describe("globalKeyAction", () => {
  it("maps the app-wide keys", () => {
    expect(globalKeyAction(key("P", { ctrl: true, shift: true }), div, open)).toBe("togglePrivate");
    expect(globalKeyAction(key("F", { ctrl: true, shift: true }), div, open)).toBe("searchLibrary");
    expect(globalKeyAction(key("f", { ctrl: true }), div, open)).toBe("focusSearch");
    expect(globalKeyAction(key(",", { ctrl: true }), div, open)).toBe("openSettings");
    expect(globalKeyAction(key("k", { ctrl: true }), div, open)).toBe("openPalette");
    expect(globalKeyAction(key("F5"), div, open)).toBe("refresh");
    expect(globalKeyAction(key("Backspace"), div, open)).toBe("up");
    // The address keys are the grid frame's (browseKeys.ts).
    expect(globalKeyAction(key("l", { ctrl: true }), div, open)).toBeNull();
    expect(globalKeyAction(key("d", { alt: true }), div, open)).toBeNull();
    expect(globalKeyAction(key("F4"), div, open)).toBeNull();
    expect(globalKeyAction(key("F4", { alt: true }), div, open)).toBeNull();
  });

  it("private mode works everywhere; the rest follow their gates", () => {
    expect(globalKeyAction(key("p", { ctrl: true, shift: true }), div, closed)).toBe("togglePrivate");
    for (const k of [key("f", { ctrl: true }), key("F5"), key(",", { ctrl: true }), key("k", { ctrl: true }), key("Backspace"), key("F4")]) {
      expect(globalKeyAction(k, div, closed)).toBeNull();
    }
  });

  it("leaves Backspace to text fields and modified F5 alone", () => {
    expect(globalKeyAction(key("Backspace"), input, open)).toBeNull();
    expect(globalKeyAction(key("F5", { ctrl: true }), div, open)).toBeNull();
    expect(globalKeyAction(key("f", { ctrl: true, alt: true }), div, open)).toBeNull();
  });
});

describe("swallowsBrowserKey", () => {
  it("blocks the webview's own find, print and reload", () => {
    expect(swallowsBrowserKey(key("F5"), div)).toBe(true);
    expect(swallowsBrowserKey(key("p", { ctrl: true }), div)).toBe(true);
    expect(swallowsBrowserKey(key("r", { ctrl: true }), div)).toBe(true);
    expect(swallowsBrowserKey(key("c", { ctrl: true }), div)).toBe(false);
    expect(swallowsBrowserKey(key("f"), div)).toBe(false);
  });
  it("keeps Ctrl+A for text fields only", () => {
    expect(swallowsBrowserKey(key("a", { ctrl: true }), div)).toBe(true);
    expect(swallowsBrowserKey(key("a", { ctrl: true }), input)).toBe(false);
  });
});
