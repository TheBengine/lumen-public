import { describe, expect, it } from "vitest";
import { sidebarVisibility } from "./sidebarVisibility";

describe("sidebar visibility", () => {
  it("follows the remembered setting in a wide window", () => {
    expect(sidebarVisibility(true, false, false)).toEqual({ shown: true, overlay: false });
    expect(sidebarVisibility(false, false, true)).toEqual({ shown: false, overlay: false });
  });

  it("in a narrow window is shown only while opened there, over the grid", () => {
    // Remembered as open, but the window is too narrow: not shown, so the button is not pressed.
    expect(sidebarVisibility(true, true, false)).toEqual({ shown: false, overlay: true });
    expect(sidebarVisibility(false, true, true)).toEqual({ shown: true, overlay: true });
  });
});
