import { expect, it } from "vitest";
import { lineAt } from "./speech";

it("finds the line said at a time", () => {
  const lines = [
    { start: 1, end: 2, text: "a" },
    { start: 2, end: 4, text: "b" },
    { start: 10, end: 11, text: "c" },
  ];
  expect([0, 1, 1.9, 2, 5, 10.5, 11].map((t) => lineAt(lines, t))).toEqual([null, "a", "a", "b", null, "c", null]);
  expect(lineAt([], 1)).toBeNull();
});
