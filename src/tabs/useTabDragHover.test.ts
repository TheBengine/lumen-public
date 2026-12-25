import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: () => Promise.resolve(() => {}) }) }));
const { hoverTracker, tabAt, TAB_HOVER_MS } = await import("./useTabDragHover");

const rects = [
  { id: 1, left: 10, top: 4, right: 110, bottom: 32 },
  { id: 2, left: 112, top: 4, right: 212, bottom: 32 },
];

describe("files held over a tab", () => {
  it("finds the tab under the pointer", () => {
    expect(tabAt(50, 10, rects)).toBe(1);
    expect(tabAt(150, 10, rects)).toBe(2);
    expect(tabAt(111, 10, rects)).toBeNull();
    expect(tabAt(50, 60, rects)).toBeNull();
  });

  it("bring it up after 0.6 s, once", () => {
    const stay = vi.fn();
    const t = hoverTracker(stay);
    t.at(2, 1000);
    t.at(2, 1000 + TAB_HOVER_MS - 1);
    expect(stay).not.toHaveBeenCalled();
    t.at(2, 1000 + TAB_HOVER_MS);
    t.at(2, 1000 + TAB_HOVER_MS + 500);
    expect(stay.mock.calls).toEqual([[2]]);
  });

  it("start over on another tab, and stop when the drag leaves", () => {
    const stay = vi.fn();
    const t = hoverTracker(stay);
    t.at(1, 0);
    t.at(2, 500); // moved on before the time was up
    t.at(2, 700);
    expect(stay).not.toHaveBeenCalled();
    t.at(null, 800); // off the tabs
    t.at(null, 5000);
    expect(stay).not.toHaveBeenCalled();
    t.at(1, 5000);
    t.at(1, 5600);
    expect(stay.mock.calls).toEqual([[1]]);
    // Back on the same tab after leaving it: counted again.
    t.at(null, 5700);
    t.at(1, 5800);
    t.at(1, 6400);
    expect(stay).toHaveBeenCalledTimes(2);
  });
});
