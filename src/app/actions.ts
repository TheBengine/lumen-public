import type { DateSplit, SortKey } from "../lib/types";
import type { ShellScreen } from "./shellRules";

/** What the command palette knows about the app right now; decides which actions it offers. */
export interface ActionContext {
  screen: ShellScreen;
  /** A real folder is open (not a search view). */
  inFolder: boolean;
  hasItems: boolean;
  canBack: boolean;
  canUp: boolean;
  markMode: boolean;
  showHidden: boolean;
  privateWindow: boolean;
  /** More than one tab is open. */
  manyTabs: boolean;
  /** The tab is split in two panes. */
  split: boolean;
  /** Both panes are on screen (the window is wide enough). */
  twoPanes: boolean;
  /** The window is wide enough for two panes. */
  canSplit: boolean;
  /** "Photos on map" is turned on in Settings. */
  photoMap: boolean;
}

export interface AppAction {
  id: string;
  /** May depend on the context ("Show hidden files" / "Hide hidden files"). */
  title(ctx: ActionContext): string;
  /** The shortcut as the overview writes it, e.g. "Ctrl+Shift+F". */
  keys?: string;
  group: "Folder" | "View" | "Files" | "Tabs" | "App";
  when(ctx: ActionContext): boolean;
  run(): void;
}

export interface ActionHandlers {
  openFolder(): void;
  typePath(): void;
  back(): void;
  up(): void;
  refresh(): void;
  searchNames(): void;
  searchLibrary(): void;
  findDuplicates(): void;
  photoMap(): void;
  toggleHidden(): void;
  togglePrivate(): void;
  markAll(): void;
  toggleMarkMode(): void;
  paste(): void;
  undo(): void;
  redo(): void;
  sortBy(sort: SortKey): void;
  toggleSortOrder(): void;
  /** Date headings in folders sorted by a date. */
  splitDates(split: DateSplit): void;
  settings(): void;
  shortcuts(): void;
  setDefault(): void;
  logFolder(): void;
  revealFolder(): void;
  copyFolderPath(): void;
  newTab(): void;
  closeTab(): void;
  reopenTab(): void;
  duplicateTab(): void;
  nextTab(): void;
  previousTab(): void;
  toggleSplit(): void;
  switchPane(): void;
  copyToOtherPane(): void;
  moveToOtherPane(): void;
}

const onGrid = (c: ActionContext) => c.screen === "grid";
const browsing = (c: ActionContext) => c.screen === "grid" || c.screen === "viewer";
const always = () => true;
/** Tabs change in the grid and on the start screen, not under the viewer or an editor. */
const tabs = (c: ActionContext) => c.screen === "grid" || c.screen === "start";

const SORTS: [SortKey, string][] = [
  ["name", "name"],
  ["modified", "date modified"],
  ["taken", "date taken"],
  ["size", "size"],
  ["type", "type"],
  ["rating", "rating"],
];

