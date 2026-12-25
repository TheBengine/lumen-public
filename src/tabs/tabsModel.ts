// The window's tabs (pure; tested). A tab is its own browsing context: one folder pane, or two
// side by side, each with its own folder view in Rust (src-tauri/src/views.rs).

import { norm, samePath } from "../app/paths";
import { baseName } from "../app/shellRules";
import { BOOT_VIEW, type SavedTab, type TabSession } from "../lib/shellApi";

/** The divider of a split tab stays between these shares of the width (tab_session.rs). */
export const MIN_RATIO = 0.2;
export const MAX_RATIO = 0.8;
/** One press of an arrow key on the divider. */
export const RATIO_STEP = 0.02;
/**
 * The narrowest window (CSS px) that shows two panes. With the sidebar open (180 px at this
 * width) each pane then still shows two columns of default-size tiles. Narrower, a split tab
 * shows its active pane alone and shows both again when the window is wide enough.
 */
export const SPLIT_MIN_WIDTH = 960;
/** What a tab on the start screen is called. */
export const START_LABEL = "Start";

export interface Tab {
  id: number;
  /** The Rust view ids of the left and the right pane. */
  views: readonly [string, string];
  /** The folder the left (or only) pane shows; null is the start screen. */
  left: string | null;
  /** The right pane's folder; kept while the tab is not split, so splitting again returns to it. */
  right: string | null;
  split: boolean;
  /** The right pane is the active one (only while split). */
  rightActive: boolean;
  /** The left pane's share of the width while split. */
  ratio: number;
  /** The label of the library search the active pane shows, else null. */
  search: string | null;
}

export interface Tabs {
  tabs: Tab[];
  /** Id of the active tab. */
  active: number;
  nextId: number;
}

/** What a tab reports about itself as it changes (folders, split, search). */
export type TabPatch = Partial<Pick<Tab, "left" | "right" | "split" | "rightActive" | "ratio" | "search">>;

export const clampRatio = (r: number) => (Number.isFinite(r) ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, r)) : 0.5);

/** The left pane's share when the divider is at `x`, in a row of panes that starts at `left` and is `width` wide. */
export const ratioAt = (x: number, left: number, width: number) => (width > 0 ? clampRatio((x - left) / width) : 0.5);

const viewsFor = (id: number): readonly [string, string] => [`t${id}l`, `t${id}r`];

function makeTab(id: number, saved?: Partial<SavedTab>): Tab {
  const left = saved?.left ?? null;
  const right = saved?.right ?? null;
  const split = !!saved?.split && left !== null && right !== null;
  return {
    id,
    views: viewsFor(id),
    left,
    right,
    split,
    rightActive: split && !!saved?.rightActive,
    ratio: clampRatio(saved?.ratio ?? 0.5),
    search: null,
  };
}

/**
 * The tabs a window starts with: the remembered ones, else one tab on the start screen. Ids start
 * at `firstId` (above those of tabs that were open before, so none is used twice).
 */
export function initialTabs(session: TabSession | null, firstId = 1): Tabs {
  const saved = session && session.tabs.length > 0 ? session.tabs : [{ left: null }];
  const tabs = saved.map((s, i) => makeTab(firstId + i, s));
  const at = Math.min(Math.max(session?.active ?? 0, 0), tabs.length - 1);
  return { tabs, active: tabs[at].id, nextId: firstId + tabs.length };
}

export const activeTab = (t: Tabs): Tab => t.tabs.find((x) => x.id === t.active) ?? t.tabs[0];

/** The folder of the tab's active pane (what its label names and what a drop on it goes into). */
export const tabFolder = (tab: Tab): string | null => (tab.split && tab.rightActive ? tab.right : tab.left);

/** The view id of the tab's active pane. */
export const activeView = (tab: Tab): string => tab.views[tab.split && tab.rightActive ? 1 : 0];

/** A folder's name on a tab (a drive root reads "C:"). */
const folderLabel = (folder: string) => baseName(folder) || folder;

/**
 * The tab's name on the strip: its folder, a search, or the start screen. A split tab names both
 * folders, left first, so two tabs that share one folder can be told apart.
 */
export function tabLabel(tab: Tab): string {
  if (tab.search) return `Search: ${tab.search}`;
  if (tab.split && tab.left && tab.right && !samePath(tab.left, tab.right)) return `${folderLabel(tab.left)} | ${folderLabel(tab.right)}`;
  const folder = tabFolder(tab);
  return folder ? folderLabel(folder) : START_LABEL;
}

/** The tab's tooltip: the full path (both, left first, when split). */
export function tabTooltip(tab: Tab): string {
  if (tab.split && tab.left && tab.right) return `${tab.left}  |  ${tab.right}`;
  return tabFolder(tab) ?? (tab.search ? `Search: ${tab.search}` : "Start screen");
}

/**
 * A new tab on `folder` (null: the start screen). Ctrl+T adds it at the end and shows it; a tab
 * opened from a folder (`background`) goes right after the active one and stays behind.
 */
export function addTab(t: Tabs, folder: string | null, background = false): Tabs {
  const tab = makeTab(t.nextId, { left: folder });
  const tabs = [...t.tabs];
  if (background) tabs.splice(t.tabs.findIndex((x) => x.id === t.active) + 1, 0, tab);
  else tabs.push(tab);
  return { tabs, active: background ? t.active : tab.id, nextId: t.nextId + 1 };
}

