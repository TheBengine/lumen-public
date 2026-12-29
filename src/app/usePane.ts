// One folder pane: the folder it shows, its Back and Forward history, its view (sort, filters,
// selection, scroll), its marks, and what it lists. A tab has one pane, or two side by side;
// every pane is its own folder view in Rust (`view`, src-tauri/src/views.rs), so two panes are
// open at the same time and neither disturbs the other's thumbnails or watcher.

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import {
  closeView,
  folderTags,
  getMeta,
  getViewState,
  onFolderChanged,
  onWatchFailed,
  openFolder,
  saveFolderSort,
  saveViewState,
  searchLibrary,
  suspendView,
  type ViewChange,
} from "../lib/api";
import type { GridHandle } from "../grid/Grid";
import { infoStore } from "../grid/infoStore";
import { imagesOnly } from "../grid/marks";
import { useDatesTaken } from "../grid/takenDates";
import { thumbStore } from "../grid/thumbStore";
import { useMarks } from "../grid/useMarks";
import { applyChange, filterItems, needsRescan, sortItems } from "../lib/listing";
import type { FileMeta, FolderListing, OpenResult, SearchQuery, TagCount, ViewState } from "../lib/types";
import { metaStore } from "../library/metaStore";
import { isSearchPath, queryLabel, queryOf, realFolder, searchListing, searchPath } from "../library/searchView";
import { backMenu, historyAfter, type NavStep } from "./history";
import { driveBit, driveChanged, driveWatch } from "../places/driveWatch";
import { errorText, isMediaError } from "./messages";
import type { Notify } from "./notifications";
import { childOf, isBelow, norm, parentOf, samePath } from "./paths";
import { shouldApplyRefresh, shouldStartRefresh } from "./refresh";
import { useEditedPaths } from "./useEditedPaths";

/** Tile edge a new folder (and Ctrl + 0) uses. */
export const DEFAULT_TILE = 170;

const SAVE_DEBOUNCE_MS = 300;

export const defaultViewState = (folder: string): ViewState => ({
  folder,
  scrollOffset: 0,
  selectedPath: null,
  sort: "name",
  sortDesc: false,
  filter: "all",
  thumbSize: DEFAULT_TILE,
  ratingFilter: "any",
  tagFilter: null,
});

export type OpenMode = "push" | "back" | "forward" | "replace" | "refresh";

/** What startup_state already fetched for the first folder. */
export interface Prefetched {
  res: OpenResult;
  view: ViewState | null;
  meta: Record<string, FileMeta>;
}

const subscribeMeta = (l: () => void) => metaStore.subscribe(l);

// --- what every pane of every tab shows: the shared stores keep exactly that ---

/** Per view: the real folder it shows, or the folders and files of its search view. */
const shown = new Map<string, { folder: string | null; files: ReadonlySet<string> | null }>();

function showFolder(view: string, listing: FolderListing) {
  if (isSearchPath(listing.path)) shown.set(view, { folder: null, files: new Set([...listing.folders, ...listing.files].map((f) => norm(f.path))) });
  else shown.set(view, { folder: listing.path, files: null });
}

/**
 * Thumbnail states, media info and ratings are kept for the files some pane shows (tabs in the
 * background included: their tiles must be complete the moment the tab returns) and dropped for
 * the rest.
 */
function pruneStores() {
  const tests = [...shown.values()].map((s) => (s.folder !== null ? childOf(s.folder) : (p: string) => !!s.files?.has(p)));
  const keep = (p: string) => tests.some((t) => t(p));
  thumbStore.prune(keep);
  infoStore.prune(keep);
  metaStore.prune(keep);
}

// --- the Rust side of a view: on screen, suspended (its tab is in the background) or closed ---

const onScreen = new Set<string>();
const mounted = new Set<string>();
/** The release of each view still on its way to Rust; a new listing of that view waits for it. */
const releasing = new Map<string, Promise<void>>();