/** Every action Lumen has, one list for the command palette (Ctrl+K). */
export function buildActions(h: ActionHandlers): AppAction[] {
  const a = (
    id: string,
    title: string | ((c: ActionContext) => string),
    group: AppAction["group"],
    when: (c: ActionContext) => boolean,
    run: () => void,
    keys?: string,
  ): AppAction => ({ id, title: typeof title === "string" ? () => title : title, group, when, run, keys });
  return [
    a("open-folder", "Open folder…", "Folder", always, h.openFolder),
    a("type-path", "Type a folder path", "Folder", onGrid, h.typePath, "Ctrl+L"),
    a("back", "Back", "Folder", (c) => onGrid(c) && c.canBack, h.back, "Alt+←"),
    a("up", "Up one folder", "Folder", (c) => onGrid(c) && c.canUp, h.up, "Backspace"),
    a("refresh", "Refresh", "Folder", browsing, h.refresh, "F5"),
    a("reveal-folder", "Show this folder in Explorer", "Folder", (c) => browsing(c) && c.inFolder, h.revealFolder),
    a("copy-folder-path", "Copy this folder's path", "Folder", (c) => browsing(c) && c.inFolder, h.copyFolderPath),
    a("search-names", "Search names in this folder", "Folder", onGrid, h.searchNames, "Ctrl+F"),
    a("search-library", "Search the library…", "Folder", (c) => browsing(c), h.searchLibrary, "Ctrl+Shift+F"),
    a("find-duplicates", "Find duplicates…", "Folder", (c) => browsing(c) && c.inFolder, h.findDuplicates),
    a("photo-map", "Photos on map…", "Folder", (c) => browsing(c) && c.inFolder && c.photoMap, h.photoMap),
    a("toggle-hidden", (c) => (c.showHidden ? "Hide hidden files" : "Show hidden files"), "View", always, h.toggleHidden, "Ctrl+H"),
    ...SORTS.map(([key, label]) => a(`sort-${key}`, `Sort by ${label}`, "View", onGrid, () => h.sortBy(key))),
    a("sort-order", "Reverse the sort order", "View", onGrid, h.toggleSortOrder),
    a("split-dates-day", "Split by date: by day", "View", onGrid, () => h.splitDates("day")),
    a("split-dates-month", "Split by date: by month", "View", onGrid, () => h.splitDates("month")),
    a("split-dates-off", "Split by date: off", "View", onGrid, () => h.splitDates("off")),
    a("split", (c) => (c.split ? "Close the second pane" : "Two folders side by side"), "View", (c) => onGrid(c) && (c.split || (c.canSplit && c.inFolder)), h.toggleSplit, "F3"),
    a("switch-pane", "Go to the other pane", "View", (c) => onGrid(c) && c.twoPanes, h.switchPane, "F6"),
    a("mark-mode", (c) => (c.markMode ? "Stop marking" : "Mark images to edit"), "Files", onGrid, h.toggleMarkMode, "E"),
    a("mark-all", "Select all", "Files", (c) => onGrid(c) && c.hasItems, h.markAll, "Ctrl+A"),
    a("paste", "Paste files here", "Files", (c) => browsing(c) && c.inFolder, h.paste, "Ctrl+V"),
    a("copy-to-other-pane", "Copy to the other pane", "Files", (c) => onGrid(c) && c.twoPanes, h.copyToOtherPane, "Shift+C"),
    a("move-to-other-pane", "Move to the other pane", "Files", (c) => onGrid(c) && c.twoPanes, h.moveToOtherPane, "Shift+M"),
    a("undo", "Undo the last file change", "Files", browsing, h.undo, "Ctrl+Z"),
    a("redo", "Redo", "Files", browsing, h.redo, "Ctrl+Y"),
    a("new-tab", "New tab", "Tabs", tabs, h.newTab, "Ctrl+T"),
    a("close-tab", "Close tab", "Tabs", tabs, h.closeTab, "Ctrl+W"),
    a("reopen-tab", "Reopen closed tab", "Tabs", tabs, h.reopenTab, "Ctrl+Shift+T"),
    a("duplicate-tab", "Duplicate tab", "Tabs", (c) => tabs(c) && c.inFolder, h.duplicateTab),
    a("next-tab", "Next tab", "Tabs", (c) => tabs(c) && c.manyTabs, h.nextTab, "Ctrl+Tab"),
    a("previous-tab", "Previous tab", "Tabs", (c) => tabs(c) && c.manyTabs, h.previousTab, "Ctrl+Shift+Tab"),
    a("private", (c) => (c.privateWindow ? "Turn private mode off" : "Turn private mode on"), "App", always, h.togglePrivate, "Ctrl+Shift+P"),
    a("settings", "Settings", "App", always, h.settings, "Ctrl+,"),
    a("shortcuts", "Keyboard shortcuts", "App", always, h.shortcuts, "?"),
    a("set-default", "Set Lumen as default app…", "App", always, h.setDefault),
    a("log-folder", "Open the log folder", "App", always, h.logFolder),
  ];
}

/**
 * How well `query` matches `text`: null when its letters are not all there in order. Higher is
 * better: a prefix or whole-word hit beats scattered letters, and shorter texts win ties.
 */
export function matchScore(query: string, text: string): number | null {
  const q = query.trim().toLowerCase();
  if (!q) return 0;
  const t = text.toLowerCase();
  let from = 0;
  let prev = -2;
  let score = 0;
  for (const ch of q) {
    const i = t.indexOf(ch, from);
    if (i < 0) return null;
    score += i === prev + 1 ? 3 : 1;
    if (i === 0 || /[\s\\/._-]/.test(t[i - 1])) score += 2;
    prev = i;
    from = i + 1;
  }
  if (t.startsWith(q)) score += 10;
  else if (t.includes(q)) score += 5;
  return score - t.length / 1000;
}

/** Whether the typed text is a folder path to go to ("C:\...", "\\server\share", "%USERPROFILE%"). */
export function looksLikePath(q: string): boolean {
  const s = q.trim();
  return /^[a-zA-Z]:[\\/]/.test(s) || s.startsWith("\\\\") || /^%[^%]+%/.test(s);
}