/**
 * Without tab `id`. Closing the active tab shows the one to its right, else the one to its left.
 * Null when it was the last tab: the window closes, as in Explorer and Chrome.
 */
export function closeTab(t: Tabs, id: number): Tabs | null {
  const at = t.tabs.findIndex((x) => x.id === id);
  if (at < 0) return t;
  if (t.tabs.length === 1) return null;
  const tabs = t.tabs.filter((x) => x.id !== id);
  const active = t.active === id ? tabs[Math.min(at, tabs.length - 1)].id : t.active;
  return { ...t, tabs, active };
}

/** How many closed tabs Ctrl+Shift+T can bring back. */
export const CLOSED_TABS_KEPT = 10;

/** What a tab is remembered as (for the next start, and for bringing a closed tab back). */
export const savedOf = (x: Tab): SavedTab => ({
  left: x.left,
  right: x.right,
  split: x.split && x.left !== null && x.right !== null,
  rightActive: x.split && x.rightActive,
  ratio: x.ratio,
});

/** A closed tab back at the end of the strip, shown (Ctrl+Shift+T). */
export function reopenTab(t: Tabs, saved: SavedTab): Tabs {
  const tab = makeTab(t.nextId, saved);
  return { tabs: [...t.tabs, tab], active: tab.id, nextId: t.nextId + 1 };
}

/** A second tab on what tab `id` shows (both folders and the split), right after it and shown. */
export function duplicateTab(t: Tabs, id: number): Tabs {
  const at = t.tabs.findIndex((x) => x.id === id);
  if (at < 0) return t;
  const tab = makeTab(t.nextId, savedOf(t.tabs[at]));
  const tabs = [...t.tabs];
  tabs.splice(at + 1, 0, tab);
  return { tabs, active: tab.id, nextId: t.nextId + 1 };
}

export function activateTab(t: Tabs, id: number): Tabs {
  return t.active === id || !t.tabs.some((x) => x.id === id) ? t : { ...t, active: id };
}

/** Ctrl+Tab (`by` 1) and Ctrl+Shift+Tab (-1): the next or previous tab, around the ends. */
export function cycleTab(t: Tabs, by: 1 | -1): Tabs {
  const n = t.tabs.length;
  const at = t.tabs.findIndex((x) => x.id === t.active);
  return activateTab(t, t.tabs[(at + by + n) % n].id);
}

/** Tab `id` moved to position `to` (dragged along the strip). */
export function moveTab(t: Tabs, id: number, to: number): Tabs {
  const from = t.tabs.findIndex((x) => x.id === id);
  const target = Math.min(Math.max(to, 0), t.tabs.length - 1);
  if (from < 0 || from === target) return t;
  const tabs = [...t.tabs];
  const [tab] = tabs.splice(from, 1);
  tabs.splice(target, 0, tab);
  return { ...t, tabs };
}

/**
 * Where a tab dragged along the strip goes: the pointer at `x` has passed the middles (`mids`, in
 * strip order) of that many of the other tabs.
 */
export function indexAt(x: number, mids: readonly number[]): number {
  return mids.filter((m) => m < x).length;
}

/** `patch` applied to tab `id`; the same object when nothing changes (no re-render, no save). */
export function patchTab(t: Tabs, id: number, patch: TabPatch): Tabs {
  const at = t.tabs.findIndex((x) => x.id === id);
  if (at < 0) return t;
  const cur = t.tabs[at];
  const next = { ...cur, ...patch };
  if (patch.ratio !== undefined) next.ratio = clampRatio(patch.ratio);
  const keys = Object.keys(patch) as (keyof TabPatch)[];
  if (keys.every((k) => cur[k] === next[k])) return t;
  const tabs = [...t.tabs];
  tabs[at] = next;
  return { ...t, tabs };
}

/** The pane `right` of tab `id` shows what start-up already opened: it takes the boot view's id. */
export function withBootView(t: Tabs, id: number, right: boolean): Tabs {
  return {
    ...t,
    tabs: t.tabs.map((x) => (x.id === id ? { ...x, views: right ? [x.views[0], BOOT_VIEW] : [BOOT_VIEW, x.views[1]] } : x)),
  };
}

/**
 * The tab (and pane) that already shows `folder`, for a file or folder opened from outside: the
 * active tab first, then the others in order; within a tab its active pane first.
 */
export function tabShowing(t: Tabs, folder: string): { id: number; right: boolean } | null {
  const hit = (tab: Tab): { id: number; right: boolean } | null => {
    const left = tab.left !== null && samePath(tab.left, folder);
    const right = tab.split && tab.right !== null && samePath(tab.right, folder);
    if (!left && !right) return null;
    return { id: tab.id, right: right && (tab.rightActive || !left) };
  };
  const active = activeTab(t);
  return hit(active) ?? t.tabs.filter((x) => x.id !== active.id).reduce<{ id: number; right: boolean } | null>((found, x) => found ?? hit(x), null);
}

/** What is remembered for the next start. */
export function toSession(t: Tabs): TabSession {
  return {
    tabs: t.tabs.map(savedOf),
    active: Math.max(0, t.tabs.findIndex((x) => x.id === t.active)),
  };
}

/** Every folder some tab shows (normalised): what the thumbnail and rating stores keep. */
export function openFolders(t: Tabs): string[] {
  const out = new Set<string>();
  for (const x of t.tabs) {
    if (x.left) out.add(norm(x.left));
    if (x.right) out.add(norm(x.right));
  }
  return [...out];
}
