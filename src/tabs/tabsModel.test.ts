import { describe, expect, it } from "vitest";
import { columnsFor, GAP, tileSize } from "../app/layout";
import { DEFAULT_TILE } from "../app/usePane";
import { BOOT_VIEW } from "../lib/shellApi";
import {
  activateTab,
  activeView,
  addTab,
  closeTab,
  cycleTab,
  indexAt,
  initialTabs,
  moveTab,
  openFolders,
  patchTab,
  ratioAt,
  SPLIT_MIN_WIDTH,
  tabFolder,
  tabLabel,
  tabShowing,
  tabTooltip,
  toSession,
  withBootView,
  type Tabs,
} from "./tabsModel";

const saved = (left: string | null, more: object = {}) => ({ left, right: null, split: false, rightActive: false, ratio: 0.5, ...more });
const three = (): Tabs => initialTabs({ tabs: [saved("C:\\A"), saved("C:\\B"), saved("C:\\C")], active: 1 });
const ids = (t: Tabs) => t.tabs.map((x) => x.id);

describe("starting", () => {
  it("without remembered tabs there is one tab on the start screen", () => {
    const t = initialTabs(null);
    expect(t.tabs).toHaveLength(1);
    expect(t.active).toBe(t.tabs[0].id);
    expect(tabLabel(t.tabs[0])).toBe("Start");
    expect(tabTooltip(t.tabs[0])).toBe("Start screen");
    expect(initialTabs({ tabs: [], active: 0 }).tabs).toHaveLength(1);
  });

  it("the remembered tabs come back with the same one active", () => {
    const t = three();
    expect(t.tabs.map((x) => x.left)).toEqual(["C:\\A", "C:\\B", "C:\\C"]);
    expect(t.active).toBe(t.tabs[1].id);
    expect(initialTabs({ tabs: [saved("C:\\A")], active: 7 }).active).toBe(1);
    // Every pane has its own view id.
    expect(new Set(t.tabs.flatMap((x) => x.views)).size).toBe(6);
  });

  it("a split without a second folder is not a split", () => {
    const t = initialTabs({ tabs: [saved("C:\\A", { split: true, rightActive: true, ratio: 9 })], active: 0 });
    expect(t.tabs[0]).toMatchObject({ split: false, rightActive: false, ratio: 0.8 });
  });

  it("the pane start-up opened takes the boot view", () => {
    const t = initialTabs({ tabs: [saved("C:\\A"), saved("C:\\B", { right: "D:\\R", split: true, rightActive: true })], active: 1 });
    const booted = withBootView(t, t.active, true);
    expect(activeView(booted.tabs[1])).toBe(BOOT_VIEW);
    expect(booted.tabs[1].views[0]).toBe(t.tabs[1].views[0]);
    expect(booted.tabs[0].views).toEqual(t.tabs[0].views);
  });
});

describe("labels", () => {
  it("name both folders of a split tab, left first", () => {
    const [tab] = initialTabs({ tabs: [saved("C:\\Photos\\Ferie", { right: "D:\\", split: true })], active: 0 }).tabs;
    expect(tabLabel(tab)).toBe("Ferie | D:");
    expect(tabTooltip(tab)).toBe("C:\\Photos\\Ferie  |  D:\\");
    const right = { ...tab, rightActive: true };
    expect(tabFolder(right)).toBe("D:\\");
    expect(tabLabel(right)).toBe("Ferie | D:");
    expect(tabLabel({ ...tab, split: false })).toBe("Ferie");
    expect(tabLabel({ ...tab, right: "c:\\photos\\ferie" })).toBe("Ferie");
    expect(tabLabel({ ...tab, search: "beach" })).toBe("Search: beach");
    expect(tabTooltip({ ...tab, split: false })).toBe("C:\\Photos\\Ferie");
  });
});

describe("opening and closing", () => {
  it("Ctrl+T adds a tab at the end and shows it", () => {
    const t = addTab(three(), null);
    expect(ids(t)).toEqual([1, 2, 3, 4]);
    expect(t.active).toBe(4);
    expect(t.tabs[3].left).toBeNull();
    expect(addTab(t, null).tabs[4].id).toBe(5);
  });

  it("a folder opened in a new tab goes after the active one and stays behind", () => {
    const t = addTab(three(), "D:\\New", true);
    expect(ids(t)).toEqual([1, 2, 4, 3]);
    expect(t.active).toBe(2);
    expect(t.tabs[2].left).toBe("D:\\New");
  });

  it("closing the active tab shows its right neighbour, else the left one", () => {
    expect(closeTab(three(), 2)).toMatchObject({ active: 3 });
    const last = activateTab(three(), 3);
    expect(closeTab(last, 3)).toMatchObject({ active: 2 });
    // A tab in the background closes without a switch.
    const t = closeTab(three(), 1)!;
    expect(ids(t)).toEqual([2, 3]);
    expect(t.active).toBe(2);
    expect(closeTab(three(), 99)).toEqual(three());
  });

  it("closing the last tab closes the window", () => {
    expect(closeTab(initialTabs(null), 1)).toBeNull();
  });

  it("ids are never reused", () => {
    const t = addTab(closeTab(addTab(three(), null), 4)!, null);
    expect(ids(t)).toEqual([1, 2, 3, 5]);
  });
});

