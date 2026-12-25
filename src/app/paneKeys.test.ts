import { describe, expect, it } from "vitest";
import { fileKeyAction } from "./fileKeys";
import { paneKeyAction, paneKeyIgnored } from "./paneKeys";

const key = (k: string, mods: { ctrl?: boolean; shift?: boolean; alt?: boolean } = {}) => ({
  key: k,
  code: k.length === 1 ? `Key${k.toUpperCase()}` : k,
  ctrlKey: !!mods.ctrl,
  shiftKey: !!mods.shift,
  altKey: !!mods.alt,
  metaKey: false,
});

describe("pane keys", () => {
  it("F3 splits, F6 switches, Shift+C and Shift+M send files across", () => {
    expect(paneKeyAction(key("F3"))).toBe("split");
    expect(paneKeyAction(key("F6"))).toBe("switch");
    expect(paneKeyAction(key("C", { shift: true }))).toBe("copyOver");
    expect(paneKeyAction(key("M", { shift: true }))).toBe("moveOver");
  });

  it("leave the other keys alone", () => {
    expect(paneKeyAction(key("c"))).toBeNull(); // C alone: "Copy to…"
    expect(paneKeyAction(key("m"))).toBeNull();
    expect(paneKeyAction(key("F3", { ctrl: true }))).toBeNull();
    expect(paneKeyAction(key("F6", { alt: true }))).toBeNull();
    expect(paneKeyAction(key("F3", { shift: true }))).toBeNull();
    expect(paneKeyAction(key("C", { shift: true, ctrl: true }))).toBeNull(); // Ctrl+Shift+C copies the path
  });

  it("are not file keys too", () => {
    for (const e of [key("F3"), key("F6"), key("C", { shift: true }), key("M", { shift: true })]) expect(fileKeyAction(e, null)).toBeNull();
  });

  it("do nothing in text fields, dialogs and menus", () => {
    const grid = { tagName: "DIV", getAttribute: () => null, parentNode: null };
    expect(paneKeyIgnored(grid)).toBe(false);
    expect(paneKeyIgnored(null)).toBe(false);
    expect(paneKeyIgnored({ tagName: "INPUT" })).toBe(true);
    const inDialog = { tagName: "BUTTON", getAttribute: () => null, parentNode: { tagName: "DIV", getAttribute: (n: string) => (n === "role" ? "dialog" : null) } };
    expect(paneKeyIgnored(inDialog)).toBe(true);
    const inMenu = { tagName: "BUTTON", getAttribute: () => null, parentNode: { tagName: "DIV", getAttribute: (n: string) => (n === "role" ? "menu" : null) } };
    expect(paneKeyIgnored(inMenu)).toBe(true);
  });
});
