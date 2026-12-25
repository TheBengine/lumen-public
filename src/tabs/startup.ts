// What the window opens with (pure; tested): the remembered tabs, and what the tab on screen
// shows first, from startup_state's one answer.

import type { TabBoot } from "../app/shellContext";
import { startupPlan } from "../app/shellRules";
import type { StartupState } from "../lib/shellApi";
import { activateTab, activeTab, initialTabs, patchTab, tabShowing, withBootView, type Tabs } from "./tabsModel";

type Answer = Pick<StartupState, "launch" | "tabs" | "open" | "view" | "meta" | "openError" | "failedFolder" | "pendingFolder">;

export interface StartupTabs {
  tabs: Tabs;
  /** What the active tab opens first; null: its remembered folders, or the start screen. */
  boot: TabBoot | null;
  /** A folder opened from outside that could not be opened (the tabs are as they were). */
  failed: { folder: string; error: unknown } | null;
}

/**
 * A file or folder opened from outside goes to the tab that already shows its folder, else to the
 * active tab; without one, the active tab shows what it showed. Rust has opened that folder in
 * the boot view already (or left it to the web layer: a network share), so the pane it belongs to
 * takes that view.
 */
export function startupTabs(s: Answer, firstId = 1): StartupTabs {
  const plan = startupPlan(s, false);
  const first = s.open?.listing.path ?? s.pendingFolder ?? null;
  // No tabs remembered (the first start with tabs, or "start screen" as start-up): the folder
  // Rust opens, if any, is the one tab.
  const session = s.tabs ?? (first !== null ? { tabs: [{ left: first, right: null, split: false, rightActive: false, ratio: 0.5 }], active: 0 } : null);
  let tabs = initialTabs(session, firstId);
  const active = activeTab(tabs);
  let target = { id: active.id, right: active.split && active.rightActive };
  if (s.launch) target = tabShowing(tabs, s.launch.folder) ?? target;
  const launch = s.launch ?? undefined;
  const side = (folder: string | null) => (target.right ? { right: folder, rightActive: true } : { left: folder, rightActive: false });

  if (plan.kind === "prefetched" && s.open) {
    tabs = activateTab(tabs, target.id);
    tabs = withBootView(patchTab(tabs, target.id, side(s.open.listing.path)), target.id, target.right);
    return { tabs, boot: { right: target.right, launch, pre: { res: s.open, view: s.view, meta: s.meta } }, failed: null };
  }
  if (plan.kind === "open") {
    tabs = activateTab(tabs, target.id);
    tabs = patchTab(tabs, target.id, side(plan.folder));
    return { tabs, boot: { right: target.right, launch, folder: plan.folder }, failed: null };
  }
  if (plan.kind !== "start" || plan.failed === null) return { tabs, boot: null, failed: null };
  const failed = { folder: plan.failed, error: s.openError };
  // What was opened from outside is not there: the tabs come back as they were.
  if (s.launch) return { tabs, boot: null, failed };
  // The active tab's own folder is gone: its second pane closes, its only pane is the start
  // screen with Retry.
  if (target.right) return { tabs: patchTab(tabs, target.id, { split: false, rightActive: false, right: null }), boot: null, failed };
  return { tabs: patchTab(tabs, target.id, { left: null, split: false, rightActive: false }), boot: { right: false, failed }, failed: null };
}
