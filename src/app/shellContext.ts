// What the window shell (Shell.tsx) and a tab (App.tsx) know of each other.

import type { GridPrefs } from "../lib/api";
import type { LaunchTarget } from "../lib/types";
import type { usePlaces } from "../places/usePlaces";
import type { TabPatch } from "../tabs/tabsModel";
import type { Notify } from "./notifications";
import type { ShellScreen } from "./shellRules";
import type { Prefetched } from "./usePane";

/** What a tab opens first, when that is not simply its remembered folder. */
export interface TabBoot {
  /** It goes to the right pane (of a split tab). */
  right: boolean;
  /** Start-up has listed the folder already. */
  pre?: Prefetched;
  /** A file or folder opened from outside. */
  launch?: LaunchTarget;
  /** A folder start-up left to the web layer (a network share). */
  folder?: string;
  /** The folder start-up could not open: the start screen, with Retry. */
  failed?: { folder: string; error: unknown };
}

/** What every tab gets from the window. All functions are stable. */
export interface ShellContext {
  notify: Notify;
  dismiss(id: number): void;
  showMessage(text: string, error?: boolean): void;
  privateWindow: { enabled: boolean; toggle(): void };
  /** Hidden files and folders are listed (Ctrl+H). */
  showHidden: boolean;
  toggleHidden(): void;
  gridPrefs: GridPrefs;
  changeGridPrefs(patch: Partial<GridPrefs>): void;
  places: ReturnType<typeof usePlaces>;
  /** More than one tab is open (the palette offers "Next tab"). */
  manyTabs: boolean;
  /** The window is wide enough for two folders side by side (`SPLIT_MIN_WIDTH`). */
  canSplit: boolean;
  /** A file or folder opened from outside: goes to the tab that shows its folder, else the active one. */
  launch(target: LaunchTarget): void;
  /** What was opened from outside for tab `tab` before it was mounted (once). */
  takeLaunch(tab: number): { target: LaunchTarget; right: boolean } | null;
  /** The tab's screen changed (the strip hides under the viewer and the editors). */
  reportScreen(tab: number, screen: ShellScreen): void;
  /** What the tab shows changed: its folders, its split, its search. */
  report(tab: number, patch: TabPatch): void;
  /** The user navigated somewhere (a slow start-up is overtaken). */
  navigated(): void;
  /** `folder` in a new tab behind the active one. */
  openInNewTab(folder: string): void;
  newTab(): void;
  closeTab(tab: number): void;
  /** The tab closed last comes back (Ctrl+Shift+T); nothing when none was closed. */
  reopenTab(): void;
  /** A second tab on what `tab` shows. */
  duplicateTab(tab: number): void;
  cycleTab(by: 1 | -1): void;
}

/** What the window asks of a tab. */
export interface TabHandle {
  /** A file or folder opened from outside; held back while the editor or a file dialog is open. */
  requestLaunch(target: LaunchTarget): void;
  /** Opens it in this tab now, in the right pane when `right`. */
  launch(target: LaunchTarget, right: boolean): void;
  /** The folder files dragged in from Explorer go into, or null when the tab takes none now. */
  dropTarget(): string | null;
  /** A drop opens what was dropped instead (the viewer, the start screen). */
  canOpenDrop(): boolean;
  drop(paths: string[], target: string, move: boolean): void;
  /** Whether the tab keys (Ctrl+T, Ctrl+W, Ctrl+Tab) may act: not under the viewer or an editor. */
  tabKeysAllowed(): boolean;
}
