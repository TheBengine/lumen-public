import { describe, expect, it } from "vitest";
import { backMenu, historyAfter } from "./history";

describe("folder history", () => {
  it("push records the folder left and clears forward", () => {
    expect(historyAfter({ back: ["A"], forward: ["X"] }, { type: "push" }, "B")).toEqual({ back: ["A", "B"], forward: [] });
    expect(historyAfter({ back: [], forward: [] }, { type: "push" }, null)).toEqual({ back: [], forward: [] });
  });
  it("back one step moves the folder left to forward", () => {
    expect(historyAfter({ back: ["A", "B"], forward: [] }, { type: "back", steps: 1 }, "C")).toEqual({ back: ["A"], forward: ["C"] });
  });
  it("back several steps keeps the skipped folders on forward in order", () => {
    // A > B > C > D (open); jump to A. Forward then goes B, C, D.
    const h = historyAfter({ back: ["A", "B", "C"], forward: [] }, { type: "back", steps: 3 }, "D");
    expect(h).toEqual({ back: [], forward: ["D", "C", "B"] });
    const f1 = historyAfter(h, { type: "forward" }, "A");
    expect(f1).toEqual({ back: ["A"], forward: ["D", "C"] });
    expect(historyAfter(f1, { type: "forward" }, "B")).toEqual({ back: ["A", "B"], forward: ["D"] });
  });
  it("steps are clamped and empty lists stay", () => {
    expect(historyAfter({ back: ["A"], forward: [] }, { type: "back", steps: 9 }, "B")).toEqual({ back: [], forward: ["B"] });
    expect(historyAfter({ back: [], forward: [] }, { type: "back", steps: 1 }, "B")).toEqual({ back: [], forward: [] });
    expect(historyAfter({ back: ["A"], forward: [] }, { type: "forward" }, "B")).toEqual({ back: ["A"], forward: [] });
  });
  it("the back menu lists newest first with their distance", () => {
    expect(backMenu(["A", "B", "C"])).toEqual([
      { path: "C", steps: 1 },
      { path: "B", steps: 2 },
      { path: "A", steps: 3 },
    ]);
    expect(backMenu(Array.from({ length: 30 }, (_, i) => `F${i}`)).length).toBe(15);
  });
});
