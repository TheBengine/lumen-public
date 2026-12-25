import { describe, expect, it } from "vitest";
import { browseKeyAction } from "./browseKeys";
import { fileKeyAction } from "./fileKeys";

const key = (k: string, mods: Partial<{ ctrl: boolean; shift: boolean; alt: boolean }> = {}) => ({
  key: k,
  code: k.length === 1 ? `Key${k.toUpperCase()}` : k,
  ctrlKey: !!mods.ctrl,
  shiftKey: !!mods.shift,
  altKey: !!mods.alt,
  metaKey: false,
});
const grid = { tagName: "DIV" };
const input = { tagName: "INPUT" };

describe("grid frame keys", () => {
  it("map Explorer's keys", () => {
    expect(browseKeyAction(key("b", { ctrl: true }), grid)).toBe("toggleSidebar");
    expect(browseKeyAction(key("D", { ctrl: true }), grid)).toBe("pinFolder");
    expect(browseKeyAction(key("l", { ctrl: true }), grid)).toBe("editAddress");
    expect(browseKeyAction(key("d", { alt: true }), grid)).toBe("editAddress");
    expect(browseKeyAction(key("F4"), grid)).toBe("editAddress");
  });
  it("leave text fields alone except for the address keys", () => {
    expect(browseKeyAction(key("b", { ctrl: true }), input)).toBeNull();
    expect(browseKeyAction(key("d", { ctrl: true }), input)).toBeNull();
    expect(browseKeyAction(key("l", { ctrl: true }), input)).toBe("editAddress");
    expect(browseKeyAction(key("F4"), input)).toBe("editAddress");
  });
  it("ignore other modifiers and plain letters", () => {
    expect(browseKeyAction(key("b", { ctrl: true, shift: true }), grid)).toBeNull();
    expect(browseKeyAction(key("F4", { alt: true }), grid)).toBeNull();
    expect(browseKeyAction(key("d"), grid)).toBeNull();
    expect(browseKeyAction(key("b"), grid)).toBeNull();
  });
  it("never take a file key", () => {
    for (const k of [key("b", { ctrl: true }), key("d", { ctrl: true }), key("l", { ctrl: true }), key("d", { alt: true }), key("F4")]) {
      expect(fileKeyAction(k, grid)).toBeNull();
    }
  });
});
