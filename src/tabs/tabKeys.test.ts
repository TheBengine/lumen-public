import { describe, expect, it } from "vitest";
import { stripKeyAction, tabKeyAction } from "./tabKeys";

const key = (k: string, mods: { ctrl?: boolean; shift?: boolean; alt?: boolean } = {}) => ({ key: k, ctrlKey: !!mods.ctrl, shiftKey: !!mods.shift, altKey: !!mods.alt });

describe("tab keys", () => {
  it("are the ones of Explorer and the browsers", () => {
    expect(tabKeyAction(key("t", { ctrl: true }))).toBe("new");
    expect(tabKeyAction(key("T", { ctrl: true }))).toBe("new");
    expect(tabKeyAction(key("w", { ctrl: true }))).toBe("close");
    expect(tabKeyAction(key("T", { ctrl: true, shift: true }))).toBe("reopen");
    expect(tabKeyAction(key("Tab", { ctrl: true }))).toBe("next");
    expect(tabKeyAction(key("Tab", { ctrl: true, shift: true }))).toBe("previous");
    expect(tabKeyAction(key("T", { ctrl: true, shift: true }))).toBe("reopen");
  });

  it("leave every other key alone", () => {
    expect(tabKeyAction(key("t"))).toBeNull(); // T alone opens the tags
    expect(tabKeyAction(key("Tab"))).toBeNull();
    expect(tabKeyAction(key("w", { ctrl: true, shift: true }))).toBeNull();
    expect(tabKeyAction(key("w", { ctrl: true, alt: true }))).toBeNull();
    expect(tabKeyAction({ ...key("t", { ctrl: true }), metaKey: true })).toBeNull();
  });
});

describe("keys on the strip", () => {
  it("move between the tabs, round the ends", () => {
    expect(stripKeyAction("ArrowRight", 0, 3)).toEqual({ type: "go", to: 1 });
    expect(stripKeyAction("ArrowRight", 2, 3)).toEqual({ type: "go", to: 0 });
    expect(stripKeyAction("ArrowLeft", 0, 3)).toEqual({ type: "go", to: 2 });
    expect(stripKeyAction("Home", 2, 3)).toEqual({ type: "go", to: 0 });
    expect(stripKeyAction("End", 0, 3)).toEqual({ type: "go", to: 2 });
    expect(stripKeyAction("Delete", 1, 3)).toEqual({ type: "close" });
    expect(stripKeyAction("ArrowDown", 1, 3)).toBeNull();
  });
});