function release(view: string, close: boolean) {
  const p = (close ? closeView(view) : suspendView(view)).then(
    () => undefined,
    (e) => console.error(close ? "close_view failed" : "suspend_view failed", view, e),
  );
  releasing.set(view, p);
  void p.finally(() => {
    if (releasing.get(view) === p) releasing.delete(view);
  });
}

/** Lists `path` in `view`, after a release of that view that is still under way (so it cannot land late and undo this). */
async function listFolder(view: string, path: string): Promise<OpenResult> {
  await releasing.get(view);
  return openFolder(view, path);
}

// --- folder events, routed to the pane whose view they name ---

const changeHandlers = new Map<string, (change: ViewChange) => void>();
const watchFailedHandlers = new Map<string, (folder: string) => void>();

/** Mount once, at app level: sends each watcher event to the pane it is about. */
export function usePaneEvents() {
  useEffect(() => {
    let live = true;
    const unlisten: Array<() => void> = [];
    const keep = (p: Promise<() => void>, what: string) =>
      p.then(
        (u) => (live ? unlisten.push(u) : u()),
        (e) => console.error(`${what} listener failed`, e),
      );
    keep(onFolderChanged((change) => changeHandlers.get(change.view)?.(change)), "folder-changed");
    keep(onWatchFailed((e) => watchFailedHandlers.get(e.view)?.(e.folder)), "folder-watch-failed");
    return () => {
      live = false;
      unlisten.forEach((u) => u());
    };
  }, []);
}

// --- saved views: a closing window saves the last change of every pane first ---

const flushers = new Set<() => Promise<void>>();

/** Saves every pane's pending view change now (the window is closing). */
export const flushAllViewStates = (): Promise<void> => Promise.all([...flushers].map((f) => f())).then(() => undefined);

export interface PaneOptions {
  /** This pane's folder view in Rust. */
  view: string;
  /** The pane is on screen: its tab is the active one (and, for the right pane, split). */
  live: boolean;
  /** The folder to list when the pane first comes on screen (a remembered tab, a new tab on a folder). */
  initialFolder: string | null;
  /** False: the caller opens the first folder itself (start-up has fetched it, or opens another one). */
  autoOpen: boolean;
  /** The pane's grid is what the user sees (the "edited" dots load then). */
  onGrid: boolean;
  notify: Notify;
  showMessage(text: string, error?: boolean): void;
  /** A navigation of the user's starts (a slow first open is overtaken). */
  onNavigate?(): void;
  /** A folder or a search was opened (not a refresh). */
  onOpened?(): void;
  /** Rust listed the pane's folder (a refresh included): its view is open there now. */
  onListed?(): void;
  /** A folder could not be opened and the pane has nothing to show. */
  onOpenFailed?(): void;
}

export type Pane = ReturnType<typeof usePane>;

