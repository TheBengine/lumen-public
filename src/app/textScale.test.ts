import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
const { applyTextScale, effectiveTextScale, MAX_TEXT_SCALE } = await import("./textScale");

describe("text scale", () => {
  it("follows Windows up to the controls' limit", () => {
    expect(effectiveTextScale(1)).toBe(1);
    expect(effectiveTextScale(1.25)).toBe(1.25);
    expect(effectiveTextScale(2.25)).toBe(MAX_TEXT_SCALE);
    expect(effectiveTextScale(0.5)).toBe(1);
    expect(effectiveTextScale(Number.NaN)).toBe(1);
  });

  it("sets the root variable the CSS reads", () => {
    const set: Record<string, string> = {};
    applyTextScale(1.25, { style: { setProperty: (k, v) => (set[k] = v) } });
    expect(set["--text-scale"]).toBe("1.25");
  });
});
