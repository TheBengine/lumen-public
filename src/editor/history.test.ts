import { expect, test } from "vitest";
import { createHistory } from "./history";

test("history caps at 100 and redo clears on push", () => {
  const h = createHistory(0);
  for (let i = 1; i <= 150; i++) h.push(i);
  expect(h.current()).toBe(150);
  let undos = 0;
  while (h.undo() !== null) undos++;
  expect(undos).toBe(100); // limit = undo steps: the oldest 50 entries were dropped
  expect(h.current()).toBe(50);
  expect(h.canUndo()).toBe(false);
  expect(h.redo()).toBe(51);
  expect(h.canRedo()).toBe(true);
  h.push(999);
  expect(h.canRedo()).toBe(false);
  expect(h.redo()).toBeNull();
  expect(h.undo()).toBe(51);
});

test("custom limit and empty undo", () => {
  const h = createHistory("a", 2);
  expect(h.undo()).toBeNull();
  h.push("b");
  h.push("c");
  expect(h.undo()).toBe("b");
  expect(h.undo()).toBe("a");
  expect(h.undo()).toBeNull();
});

test("limit below 1 throws", () => {
  expect(() => createHistory(0, 0)).toThrow(RangeError);
  expect(() => createHistory(0, Number.NaN)).toThrow(RangeError);
});
