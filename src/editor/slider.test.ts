import { expect, test } from "vitest";
import { isPreset, sameAspectEitherWay } from "./EditPanel";
import { parseTyped, quantize } from "./Slider";

test("quantize clamps and rounds to the step grid without float noise", () => {
  expect(quantize(0.1 + 0.2, -45, 45, 0.1)).toBe(0.3);
  expect(quantize(57.6, -100, 100, 1)).toBe(58);
  expect(quantize(400, -100, 100, 1)).toBe(100);
  expect(quantize(-3.04, -45, 45, 0.1)).toBe(-3);
  expect(quantize(51, 50, 100, 5)).toBe(50);
});

test("parseTyped reads what people type", () => {
  expect(parseTyped("12")).toBe(12);
  expect(parseTyped("−12")).toBe(-12);
  expect(parseTyped("+3.5°")).toBe(3.5);
  expect(parseTyped("4,5")).toBe(4.5);
  expect(parseTyped("25 %")).toBe(25);
  expect(parseTyped("")).toBeNull();
  expect(parseTyped("abc")).toBeNull();
  expect(parseTyped("1-2")).toBeNull();
});

test("ratio chips stand for both orientations", () => {
  expect(sameAspectEitherWay({ type: "ratio", w: 4, h: 5 }, { type: "ratio", w: 5, h: 4 })).toBe(true);
  expect(sameAspectEitherWay({ type: "ratio", w: 4, h: 5 }, { type: "ratio", w: 4, h: 3 })).toBe(false);
  expect(sameAspectEitherWay({ type: "free" }, { type: "original" })).toBe(false);
  // After R, a 4:5 frame is 5:4: still a chip, so Custom stays closed.
  expect(isPreset({ type: "ratio", w: 5, h: 4 })).toBe(true);
  expect(isPreset({ type: "ratio", w: 9, h: 16 })).toBe(true);
  expect(isPreset({ type: "ratio", w: 7, h: 5 })).toBe(false);
});
