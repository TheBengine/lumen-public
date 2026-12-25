import { describe, expect, it } from "vitest";
import { CONTROL_SURFACES, focusHolds, holdAfterLayout, isControlSelect, menuHoldAfter, overlayHeld, pointerOnControls } from "./overlay";

const free = { pointer: false, focus: false, menu: false, paused: false, movie: false };

describe("overlayHeld", () => {
  it("lets the overlay fade while media plays and nothing holds it", () => {
    expect(overlayHeld(free)).toBe(false);
    expect(overlayHeld({ ...free, movie: true })).toBe(false);
  });
  it("holds it while the pointer rests on the controls, also in movie mode and when paused", () => {
    expect(overlayHeld({ ...free, pointer: true })).toBe(true);
    expect(overlayHeld({ ...free, pointer: true, movie: true })).toBe(true);
    expect(overlayHeld({ ...free, pointer: true, movie: true, paused: true })).toBe(true);
  });
  it("holds it while a control has focus or a menu is open", () => {
    expect(overlayHeld({ ...free, focus: true })).toBe(true);
    expect(overlayHeld({ ...free, focus: true, movie: true })).toBe(true);
    expect(overlayHeld({ ...free, menu: true })).toBe(true);
    expect(overlayHeld({ ...free, menu: true, movie: true })).toBe(true);
  });
  it("holds it while paused outside movie mode", () => {
    expect(overlayHeld({ ...free, paused: true })).toBe(true);
  });
  it("lets it fade in movie mode when paused with the pointer over the picture", () => {
    expect(overlayHeld({ ...free, paused: true, movie: true })).toBe(false);
  });
});

/** An element inside (or outside) the control surfaces. */
const el = (inControls: boolean, tagName = "DIV", focusVisible = false) => ({
  tagName,
  closest: (s: string) => (s === CONTROL_SURFACES && inControls ? {} : null),
  matches: (s: string) => s === ":focus-visible" && focusVisible,
});

const topBar = { left: 0, right: 1000, top: 0, bottom: 48 };

describe("pointerOnControls", () => {
  it("is true over the controls bar, the seek preview, the settings panel or the top bar buttons", () => {
    expect(pointerOnControls(el(true), 500, 900, topBar)).toBe(true);
  });
  it("is true over the top bar's text, where the pointer reaches the picture below", () => {
    expect(pointerOnControls(el(false), 300, 20, topBar)).toBe(true);
    expect(pointerOnControls(el(false), 0, 0, topBar)).toBe(true);
  });
  it("is false over the picture", () => {
    expect(pointerOnControls(el(false), 300, 48, topBar)).toBe(false);
    expect(pointerOnControls(el(false), 1000, 20, topBar)).toBe(false);
    expect(pointerOnControls(el(false), 300, 20, null)).toBe(false);
    expect(pointerOnControls(null, 300, 400, topBar)).toBe(false);
  });
});

describe("focusHolds", () => {
  it("does not hold for a select only clicked: its use holds through the menu hold instead", () => {
    expect(focusHolds(el(true, "SELECT"))).toBe(false);
    expect(focusHolds(el(true, "SELECT", true))).toBe(true);
  });
  it("holds for a control reached with the keyboard", () => {
    expect(focusHolds(el(true, "BUTTON", true))).toBe(true);
    expect(focusHolds(el(true, "INPUT", true))).toBe(true);
  });
  it("does not hold for a button only clicked", () => {
    expect(focusHolds(el(true, "BUTTON", false))).toBe(false);
  });
  it("does not hold for focus outside the controls or no focus", () => {
    expect(focusHolds(el(false, "SELECT", true))).toBe(false);
    expect(focusHolds(null)).toBe(false);
  });
});

describe("isControlSelect", () => {
  it("is a select inside the controls", () => {
    expect(isControlSelect(el(true, "SELECT"))).toBe(true);
    expect(isControlSelect(el(true, "select"))).toBe(true);
  });
  it("is not another control, a select elsewhere, or nothing", () => {
    expect(isControlSelect(el(true, "BUTTON"))).toBe(false);
    expect(isControlSelect(el(false, "SELECT"))).toBe(false);
    expect(isControlSelect(null)).toBe(false);
  });
});

describe("menuHoldAfter", () => {
  it("holds from the moment a select is focused or pressed", () => {
    expect(menuHoldAfter("focus")).toBe(true);
    expect(menuHoldAfter("press")).toBe(true);
  });
  it("releases once a value is chosen, focus leaves, Esc is pressed or the pointer moves on the page", () => {
    expect(menuHoldAfter("change")).toBe(false);
    expect(menuHoldAfter("blur")).toBe(false);
    expect(menuHoldAfter("escape")).toBe(false);
    expect(menuHoldAfter("move")).toBe(false);
  });
});

describe("holdAfterLayout", () => {
  const body = el(false, "BODY");
  const page = (under: ReturnType<typeof el> | null, active: ReturnType<typeof el> | null = body) => ({
    elementFromPoint: () => under,
    activeElement: active,
  });
  const at = { x: 500, y: 900 };

  it("lets go when the controls under a still pointer went away (a video followed by a photo)", () => {
    const held = { ...free, pointer: true };
    expect(holdAfterLayout(held, page(el(false)), at, topBar)).toEqual(free);
    expect(overlayHeld(holdAfterLayout(held, page(el(false)), at, topBar))).toBe(false);
  });
  it("lets go when the settings panel under the pointer closed", () => {
    expect(holdAfterLayout({ ...free, pointer: true }, page(null), at, null).pointer).toBe(false);
  });
  it("holds when controls came under a still pointer, and in the top bar's box", () => {
    expect(holdAfterLayout(free, page(el(true)), at, topBar).pointer).toBe(true);
    expect(holdAfterLayout(free, page(el(false)), { x: 300, y: 20 }, topBar).pointer).toBe(true);
  });
  it("does not hold for a pointer outside the viewer", () => {
    expect(holdAfterLayout({ ...free, pointer: true }, page(el(true)), null, topBar).pointer).toBe(false);
  });
  it("drops the hold of a select that was removed while in use, and of focus gone with it", () => {
    const using = { ...free, focus: true, menu: true };
    expect(holdAfterLayout(using, page(el(false)), at, topBar)).toEqual(free);
  });
  it("keeps the hold of a select still in use, and of a control still focused from the keyboard", () => {
    expect(holdAfterLayout({ ...free, menu: true }, page(el(false), el(true, "SELECT")), at, topBar).menu).toBe(true);
    expect(holdAfterLayout(free, page(el(false), el(true, "BUTTON", true)), at, topBar).focus).toBe(true);
  });
  it("keeps paused and movie as they were", () => {
    const s = { ...free, paused: true, movie: true };
    expect(holdAfterLayout(s, page(el(false)), at, topBar)).toEqual(s);
  });
});
