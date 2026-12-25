import { describe, expect, it } from "vitest";
import { overText } from "./useExplorerDrop";

describe("Explorer drop overlay text", () => {
  it("names the effect and the folder under the pointer", () => {
    expect(overText({ effect: "move", folder: null })).toBe("Move here");
    expect(overText({ effect: "copy", folder: "D:/Pics/Ferie" })).toBe("Copy to Ferie");
    expect(overText({ effect: "open", folder: null })).toBe("Open");
  });
});
