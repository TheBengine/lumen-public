import { describe, expect, it } from "vitest";
import { BOOT_VIEW, type StartupState, type TabSession } from "../lib/shellApi";
import type { OpenResult } from "../lib/types";
import { startupTabs } from "./startup";
import { activeTab, activeView, tabFolder } from "./tabsModel";

const saved = (left: string | null, more: object = {}) => ({ left, right: null, split: false, rightActive: false, ratio: 0.5, ...more });
const opened = (path: string) => ({ listing: { path, folders: [], files: [] }, fellBackFrom: null }) as unknown as OpenResult;
const answer = (more: Partial<StartupState> = {}) => ({
  launch: null,
  tabs: null as TabSession | null,
  open: null,
  view: null,
  meta: {},
  openError: null,
  failedFolder: null,
  pendingFolder: null,
  ...more,
});
const three: TabSession = { tabs: [saved("C:\\A"), saved("C:\\B"), saved("C:\\C")], active: 1 };

describe("the first start, or the start screen as start-up", () => {
  it("is one tab on the start screen", () => {
    const { tabs, boot, failed } = startupTabs(answer());
    expect(tabs.tabs).toHaveLength(1);
    expect(tabs.tabs[0].left).toBeNull();
    expect(boot).toBeNull();
    expect(failed).toBeNull();
  });

  it("shows the last folder in one tab when no tabs were remembered", () => {
    const { tabs, boot } = startupTabs(answer({ open: opened("C:\\Last") }));
    expect(tabs.tabs.map((t) => t.left)).toEqual(["C:\\Last"]);
    expect(activeView(tabs.tabs[0])).toBe(BOOT_VIEW);
    expect(boot?.pre?.res.listing.path).toBe("C:\\Last");
    expect(boot?.launch).toBeUndefined();
  });
});

describe("remembered tabs", () => {
  it("come back; the active one shows what Rust already listed", () => {
    const { tabs, boot } = startupTabs(answer({ tabs: three, open: opened("C:\\B") }));
    expect(tabs.tabs.map((t) => t.left)).toEqual(["C:\\A", "C:\\B", "C:\\C"]);
    expect(activeTab(tabs).left).toBe("C:\\B");
    expect(activeTab(tabs).views[0]).toBe(BOOT_VIEW);
    // The others list their folders in views of their own, when they are first shown.
    expect(tabs.tabs[0].views).not.toContain(BOOT_VIEW);
    expect(boot).toMatchObject({ right: false });
    expect(boot?.pre).toBeDefined();
  });

  it("the active pane of a split tab is the one that was listed", () => {
    const split: TabSession = { tabs: [saved("C:\\A", { right: "D:\\R", split: true, rightActive: true })], active: 0 };
    const { tabs, boot } = startupTabs(answer({ tabs: split, open: opened("D:\\R") }));
    expect(tabs.tabs[0].views[1]).toBe(BOOT_VIEW);
    expect(tabs.tabs[0].views[0]).not.toBe(BOOT_VIEW);
    expect(boot?.right).toBe(true);
    expect(tabFolder(tabs.tabs[0])).toBe("D:\\R");
  });

  it("a folder that is gone shows the nearest one that is there", () => {
    const { tabs } = startupTabs(answer({ tabs: three, open: opened("C:\\") }));
    expect(activeTab(tabs).left).toBe("C:\\");
  });

  it("a network folder is opened by the tab itself", () => {
    const net: TabSession = { tabs: [saved("Z:\\Share")], active: 0 };
    const { tabs, boot } = startupTabs(answer({ tabs: net, pendingFolder: "Z:\\Share" }));
    expect(boot).toEqual({ right: false, launch: undefined, folder: "Z:\\Share" });
    expect(tabs.tabs[0].views).not.toContain(BOOT_VIEW);
  });

  it("an active tab on the start screen stays there", () => {
    const start: TabSession = { tabs: [saved("C:\\A"), saved(null)], active: 1 };
    const { tabs, boot } = startupTabs(answer({ tabs: start }));
    expect(activeTab(tabs).left).toBeNull();
    expect(boot).toBeNull();
  });

  it("the active tab's folder cannot be opened: the start screen with Retry", () => {
    const { tabs, boot, failed } = startupTabs(answer({ tabs: three, openError: { kind: "io" } as never, failedFolder: "C:\\B" }));
    expect(activeTab(tabs).left).toBeNull();
    expect(boot).toEqual({ right: false, failed: { folder: "C:\\B", error: { kind: "io" } } });
    expect(failed).toBeNull();
    expect(tabs.tabs.map((t) => t.left)).toEqual(["C:\\A", null, "C:\\C"]);
  });

  it("ids continue above the tabs that were open while start-up was slow", () => {
    const { tabs } = startupTabs(answer({ tabs: three, open: opened("C:\\B") }), 2);
    expect(tabs.tabs.map((t) => t.id)).toEqual([2, 3, 4]);
    expect(tabs.nextId).toBe(5);
  });
});

describe("a file opened from outside at start", () => {
  const launch = { type: "file", folder: "C:\\C", file: "C:\\C\\a.jpg" } as const;

  it("goes to the tab that shows its folder", () => {
    const { tabs, boot } = startupTabs(answer({ tabs: three, launch, open: opened("C:\\C") }));
    expect(activeTab(tabs).id).toBe(3);
    expect(activeTab(tabs).views[0]).toBe(BOOT_VIEW);
    expect(boot?.launch).toEqual(launch);
    expect(tabs.tabs.map((t) => t.left)).toEqual(["C:\\A", "C:\\B", "C:\\C"]);
  });

  it("else to the active tab", () => {
    const other = { type: "folder", folder: "D:\\New" } as const;
    const { tabs, boot } = startupTabs(answer({ tabs: three, launch: other, open: opened("D:\\New") }));
    expect(activeTab(tabs).id).toBe(2);
    expect(tabs.tabs.map((t) => t.left)).toEqual(["C:\\A", "D:\\New", "C:\\C"]);
    expect(boot?.launch).toEqual(other);
  });

  it("that is not there leaves the tabs as they were", () => {
    const { tabs, boot, failed } = startupTabs(answer({ tabs: three, launch, openError: "gone" as never, failedFolder: "C:\\C" }));
    expect(tabs.tabs.map((t) => t.left)).toEqual(["C:\\A", "C:\\B", "C:\\C"]);
    expect(boot).toBeNull();
    expect(failed).toEqual({ folder: "C:\\C", error: "gone" });
  });
});
