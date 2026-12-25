// The real divider between two panes under React (in a minimal DOM).
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { Root } from "react-dom/client";
import { emit, findAll, installMiniDom } from "../test/miniDom";

const dom = installMiniDom();
const { default: PaneDivider } = await import("./PaneDivider");

let createRoot: typeof import("react-dom/client").createRoot;
let root: Root | null = null;
beforeAll(async () => {
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(() => {
  act(() => root?.unmount());
  root = null;
});

function mount(ratio = 0.5) {
  const on = { preview: vi.fn(), change: vi.fn() };
  root = createRoot(dom.container as unknown as HTMLElement);
  act(() => root!.render(<PaneDivider ratio={ratio} onPreview={on.preview} onChange={on.change} />));
  const el = findAll(dom.container, (e) => e.getAttribute("role") === "separator")[0];
  return { on, el };
}

describe("pane divider", () => {
  it("is a focusable separator that says where it is", () => {
    const { el } = mount(0.3);
    expect(el.getAttribute("aria-orientation")).toBe("vertical");
    expect(el.getAttribute("aria-valuenow")).toBe("30");
    expect(el.getAttribute("aria-valuemin")).toBe("20");
    expect(el.getAttribute("aria-valuemax")).toBe("80");
    expect(el.getAttribute("tabindex")).toBe("0");
  });

  it("moves with the arrow keys, within its limits", () => {
    const { on, el } = mount(0.5);
    act(() => void emit(el, "keydown", { key: "ArrowLeft" }));
    expect(on.change.mock.calls[0][0]).toBeCloseTo(0.48);
    act(() => void emit(el, "keydown", { key: "ArrowRight" }));
    expect(on.change.mock.calls[1][0]).toBeCloseTo(0.52);
    act(() => void emit(el, "keydown", { key: "ArrowUp" }));
    act(() => void emit(el, "keydown", { key: "ArrowLeft", ctrlKey: true }));
    expect(on.change).toHaveBeenCalledTimes(2);
  });

  it("stops at a fifth, and Home or a double-click makes equal halves", () => {
    const { on, el } = mount(0.2);
    act(() => void emit(el, "keydown", { key: "ArrowLeft" }));
    expect(on.change).toHaveBeenLastCalledWith(0.2);
    act(() => void emit(el, "keydown", { key: "Home" }));
    expect(on.change).toHaveBeenLastCalledWith(0.5);
    on.change.mockClear();
    act(() => void emit(el, "dblclick"));
    expect(on.change).toHaveBeenLastCalledWith(0.5);
  });
});