export function usePane({ view, live, initialFolder, autoOpen, onGrid, notify, showMessage, onNavigate, onOpened, onListed, onOpenFailed }: PaneOptions) {
  const [listing, setListing] = useState<FolderListing | null>(null);
  const [viewState, setViewStateRaw] = useState<ViewState | null>(null);
  const [query, setQuery] = useState("");
  const [canBack, setCanBack] = useState(false);
  const [searchQuery, setSearchQuery] = useState<SearchQuery | null>(null);
  const searchQueryRef = useRef<SearchQuery | null>(null);
  /** The real folder to come back to: the one shown, the one behind a search view, or the one still to list. */
  const [home, setHome] = useState<string | null>(initialFolder);
  /**
   * The pane's folder when nothing of its path is there (its drive is unplugged, its share is
   * off): the pane says so instead of listing it, and lists it again when it is back.
   */
  const [away, setAway] = useState<string | null>(null);
  const awayRef = useRef<string | null>(null);

  const gridHandle = useRef<GridHandle>(null);
  const openSeq = useRef(0);
  const navInFlight = useRef(0); // seq of the latest user navigation still pending, else 0
  const history = useRef<string[]>([]);
  /** Folders left with Back, newest last (cleared by any other navigation). */
  const forward = useRef<string[]>([]);
  /** The folder each search started from: folders are looked for below it first. */
  const searchFrom = useRef(new Map<string, string | null>());
  /** How each search view was left (its sort, selection and scroll), for Back to it. */
  const searchViews = useRef(new Map<string, ViewState>());
  const listingRef = useRef<FolderListing | null>(null);
  const viewStateRef = useRef<ViewState | null>(null);
  const saveTimer = useRef<number | undefined>(undefined);
  const pendingSave = useRef<ViewState | null>(null);
  const callbacks = useRef({ onNavigate, onOpened, onListed, onOpenFailed });
  callbacks.current = { onNavigate, onOpened, onListed, onOpenFailed };

  // "Date taken": Rust reads the dates (once per file version); the list re-sorts when they arrive.
  // Placing a launched file must sort with the same dates as the grid and viewer.
  const taken = useDatesTaken(listing, viewState?.sort === "taken", showMessage);

  // --- view state persistence (debounced) ---
  const flushRef = useRef<() => Promise<void>>(() => Promise.resolve());
  const flushViewState = useCallback((): Promise<void> => {
    window.clearTimeout(saveTimer.current);
    const s = pendingSave.current;
    pendingSave.current = null;
    if (!s || isSearchPath(s.folder)) return Promise.resolve(); // a search view's settings live only while it is open
    return saveViewState(s).then(
      () => undefined,
      (e) => {
        console.error("save_view_state failed", e);
        notify({
          text: errorText(e, "save view settings"),
          kind: "error",
          key: "view-save",
          action: {
            label: "Retry",
            run: () => {
              pendingSave.current ??= s;
              void flushRef.current();
            },
          },
        });
      },
    );
  }, [notify]);
  flushRef.current = flushViewState;
  useEffect(() => {
    const flush = () => flushRef.current();
    flushers.add(flush);
    return () => {
      flushers.delete(flush);
      void flush();
    };
  }, []);

  const setViewState = useCallback(
    (patch: Partial<ViewState>) => {
      const cur = viewStateRef.current;
      if (!cur) return;
      const next = { ...cur, ...patch };
      // The sort is the user's choice for this folder: saved on its own, so a view saved for
      // another reason (another tab on the folder) or forgotten does not lose it.
      if ((next.sort !== cur.sort || next.sortDesc !== cur.sortDesc) && !isSearchPath(next.folder)) {
        saveFolderSort(next.folder, next.sort, next.sortDesc).catch((e) => {
          console.error("save_folder_sort failed", e);
          showMessage(errorText(e, "remember the sort order"), true);
        });
      }
      viewStateRef.current = next;
      setViewStateRaw(next);
      pendingSave.current = next;
      window.clearTimeout(saveTimer.current);
      saveTimer.current = window.setTimeout(() => void flushViewState(), SAVE_DEBOUNCE_MS);
    },
    [flushViewState, showMessage],
  );

  // --- file metadata (ratings, rejects, tags) ---
  /** Puts `found` (rows of files that have meta) into the store for `paths`; absent paths are cleared. */
  const fillMeta = useCallback((paths: string[], found: Record<string, FileMeta>, token: number) => {
    const byKey = new Map(Object.entries(found).map(([k, v]) => [norm(k), v]));
    const full: Record<string, FileMeta> = {};
    for (const p of paths) full[p] = byKey.get(norm(p)) ?? { stars: 0, rejected: false, tags: [] };
    metaStore.setMany(full, token);
  }, []);
  const loadMetaRef = useRef<(folder: string, paths: string[]) => Promise<void>>(() => Promise.resolve());
  /** Loads meta for `paths`; absent paths are cleared. Dropped when the folder is no longer current. */
  const loadMeta = useCallback(
    async (folder: string, paths: string[]) => {
      if (paths.length === 0) return;
      try {
        const token = metaStore.beginLoad();
        const res = await getMeta(paths);
        const cur = listingRef.current;
        if (!cur || !samePath(cur.path, folder)) return;
        fillMeta(paths, res, token);
      } catch (e) {
        console.error("get_meta failed", e);
        notify({
          text: errorText(e, "load ratings"),
          kind: "error",
          key: "meta",
          action: { label: "Retry", run: () => void loadMetaRef.current(folder, paths) },
        });
      }
    },
    [notify, fillMeta],
  );
  loadMetaRef.current = loadMeta;

  /** Back and Forward after the pane goes from the view on screen to `path`. */
  const recordStep = useCallback((path: string, step: NavStep) => {
    const prev = listingRef.current?.path ?? null;
    // One search after another is the same place, refined.
    const refined = step.type === "push" && isSearchPath(prev) && isSearchPath(path);
    const leaving = prev !== null && !samePath(prev, path) && !refined ? prev : null;
    if (prev !== null && isSearchPath(prev) && viewStateRef.current) searchViews.current.set(prev, viewStateRef.current);
    const h = historyAfter({ back: history.current, forward: forward.current }, step, leaving);
    history.current = h.back;
    forward.current = h.forward;
    setCanBack(h.back.length > 0);
  }, []);

  // --- opening folders ---
  const openRef = useRef<(path: string, mode: OpenMode, then?: (l: FolderListing, vs: ViewState) => void) => Promise<void>>(() =>
    Promise.resolve(),
  );
  /** Only the latest call's result is applied; older ones are discarded. `pre` skips the fetches. */
  const openTo = useCallback(
    async (path: string, mode: OpenMode, then?: (l: FolderListing, vs: ViewState) => void, backSteps = 1, pre?: Prefetched) => {
      let isRefresh = mode === "refresh";
      // A refresh never supersedes a user navigation: it keeps the current seq and is dropped if one starts.
      if (isRefresh && !shouldStartRefresh(navInFlight.current !== 0)) return;
      const seq = isRefresh ? openSeq.current : ++openSeq.current;
      if (!isRefresh) {
        navInFlight.current = seq;
        callbacks.current.onNavigate?.(); // a slow first open is overtaken
      }
      void flushViewState();
      try {
        const res = pre ? pre.res : await listFolder(view, path);
        if (seq !== openSeq.current) return;
        callbacks.current.onListed?.();
        if (
          isRefresh &&
          !shouldApplyRefresh({
            startSeq: seq,
            currentSeq: openSeq.current,
            currentPath: listingRef.current?.path ?? null,
            refreshedPath: res.listing.path,
          })
        ) {
          // The folder is gone (deleted, renamed, its drive unplugged) and Rust listed the nearest
          // one that is there, which is now this view's folder: show that one. Any other mismatch
          // is a refresh that came too late.
          if (!res.fellBackFrom || !listingRef.current || isSearchPath(listingRef.current.path)) return;
          isRefresh = false;
        }
        const l = res.listing;
        let vs = viewStateRef.current;
        if (isRefresh && vs && samePath(vs.folder, l.path)) {
          // Same folder, subfolders changed: keep view state and query.
        } else {
          let saved: ViewState | null = null;
          if (pre) saved = pre.view;
          else {
            try {
              saved = await getViewState(l.path);
            } catch (e) {
              console.error("get_view_state failed", e);
              showMessage(errorText(e, "load view settings"), true);
            }
          }
          if (seq !== openSeq.current) return;
          vs = saved ?? defaultViewState(l.path);
          // Coming out of a folder: its tile (or the one on the way to it) is the one last open.
          const from = listingRef.current?.path;
          const out = from && !isSearchPath(from) ? l.folders.find((f) => samePath(f.path, from) || isBelow(from, f.path)) : undefined;
          if (out) vs = { ...vs, selectedPath: out.path };
          setQuery("");
        }
        const prev = listingRef.current;
        const step: NavStep =
          mode === "push" ? { type: "push" } : mode === "back" ? { type: "back", steps: backSteps } : mode === "forward" ? { type: "forward" } : { type: "stay" };
        recordStep(l.path, step);
        showFolder(view, l);
        if (!prev || !samePath(prev.path, l.path)) pruneStores();
        listingRef.current = l;
        viewStateRef.current = vs;
        setListing(l);
        setViewStateRaw(vs);
        setHome(l.path);
        if (awayRef.current) {
          awayRef.current = null;
          setAway(null);
        }
        const paths = l.files.map((f) => f.path);
        let metaLoad: Promise<void>;
        if (pre) {
          fillMeta(paths, pre.meta, metaStore.beginLoad());
          metaLoad = Promise.resolve();
        } else {
          metaLoad = loadMeta(l.path, paths);
        }
        // A launched file is placed in the sorted/filtered list, so its meta must be there first. An
        // open viewer meanwhile gets the new folder without an openId and shows nothing until `then`.
        if (then && vs && (vs.sort === "rating" || vs.ratingFilter !== "any" || vs.tagFilter)) {
          await metaLoad;
          if (seq !== openSeq.current) return;
        }
        if (!isRefresh) callbacks.current.onOpened?.(); // a refresh (subfolders changed, e.g. a first save) keeps the screen
        if (res.fellBackFrom) showMessage(`Folder not found, opened ${l.path}`);
        if (vs) then?.(l, vs);
      } catch (e) {
        if (seq !== openSeq.current) return;
        // Rust lists the nearest folder above one that is gone, so "not found" here means nothing
        // of the path is there: its drive or share is away. The pane keeps the folder and says so
        // (no error to dismiss); `recheckAway` lists it again when the drive is back. A launched
        // file (`then`) and a navigation away from a folder that is there fail as before.
        const cur = listingRef.current;
        const gone = isMediaError(e) && e.kind === "NotFound" && !then;
        if (gone && (cur ? !isSearchPath(cur.path) && samePath(cur.path, path) : mode !== "refresh")) {
          const l: FolderListing = { path: cur?.path ?? path, folders: [], files: [] };
          listingRef.current = l;
          setListing(l);
          if (!viewStateRef.current) {
            const vs = defaultViewState(l.path);
            viewStateRef.current = vs;
            setViewStateRaw(vs);
          }
          setHome(l.path);
          awayRef.current = l.path;
          setAway(l.path);
          // The pane has something to show now (its first folder, as a folder that is away).
          if (!cur) callbacks.current.onOpened?.();
          return;
        }
        console.error("open_folder failed", path, e);
        notify({
          text: errorText(e, "open the folder", { folder: true }),
          kind: "error",
          key: "open",
          action: { label: "Retry", run: () => void openRef.current(path, mode === "refresh" ? "refresh" : "push", then) },
        });
        // Nothing to show yet (the first folder failed): the start screen.
        if (!listingRef.current) {
          setHome(null);
          callbacks.current.onOpenFailed?.();
        }
      } finally {
        if (mode !== "refresh" && navInFlight.current === seq) navInFlight.current = 0;
      }
    },
    [view, flushViewState, showMessage, notify, loadMeta, fillMeta, recordStep],
  );
  openRef.current = openTo;

  /** Lists the folder that is away again (its saved view comes with it when it is back). */
  const recheckAway = useCallback(() => {
    const a = awayRef.current;
    if (a) void openRef.current(a, "replace");
  }, []);
  // A drive that comes or goes: a pane on it lists its folder again (and finds it gone, or back).
  // A share has no drive letter to watch, so a folder that is away is also asked for again when
  // the window comes to the front.
  useEffect(() => {
    if (!live) return;
    const unwatch = driveWatch.subscribe((now, before) => {
      const l = listingRef.current;
      if (!l || isSearchPath(l.path)) return;
      const a = awayRef.current;
      if (a) {
        if (driveBit(a) === 0 || driveChanged(a, now, before)) recheckAway();
      } else if (driveChanged(l.path, now, before)) void openRef.current(l.path, "refresh");
    });
    window.addEventListener("focus", recheckAway);
    return () => {
      unwatch();
      window.removeEventListener("focus", recheckAway);
    };
  }, [live, recheckAway]);

  /** Drops a navigation that is still under way (Cancel on a slow first open). */
  const cancelOpen = useCallback(() => {
    openSeq.current++;
    navInFlight.current = 0;
  }, []);
  /** A number that changes with every navigation, so a caller can tell whether the user moved on. */
  const navSeq = useCallback(() => openSeq.current, []);

  // --- library search view ---
  /**
   * Shows the hits of `q` as a search view. "rerun" refreshes the open search (after a file batch);
   * "back" and "forward" return to one, as it was left.
   */
  const openSearch = useCallback(
    async (q: SearchQuery, mode: "push" | "back" | "forward" | "rerun" = "push", backSteps = 1) => {
      const rerun = mode === "rerun";
      const seq = ++openSeq.current;
      void flushViewState();
      try {
        const cur = listingRef.current?.path ?? null;
        const path = searchPath(q);
        const from = mode !== "push" ? searchFrom.current.get(path) : cur !== null && isSearchPath(cur) ? searchFrom.current.get(cur) : cur;
        const res = await searchLibrary(q, from ?? null);
        if (seq !== openSeq.current) return;
        const l = searchListing(q, res.folders, res.files);
        searchFrom.current.set(path, from ?? null);
        const keep = rerun && viewStateRef.current && samePath(viewStateRef.current.folder, l.path);
        const returned = mode === "back" || mode === "forward" ? searchViews.current.get(l.path) : undefined;
        const vs = keep ? viewStateRef.current! : (returned ?? { ...defaultViewState(l.path), sort: "modified" as const, sortDesc: true });
        if (!rerun) recordStep(l.path, mode === "back" ? { type: "back", steps: backSteps } : { type: mode });
        showFolder(view, l);
        // A re-run keeps the thumbnails and ratings it already has (no flicker after a file batch).
        if (!rerun) pruneStores();
        listingRef.current = l;
        viewStateRef.current = vs;
        searchQueryRef.current = q;
        setSearchQuery(q);
        setListing(l);
        setViewStateRaw(vs);
        if (!rerun) setQuery("");
        void loadMeta(l.path, l.files.map((f) => f.path));
        if (!rerun) callbacks.current.onOpened?.();
        if (mode !== "push") return;
        if (res.capped) showMessage("Showing the newest 5 000 matches.");
        else if (res.foldersCut) showMessage("Not every folder was looked through. Open a folder closer to the one you want and search again to find more.");
        else if (res.files.length === 0 && res.folders.length === 0) showMessage("No folders, and no rated, tagged or edited files match.");
      } catch (e) {
        if (seq !== openSeq.current) return;
        console.error("search_library failed", e);
        showMessage(errorText(e, "search the library"), true);
      }
    },
    [view, flushViewState, loadMeta, showMessage, recordStep],
  );

  /** Goes to a place in the history: a folder, or a search (which runs again). */
  const goTo = useCallback(
    (path: string, mode: "back" | "forward", steps = 1) => {
      if (isSearchPath(path)) void openSearch(queryOf(path), mode, steps);
      else void openTo(path, mode, undefined, steps);
    },
    [openTo, openSearch],
  );
  const goBack = useCallback(() => {
    const prev = history.current[history.current.length - 1];
    if (prev) goTo(prev, "back");
  }, [goTo]);
  /** The Back button's menu: `steps` folders back at once. */
  const goBackTo = useCallback(
    (steps: number) => {
      const target = history.current[history.current.length - steps];
      if (target) goTo(target, "back", steps);
    },
    [goTo],
  );

  const goForward = useCallback(() => {
    const next = forward.current[forward.current.length - 1];
    if (next) goTo(next, "forward");
  }, [goTo]);

  const goUp = useCallback(() => {
    const l = listingRef.current;
    if (l && isSearchPath(l.path)) return goBack();
    const parent = l && parentOf(l.path);
    if (parent) void openTo(parent, "push");
  }, [openTo, goBack]);

  /** F5: the folder (or search) again, keeping the screen, the view and the search text. */
  const refresh = useCallback(() => {
    const l = listingRef.current;
    if (!l) return;
    const q = searchQueryRef.current;
    if (isSearchPath(l.path)) {
      if (q) void openSearch(q, "rerun");
    } else void openTo(l.path, "refresh");
  }, [openTo, openSearch]);

  // --- on screen, in the background, closed ---
  const firstFolder = useRef(autoOpen ? initialFolder : null);
  useEffect(() => {
    if (!live) return;
    onScreen.add(view);
    const l = listingRef.current;
    if (l) {
      // Back from the background: its folder is listed again (the watcher was off meanwhile). The
      // listing it had shows at once.
      if (!isSearchPath(l.path)) void openRef.current(l.path, "refresh");
    } else {
      const first = firstFolder.current;
      firstFolder.current = null;
      if (first !== null) void openRef.current(first, "replace");
    }
    return () => {
      onScreen.delete(view);
      // After this render pass: a pane that is on screen again by then (React's development
      // double mount) was never away.
      queueMicrotask(() => {
        if (!onScreen.has(view) && mounted.has(view)) release(view, false);
      });
    };
  }, [live, view]);
  useEffect(() => {
    mounted.add(view);
    return () => {
      mounted.delete(view);
      queueMicrotask(() => {
        if (mounted.has(view)) return;
        release(view, true);
        shown.delete(view);
        pruneStores();
      });
    };
  }, [view]);

  // --- watcher events of this pane's folder ---
  useEffect(() => {
    changeHandlers.set(view, (change) => {
      const l = listingRef.current;
      // The watcher follows the folder, not a search view; a change of a folder the pane has left is late.
      if (!l || isSearchPath(l.path) || !samePath(l.path, change.folder)) return;
      const changed = [...change.added, ...change.modified].map((e) => e.path);
      // New versions of these files: their thumbnails and info are made again (tiles keep the
      // old picture until then).
      thumbStore.invalidate(changed);
      infoStore.invalidate(changed);
      const next = applyChange(l, change);
      listingRef.current = next;
      setListing(next);
      if (needsRescan(change)) void openTo(l.path, "refresh");
      void loadMeta(l.path, changed);
    });
    watchFailedHandlers.set(view, (folder) => {
      const l = listingRef.current;
      if (l && samePath(l.path, folder)) showMessage("Live updates are off for this folder. Press F5 to refresh.", true);
    });
    return () => {
      changeHandlers.delete(view);
      watchFailedHandlers.delete(view);
    };
  }, [view, openTo, loadMeta, showMessage]);

  // The grid reports its offset late (debounced, and on unmount), so ignore reports for a folder that is no longer current.
  const onScrollOffset = useCallback(
    (folder: string, scrollOffset: number) => {
      const cur = viewStateRef.current;
      if (cur && samePath(cur.folder, folder)) setViewState({ scrollOffset });
    },
    [setViewState],
  );
  const onSelectPath = useCallback((selectedPath: string) => setViewState({ selectedPath }), [setViewState]);

  // The tag filter lists the tags of the open folder's files (Rust counts them); asked again after
  // Lumen adds or removes a tag (the filter appears with the folder's first tag) and when the list
  // is opened, so changes made elsewhere show up too.
  const [folderTagList, setFolderTagList] = useState<TagCount[]>([]);
  const loadFolderTags = useCallback(() => {
    const folder = realFolder(listingRef.current?.path);
    if (!folder) return setFolderTagList([]);
    folderTags(folder).then(
      (list) => {
        if (samePath(listingRef.current?.path ?? "", folder)) setFolderTagList(list);
      },
      (e) => console.error("folder_tags failed", e),
    );
  }, []);
  useEffect(loadFolderTags, [listing?.path, loadFolderTags]);

  // What the grid and the viewer render from.
  // Meta only affects the list when sorting by rating or filtering on it; otherwise a rating change
  // must not re-sort (the snapshot stays 0).
  // Sorting and filtering are separate steps: typing in the name search filters the sorted
  // list again but never re-sorts it. Meta only matters to the sort when sorting by rating.
  const sortMeta = useSyncExternalStore(subscribeMeta, () => (viewState?.sort === "rating" ? metaStore.version() : 0));
  const sortTaken = viewState?.sort === "taken" ? taken.version : 0;
  const filterMeta = useSyncExternalStore(subscribeMeta, () =>
    (viewState?.ratingFilter ?? "any") !== "any" || viewState?.tagFilter ? metaStore.version() : 0,
  );
  const sorted = useMemo(
    () => (listing && viewState ? sortItems(listing, viewState.sort, viewState.sortDesc, metaStore.get, taken.get) : null),
    // Only what sortItems reads: selection and scroll reports must not re-sort the list.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [listing, viewState?.sort, viewState?.sortDesc, sortMeta, sortTaken],
  );
  const filtered = useMemo(
    () =>
      sorted && viewState
        ? filterItems(sorted, { filter: viewState.filter, query, ratingFilter: viewState.ratingFilter, tagFilter: viewState.tagFilter }, metaStore.get)
        : { folders: [], files: [], bytes: 0 },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [sorted, viewState?.filter, viewState?.ratingFilter, viewState?.tagFilter, query, filterMeta],
  );
  const items = useMemo(() => ({ folders: filtered.folders, files: filtered.files }), [filtered]);
  const itemsRef = useRef(items);
  itemsRef.current = items;

  const markControls = useMarks(listing?.path ?? null, items);
  const { markMode, marks } = markControls;
  const { editedPaths, refreshEdited } = useEditedPaths(listing, live && onGrid, showMessage);
  // One pass per change of the marks or the list (not per render, e.g. per arrow key).
  const { markedVisible, markedFolders, markedBytes } = useMemo(() => {
    if (!markMode) return { markedVisible: [] as string[], markedFolders: 0, markedBytes: 0 };
    const out = items.folders.filter((f) => marks.set.has(f.path)).map((f) => f.path);
    const folders = out.length;
    let bytes = 0;
    for (const f of items.files) {
      if (marks.set.has(f.path)) {
        out.push(f.path);
        bytes += f.size;
      }
    }
    return { markedVisible: out, markedFolders: folders, markedBytes: bytes };
  }, [markMode, marks, items]);
  const markedImages = useMemo(() => imagesOnly(markedVisible, items.files), [markedVisible, items.files]);

  const searchLabel = listing && isSearchPath(listing.path) && searchQuery ? queryLabel(searchQuery) : null;
  const getBackMenu = useCallback(() => backMenu(history.current), []);

  return {
    view,
    listing,
    listingRef,
    viewState,
    viewStateRef,
    setViewState,
    query,
    setQuery,
    canBack,
    canUp: !!listing && !isSearchPath(listing.path) && parentOf(listing.path) !== null,
    searchQuery,
    searchQueryRef,
    searchLabel,
    /** The real folder shown, or null in a search view and before the first folder. */
    folder: realFolder(listing?.path),
    /** The real folder to come back to (also behind a search view, and before the first listing). */
    home: realFolder(home),
    /** The pane's folder when it is away (see `away` above), else null. */
    away,
    recheckAway,
    openTo,
    openSearch,
    cancelOpen,
    navSeq,
    goBack,
    goBackTo,
    goForward,
    goUp,
    refresh,
    backMenu: getBackMenu,
    taken,
    sorted,
    filtered,
    items,
    itemsRef,
    markControls,
    markedVisible,
    markedFolders,
    markedBytes,
    markedImages,
    editedPaths,
    refreshEdited,
    folderTagList,
    loadFolderTags,
    onScrollOffset,
    onSelectPath,
    gridHandle,
  };
}
