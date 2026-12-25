import { describe, expect, it } from "vitest";
import { acceptSuggestion, moveHighlight, wantsCompletion } from "./addressModel";

describe("address bar", () => {
  it("accepting a folder lists its subfolders next", () => {
    expect(acceptSuggestion("C:\\Users")).toBe("C:\\Users\\");
    expect(acceptSuggestion("D:\\")).toBe("D:\\");
  });
  it("arrow keys walk the list and wrap through the typed text", () => {
    expect(moveHighlight(-1, 1, 3)).toBe(0);
    expect(moveHighlight(2, 1, 3)).toBe(-1);
    expect(moveHighlight(-1, -1, 3)).toBe(2);
    expect(moveHighlight(0, -1, 3)).toBe(-1);
    expect(moveHighlight(-1, 1, 0)).toBe(-1);
  });
  it("asks for completions only when something is typed", () => {
    expect(wantsCompletion("  ")).toBe(false);
    expect(wantsCompletion('""')).toBe(false);
    expect(wantsCompletion("C")).toBe(true);
  });
});