describe("switching and moving", () => {
  it("Ctrl+Tab goes round the ends", () => {
    let t = three();
    t = cycleTab(t, 1);
    expect(t.active).toBe(3);
    t = cycleTab(t, 1);
    expect(t.active).toBe(1);
    expect(cycleTab(t, -1).active).toBe(3);
    const one = initialTabs(null);
    expect(cycleTab(one, 1)).toBe(one);
  });

  it("a dragged tab takes its new place and stays active or not", () => {
    const t = moveTab(three(), 1, 2);
    expect(ids(t)).toEqual([2, 3, 1]);
    expect(t.active).toBe(2);
    expect(ids(moveTab(t, 1, -5))).toEqual([1, 2, 3]);
    expect(ids(moveTab(t, 3, 99))).toEqual([2, 1, 3]);
    const same = three();
    expect(moveTab(same, 2, 1)).toBe(same);
    expect(moveTab(same, 9, 0)).toBe(same);
  });
});

describe("dragging a tab along the strip", () => {
  it("puts it after the tabs whose middle the pointer has passed", () => {
    // The other tabs' middles; the dragged one is not among them.
    const mids = [60, 180, 300];
    expect(indexAt(10, mids)).toBe(0);
    expect(indexAt(61, mids)).toBe(1);
    expect(indexAt(200, mids)).toBe(2);
    expect(indexAt(999, mids)).toBe(3);
    expect(indexAt(5, [])).toBe(0);
  });
});

describe("the divider of a split tab", () => {
  it("follows the pointer between a fifth and four fifths", () => {
    expect(ratioAt(500, 100, 800)).toBe(0.5);
    expect(ratioAt(340, 100, 800)).toBeCloseTo(0.3);
    expect(ratioAt(0, 100, 800)).toBe(0.2);
    expect(ratioAt(5000, 100, 800)).toBe(0.8);
    expect(ratioAt(500, 100, 0)).toBe(0.5);
  });

  it("is there only where each half still shows two columns of default tiles", () => {
    // The sidebar at its narrowest (180 px), the 8 px divider, a 17 px scrollbar per pane.
    const pane = (SPLIT_MIN_WIDTH - 180 - 8) / 2 - 17;
    expect(columnsFor(pane - 2 * GAP, tileSize(DEFAULT_TILE))).toBeGreaterThanOrEqual(2);
    // The user's portrait monitor (a window about 1,040 px wide) can split.
    expect(SPLIT_MIN_WIDTH).toBeLessThanOrEqual(1040);
  });
});

describe("what a tab reports", () => {
  it("changes only when something changed", () => {
    const t = three();
    expect(patchTab(t, 2, { left: "C:\\B", split: false })).toBe(t);
    const next = patchTab(t, 2, { left: "C:\\B\\sub" });
    expect(next).not.toBe(t);
    expect(next.tabs[1].left).toBe("C:\\B\\sub");
    expect(next.tabs[0]).toBe(t.tabs[0]);
    expect(patchTab(t, 2, { ratio: 0.05 }).tabs[1].ratio).toBe(0.2);
    expect(patchTab(t, 42, { left: null })).toBe(t);
  });

  it("is what the next start gets", () => {
    let t = three();
    t = patchTab(t, 3, { right: "D:\\R", split: true, rightActive: true, ratio: 0.3 });
    t = patchTab(t, 1, { split: true }); // no right folder yet: not remembered as split
    expect(toSession(t)).toEqual({
      tabs: [saved("C:\\A"), saved("C:\\B"), saved("C:\\C", { right: "D:\\R", split: true, rightActive: true, ratio: 0.3 })],
      active: 1,
    });
    expect(initialTabs(toSession(t)).tabs.map((x) => [x.left, x.right, x.split])).toEqual(t.tabs.map((x) => [x.left, x.right, x.id === 3]));
    expect(openFolders(t).sort()).toEqual(["c:\\a", "c:\\b", "c:\\c", "d:\\r"]);
  });
});

describe("a file or folder opened from outside", () => {
  it("goes to the tab that already shows its folder, the active one first", () => {
    let t = initialTabs({ tabs: [saved("C:\\A"), saved("C:\\B"), saved("C:\\A")], active: 2 });
    expect(tabShowing(t, "c:\\a\\")).toEqual({ id: 3, right: false });
    t = activateTab(t, 2);
    expect(tabShowing(t, "C:\\A")).toEqual({ id: 1, right: false });
    expect(tabShowing(t, "C:\\Elsewhere")).toBeNull();
  });

  it("finds the folder in either pane of a split tab", () => {
    const split = initialTabs({ tabs: [saved("C:\\A", { right: "D:\\R", split: true })], active: 0 });
    expect(tabShowing(split, "D:\\R")).toEqual({ id: 1, right: true });
    expect(tabShowing(split, "C:\\A")).toEqual({ id: 1, right: false });
    // Both panes show it: the active one.
    const both = patchTab(split, 1, { right: "C:\\A", rightActive: true });
    expect(tabShowing(both, "C:\\A")).toEqual({ id: 1, right: true });
    // The right folder of a tab that is not split is not on screen.
    const closed = patchTab(split, 1, { split: false });
    expect(tabShowing(closed, "D:\\R")).toBeNull();
  });
});
