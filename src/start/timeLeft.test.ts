import { expect, it } from "vitest";
import { timeLeft } from "./timeLeft";

it("says what is left in hours and minutes", () => {
  expect(timeLeft(1800, 6120)).toBe("1 h 12 min left");
  expect(timeLeft(0, 7200)).toBe("2 h left");
  expect(timeLeft(6000, 6480)).toBe("8 min left");
  expect(timeLeft(100, 110)).toBe("1 min left");
});
