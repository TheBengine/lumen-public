// One tab: a browsing context of its own (one folder pane, or two side by side), with its
// screens (start, grid, viewer, editors), file actions and dialogs. `Shell.tsx` owns the window:
// the tab strip, start-up, closing, and what every tab shares (notes, settings, places). Tabs in
// the background stay mounted (their state lives on) but render nothing and listen to nothing.
import ShortcutHelp from "./ShortcutHelp";
import { isHelpKey } from "./shortcuts";
import { tileSize, zoomTile } from "./layout";
import { lazy, memo, Suspense, useCallback, useEffect, useImperativeHandle, useRef, useState, type Ref } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { dragOut, focusView, openDefaultApps, pickFolder, resolveLocation } from "../lib/api";
import { openLogFolder } from "../lib/shellApi";
import { metaStore } from "../library/metaStore";
import TagPopover from "../library/TagPopover";
import { isSearchPath, realFolder } from "../library/searchView";
import ConflictDialog from "../fileops/ConflictDialog";
import ContextMenu, { BlankMenu } from "../fileops/ContextMenu";
import FileJobs from "../fileops/FileJobs";
import NewFolderDialog from "../fileops/NewFolderDialog";
import FileHistory from "../fileops/FileHistory";
import QuickStrip from "../fileops/QuickStrip";
import type { MenuAt, MenuItem } from "../fileops/Menu";
import MoveMenu from "../fileops/MoveMenu";
import QuickFolders from "../fileops/QuickFolders";
import { TOAST_MS } from "../fileops/Toast";
import type { DateSplit, Entry, LaunchTarget, SortKey } from "../lib/types";
import StartScreen from "../start/StartScreen";
import Viewer from "../viewer/Viewer";
import type { ViewerHandle } from "../viewer/Viewer";
import TopBar from "../topbar/TopBar";
import { placeLaunchedFile } from "./launch";
import { targetSet } from "./fileKeys";
import { errorText } from "./messages";
import { imageMenuItems } from "../viewer/imageMenu";
import { parentOf, samePath } from "./paths";
import { baseName, historyKeyIgnored, launchBlock, launchWaitText, windowTitle } from "./shellRules";
import { useFileActions, vetEditPaths } from "./useFileActions";
import { useGlobalShortcuts } from "./useGlobalShortcuts";
import SettingsDialog from "./SettingsDialog";
import CommandPalette from "./CommandPalette";
import { buildActions, type ActionContext } from "./actions";
import ConfirmRecycle from "../fileops/ConfirmRecycle";
import { beginOwnDrag } from "../fileops/useExplorerDrop";
import { dropEffect } from "../fileops/dragTargets";
import { useTileDrag } from "../fileops/useTileDrag";
import Sidebar from "../places/Sidebar";
import { isPinned } from "../places/placesModel";
import { useSidebarVisibility } from "../places/sidebarVisibility";
import { browseKeyAction } from "./browseKeys";
import { isDateSort } from "../grid/dateSections";
import { statusText } from "../grid/status";
import PaneView from "./PaneView";
import PaneDivider from "./PaneDivider";
import { paneKeyAction, paneKeyIgnored } from "./paneKeys";
import { DEFAULT_TILE, usePane, type Pane, type Prefetched } from "./usePane";
import type { ShellContext, TabBoot, TabHandle } from "./shellContext";
import type { Tab } from "../tabs/tabsModel";

// Loaded on first use: most sessions only browse, so the editors and big dialogs stay out of the
// start-up bundle.
const Editor = lazy(() => import("../editor/Editor"));
const VideoEditor = lazy(() => import("../editor/VideoEditor"));
const AudioEditor = lazy(() => import("../audio/AudioEditor"));
const PhotoMap = lazy(() => import("../map/PhotoMap"));
const DuplicatesDialog = lazy(() => import("../library/DuplicatesDialog"));
const LibrarySearch = lazy(() => import("../library/LibrarySearch"));
const RenameMany = lazy(() => import("../fileops/RenameMany"));

/** "booting": nothing decided yet (only the background shows, so the start screen never flashes). */
export type Screen = "booting" | "start" | "grid" | "viewer" | "editor";

/** A first folder slower than this shows the start screen with "Opening …" and Cancel. */
const SLOW_OPEN_MS = 400;

const SORT_LABELS: { value: SortKey; label: string }[] = [
  { value: "name", label: "Name" },
  { value: "modified", label: "Date modified" },
  { value: "taken", label: "Date taken" },
  { value: "size", label: "Size" },
  { value: "type", label: "Type" },
  { value: "rating", label: "Rating" },
];

const DATE_SPLITS: { value: DateSplit; label: string }[] = [
  { value: "off", label: "Off" },
  { value: "day", label: "By day" },
  { value: "month", label: "By month" },
];

interface TabViewProps {
  tab: Tab;
  /** The tab on screen. In the background a tab keeps its state but renders and listens to nothing. */
  active: boolean;
  /** What start-up (or a launch into a tab that was never shown) hands this tab to open first. */
  boot: TabBoot | null;
  shell: ShellContext;
  handleRef: Ref<TabHandle>;
}

function TabView({ tab, active, boot, shell, handleRef }: TabViewProps) {
  const { notify, dismiss, showMessage } = shell;
  const activeRef = useRef(active);
  activeRef.current = active;
  // A tab with a folder to list shows only the background until it is listed.
  const [screen, setScreen] = useState<Screen>(boot || (tab.split && tab.rightActive ? tab.right : tab.left) !== null ? "booting" : "start");
  const screenRef = useRef(screen);
  screenRef.current = screen;
  const [viewerIndex, setViewerIndex] = useState(0);
  /** Bumped by every "show this file" (Explorer, grid, back from the editor): an open viewer then moves to it. */
  const [viewerOpenId, setViewerOpenId] = useState(0);
  const openViewerAt = useCallback((index: number) => {
    setViewerIndex(index);
    setViewerOpenId((n) => n + 1);
  }, []);
  const [editorPaths, setEditorPaths] = useState<string[]>([]);
  const [searchOpen, setSearchOpen] = useState(false);

  const searchRef = useRef<HTMLInputElement>(null);
  const viewerHandle = useRef<ViewerHandle>(null);
  const editSeq = useRef(0); // bumped when the screen or folder changes, so a slow GIF check cannot open the editor late

  // --- the tab's panes: two folder panes, one on screen or both side by side ---
  /** The tab is split (two folders side by side, when the window is wide enough). */
  const [split, setSplit] = useState(tab.split);
  /** The right pane is the active one. Not split, the active pane is the one on screen. */
  const [rightActive, setRightActive] = useState(tab.split && tab.rightActive);
  /** The left pane's share of the width. */
  const [ratio, setRatio] = useState(tab.ratio);
  /** Both panes are on screen. In a window too narrow for that, a split tab shows its active pane. */
  const both = split && shell.canSplit;
  /** What the panes tell the tab; set further down, once the handlers exist. */
  const paneEvents = useRef({ onNavigate: () => {}, onOpened: (_right: boolean) => {}, onListed: () => {}, onOpenFailed: (_right: boolean) => {} });
  const bootRight = !!boot?.right;
  const leftPane = usePane({
    view: tab.views[0],
    live: active && (both || !rightActive),
    initialFolder: tab.left,
    autoOpen: !(boot && !bootRight),
    onGrid: screen === "grid",
    notify,
    showMessage,
    onNavigate: () => paneEvents.current.onNavigate(),
    onOpened: () => paneEvents.current.onOpened(false),
    onListed: () => paneEvents.current.onListed(),
    onOpenFailed: () => paneEvents.current.onOpenFailed(false),
  });
  const rightPane = usePane({
    view: tab.views[1],
    live: active && (both || rightActive),
    initialFolder: tab.right,
    autoOpen: !(boot && bootRight),
    onGrid: screen === "grid",
    notify,
    showMessage,
    onNavigate: () => paneEvents.current.onNavigate(),
    onOpened: () => paneEvents.current.onOpened(true),
    onListed: () => paneEvents.current.onListed(),
    onOpenFailed: () => paneEvents.current.onOpenFailed(true),
  });
  const activeRight = rightActive;
  /** The active pane: the top bar, the keys, the viewer, the status line and Paste act on it. */
  const pane: Pane = activeRight ? rightPane : leftPane;
  /** The pane beside it (on screen only while `both`). */
  const otherPane: Pane = activeRight ? leftPane : rightPane;
  const paneRef = useRef(pane);
  paneRef.current = pane;
  const panes = useRef({ left: leftPane, right: rightPane, split, both, activeRight, canSplit: shell.canSplit });
  panes.current = { left: leftPane, right: rightPane, split, both, activeRight, canSplit: shell.canSplit };
  const { listing, viewState, query, canBack, searchQuery, searchLabel, items, itemsRef, sorted, filtered, taken } = pane;
  const { listingRef, viewStateRef, searchQueryRef, gridHandle } = pane;
  const { setViewState, setQuery, openTo, openSearch, goBack, goBackTo, goForward, goUp, refresh, loadFolderTags, onSelectPath } = pane;
  const folderTagList = pane.folderTagList;

  // --- slow first open: the start screen stays usable ---
  /** Ends the "Opening …" note of a slow first open (null: none showing or pending). */
  const openingNote = useRef<(() => void) | null>(null);
  const endOpeningNote = useCallback(() => {
    openingNote.current?.();
    openingNote.current = null;
  }, []);
  /**
   * After SLOW_OPEN_MS the boot screen becomes the start screen with `text` and Cancel (which drops
   * the pending result; any other navigation does too). Returns the function that ends it.
   */
  const slowOpenNote = useCallback(
    (text: string) => {
      let id: number | null = null;
      const timer = window.setTimeout(() => {
        setScreen((sc) => (sc === "booting" ? "start" : sc));
        id = notify({
          text,
          sticky: true,
          key: "opening",
          action: {
            label: "Cancel",
            run: () => {
              paneRef.current.cancelOpen();
              openingNote.current = null;
            },
          },
        });
      }, SLOW_OPEN_MS);
      const end = () => {
        window.clearTimeout(timer);
        if (id !== null) dismiss(id);
        if (openingNote.current === end) openingNote.current = null;
      };
      openingNote.current = end;
      return end;
    },
    [notify, dismiss],
  );

  // --- what the panes tell the tab ---
  const shellNavigated = shell.navigated;
  /** The pane F3 just opened, until its first folder is listed (true: the right one). */
  const entering = useRef<boolean | null>(null);
  /** Panes whose first folder could not be opened (they have nothing to show). */
  const paneFailed = useRef({ left: false, right: false });
  paneEvents.current = {
    onNavigate: () => {
      endOpeningNote(); // a slow first open is overtaken
      shellNavigated();
    },
    onOpened: (right) => {
      paneFailed.current[right ? "right" : "left"] = false;
      // The pane F3 opened shows its first folder: the user is in it from now on.
      if (entering.current === right && panes.current.split) setRightActive(right);
      if (entering.current === right) entering.current = null;
      if (right === activeRight) endOpeningNote();
      // A folder opened in the other pane leaves the screen alone (the viewer may be open, or the
      // active pane is still being listed).
      if (right === activeRight) setScreen("grid");
    },
    onListed: () => {
      // Thumbnails of the pane the user works in are made first.
      if (activeRef.current && both) focusView(paneRef.current.view).catch((e) => console.error("focus_view failed", e));
    },
    onOpenFailed: (right) => {
      paneFailed.current[right ? "right" : "left"] = true;
      if (entering.current === right) entering.current = null;
      // A pane of a split tab has nothing to show (its folder could not be opened): the other one
      // stays, alone, unless it has nothing either.
      if (panes.current.split && !paneFailed.current[right ? "left" : "right"]) {
        const other = right ? panes.current.left : panes.current.right;
        setSplit(false);
        setRightActive(!right);
        if (other.listingRef.current) {
          endOpeningNote();
          setScreen((sc) => (sc === "booting" ? "grid" : sc));
        }
        return;
      }
      // Nothing to show yet (the first folder failed): the start screen.
      endOpeningNote();
      setScreen((sc) => (sc === "booting" ? "start" : sc));
    },
  };

  /** Opens a launch target in the left or the right pane, which becomes the active one. */
  const launchIn = useCallback(
    (right: boolean, t: LaunchTarget, pre?: Prefetched): Promise<void> => {
      const into = right ? panes.current.right : panes.current.left;
      setRightActive(right);
      if (t.type === "folder") return into.openTo(t.folder, "push", undefined, 1, pre);
      return into.openTo(
        t.folder,
        "push",
        (l, vs) => {
          // openTo already cleared the query; a saved filter that hides the file is reset to "all".
          const p = placeLaunchedFile(l, vs, t.file, metaStore.get, into.taken.get);
          if (p) {
            openViewerAt(p.index);
            into.setViewState(
              p.resetFilter
                ? { filter: p.resetFilter, ratingFilter: "any", tagFilter: null, selectedPath: p.files[p.index].path }
                : { selectedPath: p.files[p.index].path },
            );
            setScreen("viewer");
          } else {
            showMessage("That file is not in the folder list.");
          }
        },
        1,
        pre,
      );
    },
    [openViewerAt, showMessage],
  );
  /** In the active pane. */
  const handleLaunch = useCallback((t: LaunchTarget, pre?: Prefetched): Promise<void> => launchIn(panes.current.activeRight, t, pre), [launchIn]);

  const pick = useCallback(async () => {
    try {
      const path = await pickFolder();
      if (path) void openTo(path, "push");
    } catch (e) {
      console.error("pick_folder failed", e);
      showMessage(errorText(e, "open the folder picker"), true);
    }
  }, [openTo, showMessage]);

  const privateWindow = shell.privateWindow;
  // Hidden files and folders: listed unless turned off (Ctrl+H or the ⋯ menu).
  const showHidden = shell.showHidden;
  const toggleHidden = shell.toggleHidden;

  // --- the first thing the tab shows: what start-up hands it, else its remembered folder ---
  const started = useRef(false);
  useEffect(() => {
    if (started.current) return; // StrictMode runs effects twice; a boot is used once
    started.current = true;
    if (!boot) {
      // A remembered folder (the pane lists it itself): a slow one must not leave a blank tab.
      const first = tab.split && tab.rightActive ? tab.right : tab.left;
      if (first !== null) slowOpenNote(`Opening ${baseName(first)}…`);
      return;
    }
    const into = boot.right ? rightPane : leftPane;
    if (boot.pre) {
      if (boot.launch) void launchIn(boot.right, boot.launch, boot.pre);
      else void into.openTo(boot.pre.res.listing.path, "replace", undefined, 1, boot.pre);
      return;
    }
    if (boot.launch || boot.folder) {
      // Not fetched by Rust (a network folder, or a launch into a tab that was never shown):
      // opened here, so an offline share only delays its own note.
      const folder = boot.launch ? boot.launch.folder : boot.folder!;
      const run = boot.launch ? launchIn(boot.right, boot.launch) : into.openTo(folder, "replace");
      const end = slowOpenNote(`Opening ${baseName(folder)}…`);
      void run.finally(end);
      return;
    }
    setScreen("start");
    if (boot.failed) {
      const failed = boot.failed;
      notify({
        text: errorText(failed.error, "open the folder", { folder: true }),
        detail: failed.folder,
        kind: "error",
        key: "open",
        action: { label: "Retry", run: () => void paneRef.current.openTo(failed.folder, "push") },
      });
    }
    // The first open runs once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  // A file opened from outside for this tab before it was mounted: it overtakes the first folder
  // (this effect runs after the panes' own).
  const takeLaunch = shell.takeLaunch;
  useEffect(() => {
    const late = takeLaunch(tab.id);
    if (late) void launchIn(late.right, late.target);
  }, [takeLaunch, tab.id, launchIn]);

  // The shell shows the window once the first real screen has rendered, and hides the tab strip
  // under the viewer and the editors.
  const reportScreen = shell.reportScreen;
  useEffect(() => {
    if (active) reportScreen(tab.id, screen);
  }, [active, screen, tab.id, reportScreen]);
  // A tab that goes to the background leaves its viewer (a video must not play on unseen).
  useEffect(() => {
    if (!active) setScreen((sc) => (sc === "viewer" ? "grid" : sc));
  }, [active]);
  // The tab that comes to the front takes the keyboard, unless the focus is somewhere already
  // (the tab strip, when tabs are switched with the arrow keys there).
  useEffect(() => {
    if (!active) return;
    const id = window.requestAnimationFrame(() => {
      const el = document.activeElement;
      if (!el || el === document.body) paneRef.current.gridHandle.current?.focus();
    });
    return () => window.cancelAnimationFrame(id);
  }, [active]);
  // What the tab shows, for its label on the strip and for the next start.
  const report = shell.report;
  useEffect(() => {
    // Not split with the right pane on screen: that one is the tab's folder (remembered as its
    // left, the first, pane), the other waits for the next split.
    const swapped = !split && activeRight;
    report(tab.id, {
      left: swapped ? rightPane.home : leftPane.home,
      right: swapped ? leftPane.home : rightPane.home,
      split,
      rightActive: split && activeRight,
      ratio,
      search: searchLabel,
    });
  }, [report, tab.id, leftPane.home, rightPane.home, split, activeRight, ratio, searchLabel]);
  // Thumbnails of the pane the user works in are made first.
  const activeView = pane.view;
  useEffect(() => {
    if (active && both) focusView(activeView).catch((e) => console.error("focus_view failed", e));
  }, [active, both, activeView]);

  // --- two folders side by side ---
  const toggleSplit = useCallback(() => {
    const p = panes.current;
    if (p.split) {
      // The pane the user works in stays (and keeps the keyboard); the other one's folder is
      // remembered for the next split.
      setSplit(false);
      window.requestAnimationFrame(() => paneRef.current.gridHandle.current?.focus());
      return;
    }
    if (!p.canSplit) return showMessage("The window is too narrow for two folders side by side.");
    const from = p.activeRight ? p.right : p.left;
    const other = p.activeRight ? p.left : p.right;
    // The pane that opens is the one to work in next (its folder is usually the first thing to
    // change): at once when it has a folder listed, else when its first folder is.
    if (other.listingRef.current) setRightActive(!p.activeRight);
    else {
      // A second pane that has shown nothing yet starts on the same folder.
      if (other.home === null) {
        if (!from.home) return showMessage("Open a folder first.");
        void other.openTo(from.home, "replace");
      }
      entering.current = !p.activeRight;
    }
    setSplit(true);
  }, [showMessage]);
  /** F6, or the palette: the other pane becomes the active one and takes the keyboard. */
  const switchPane = useCallback(() => {
    const p = panes.current;
    if (!p.both) return;
    const other = p.activeRight ? p.left : p.right;
    if (!other.listingRef.current) return; // still being listed
    setRightActive(!p.activeRight);
    // After the render: the grid's own focus handling then sees the pane as active.
    window.requestAnimationFrame(() => other.gridHandle.current?.focus());
  }, []);
  const panesEl = useRef<HTMLDivElement>(null);
  const previewRatio = useCallback((r: number) => panesEl.current?.style.setProperty("--split", String(r)), []);
  // Hidden files were turned on or off: the folders on screen are listed again (a tab in the
  // background lists its own when it returns).
  const hiddenSeen = useRef(showHidden);
  useEffect(() => {
    if (hiddenSeen.current === showHidden) return;
    hiddenSeen.current = showHidden;
    if (!activeRef.current) return;
    const p = panes.current;
    if (p.both || !p.activeRight) p.left.refresh();
    if (p.both || p.activeRight) p.right.refresh();
  }, [showHidden]);

  // --- launches from Explorer while Lumen runs: wait for the editor and open file dialogs ---
  const pendingLaunch = useRef<LaunchTarget | null>(null);
  const launchGate = useRef({ screen, fileDialogOpen: false });
  const routeLaunch = shell.launch;
  const requestLaunch = useCallback(
    (t: LaunchTarget) => {
      const block = launchBlock(launchGate.current);
      // The shell picks the tab: one that already shows the folder, else this one.
      if (!block) return routeLaunch(t);
      pendingLaunch.current = t;
      notify({ text: launchWaitText(block, baseName(t.type === "file" ? t.file : t.folder)), key: "launch" });
    },
    [routeLaunch, notify],
  );

  const onOpenFolder = useCallback((p: string) => void openTo(p, "push"), [openTo]);
  const onOpenFile = useCallback(
    (index: number) => {
      const f = itemsRef.current.files[index];
      if (!f) return;
      openViewerAt(index);
      setViewState({ selectedPath: f.path });
      setScreen("viewer");
    },
    [openViewerAt, setViewState, itemsRef],
  );

  const onViewerIndex = useCallback(
    (index: number) => {
      const f = itemsRef.current.files[index];
      if (!f) return;
      setViewerIndex(index);
      setViewState({ selectedPath: f.path });
    },
    [setViewState],
  );
  const closeViewer = useCallback(() => setScreen("grid"), []);

  /** The video or sound being edited; while set, the editor screen shows its editor. */
  const [editorVideo, setEditorVideo] = useState<string | null>(null);
  const openEditor = useCallback((paths: string[]) => {
    if (paths.length === 0) return;
    setEditorVideo(null);
    setEditorPaths(paths);
    setScreen("editor");
  }, []);
  /** The file the viewer showed when its editor was opened: closing the editor returns there. */
  const returnToViewer = useRef<string | null>(null);
  const editVideoFromViewer = useCallback((path: string) => {
    returnToViewer.current = path;
    setEditorVideo(path);
    setScreen("editor");
  }, []);
  /** Opens the editor on the images among `paths`; animated GIFs are dropped with a message. */
  const editPaths = useCallback(
    async (paths: string[]) => {
      const seq = editSeq.current;
      const vetted = await vetEditPaths(paths);
      if (seq !== editSeq.current) return;
      if (vetted.message) showMessage(vetted.message, true);
      openEditor(vetted.paths);
    },
    [openEditor, showMessage],
  );
  const editFromViewer = useCallback(
    (path: string) => {
      returnToViewer.current = path;
      void editPaths([path]);
    },
    [editPaths],
  );

  // "?" anywhere: every keyboard shortcut (the overview closes on "?" itself).
  const [helpOpen, setHelpOpen] = useState(false);
  const [dupOpen, setDupOpen] = useState(false);
  const [mapOpen, setMapOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (!activeRef.current || !isHelpKey(e, e.target)) return;
      e.preventDefault();
      setHelpOpen((o) => !o);
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  // Grid display choices, remembered: "Always show names" (⋯ menu; image tiles show their names,
  // not only on hover) and the places sidebar (Ctrl+B).
  const { gridPrefs, changeGridPrefs } = shell;
  const gridPrefsRef = useRef(gridPrefs);
  gridPrefsRef.current = gridPrefs;
  const showNames = gridPrefs.names;
  const toggleNames = useCallback(() => changeGridPrefs({ names: !gridPrefsRef.current.names }), [changeGridPrefs]);
  /** Date headings, in every folder sorted by a date. Turned on in one that is not, they sort it by date, newest first. */
  const splitDates = gridPrefs.dates;
  const setSplitDates = useCallback(
    (dates: DateSplit) => {
      changeGridPrefs({ dates });
      const vs = viewStateRef.current;
      if (dates !== "off" && vs && !isDateSort(vs.sort)) setViewState({ sort: "taken", sortDesc: true });
    },
    [changeGridPrefs, setViewState, viewStateRef],
  );
  const splitDatesMenu: MenuItem = {
    label: "Split by date",
    submenu: DATE_SPLITS.map((s) => ({ label: splitDates === s.value ? `${s.label} ✓` : s.label, onSelect: () => setSplitDates(s.value) })),
  };
  const toggleSavedSidebar = useCallback(() => changeGridPrefs({ places: !gridPrefsRef.current.places }), [changeGridPrefs]);
  // A narrow window opens the sidebar over the grid instead, without changing the setting.
  const sidebar = useSidebarVisibility(gridPrefs.places, toggleSavedSidebar);
  const toggleSidebar = sidebar.toggle;

  // --- places sidebar and the address bar ---
  const openFolderPath = realFolder(listing?.path);
  const places = shell.places;
  const { pin: pinPlace, unpin: unpinPlace } = places;
  const pinnedRef = useRef(places.data.pinned);
  pinnedRef.current = places.data.pinned;
  const togglePin = useCallback(
    (path: string) => {
      const hit = pinnedRef.current.find((p) => samePath(p.path, path));
      if (hit) {
        unpinPlace(hit.path);
        showMessage(`Unpinned ${hit.label}.`);
      } else {
        pinPlace(path);
        showMessage("Pinned to the sidebar.");
      }
    },
    [pinPlace, unpinPlace, showMessage],
  );
  const [editingAddress, setEditingAddress] = useState(false);
  const editAddress = useCallback((on: boolean, refocus = false) => {
    setEditingAddress(on);
    if (!on && refocus) gridHandle.current?.focus();
  }, []);
  /** Opens a typed or pasted address: a folder, or a file's folder with that file selected. */
  const submitAddress = useCallback(
    async (text: string): Promise<boolean> => {
      let target: LaunchTarget | null;
      try {
        target = await resolveLocation(text);
      } catch (e) {
        console.error("resolve_location failed", e);
        showMessage(errorText(e, "open that address"), true);
        return false;
      }
      if (!target) {
        showMessage("Nothing found at that address.", true);
        return false;
      }
      if (target.type === "folder") {
        void openTo(target.folder, "push");
        return true;
      }
      const file = target.file;
      void openTo(target.folder, "push", (l, vs) => {
        const p = placeLaunchedFile(l, vs, file, metaStore.get, taken.get);
        if (!p) return showMessage("That file is not in the folder list.");
        setViewState(p.resetFilter ? { filter: p.resetFilter, ratingFilter: "any", tagFilter: null, selectedPath: p.files[p.index].path } : { selectedPath: p.files[p.index].path });
      });
      return true;
    },
    [openTo, setViewState, showMessage, taken.get],
  );
  // Ctrl+B sidebar, Ctrl+D pin the open folder, Ctrl+L / Alt+D / F4 edit the address (grid only).
  const browseRef = useRef({ screen, openFolderPath, toggleSidebar, togglePin });
  browseRef.current = { screen, openFolderPath, toggleSidebar, togglePin };
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const b = browseRef.current;
      if (!activeRef.current || b.screen !== "grid") return;
      const action = browseKeyAction(e, e.target as HTMLElement | null);
      if (!action) return;
      e.preventDefault();
      if (e.repeat) return;
      if (action === "toggleSidebar") b.toggleSidebar();
      else if (action === "pinFolder") {
        if (b.openFolderPath) b.togglePin(b.openFolderPath);
      } else if (b.openFolderPath) setEditingAddress(true);
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);
  // Ctrl + mouse wheel (and Ctrl + plus / minus / 0) resizes the grid, as in Explorer. The listener
  // is not passive: it also stops the webview's own page zoom.
  const zoomRef = useRef({ screen, viewState, setViewState });
  zoomRef.current = { screen, viewState, setViewState };
  useEffect(() => {
    let pending = 0;
    const resize = (steps: number) => {
      const { screen: sc, viewState: vs, setViewState: set } = zoomRef.current;
      if (!activeRef.current || sc !== "grid" || !vs) return;
      const next = steps === 0 ? DEFAULT_TILE : zoomTile(tileSize(vs.thumbSize), steps);
      if (next !== tileSize(vs.thumbSize)) set({ ...vs, thumbSize: next });
    };
    const wheel = (e: WheelEvent) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      // Touchpads send many small deltas, a mouse one of about 100 per notch.
      pending += e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
      const steps = Math.trunc(pending / 100);
      if (steps === 0 && Math.abs(pending) < 100) {
        if (Math.abs(pending) >= 25) {
          resize(-Math.sign(pending) * 0.5);
          pending = 0;
        }
        return;
      }
      pending -= steps * 100;
      resize(-steps);
    };
    const key = (e: KeyboardEvent) => {
      if (!e.ctrlKey || e.altKey || e.metaKey) return;
      const k = e.key;
      if (k === "+" || k === "=" || k === "-" || k === "0") {
        e.preventDefault();
        resize(k === "0" ? 0 : k === "-" ? -1 : 1);
      }
    };
    window.addEventListener("wheel", wheel, { passive: false });
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("wheel", wheel);
      window.removeEventListener("keydown", key);
    };
  }, []);

  // Mouse side buttons and Alt+Left/Right: back and forward through folders. In the viewer, Back
  // returns to the grid.
  const nav = useRef({ screen, goBack, goForward, closeViewer });
  nav.current = { screen, goBack, goForward, closeViewer };
  useEffect(() => {
    const go = (back: boolean) => {
      const n = nav.current;
      if (!activeRef.current) return;
      if (n.screen === "viewer") {
        if (back) n.closeViewer();
      } else if (n.screen === "grid") {
        if (back) n.goBack();
        else n.goForward();
      }
    };
    const side = (e: MouseEvent) => e.button === 3 || e.button === 4;
    // The webview's own history navigation must not run.
    const down = (e: MouseEvent) => {
      if (side(e)) e.preventDefault();
    };
    const up = (e: MouseEvent) => {
      if (!side(e)) return;
      e.preventDefault();
      if (historyKeyIgnored(e.target as Element | null)) return;
      go(e.button === 3);
    };
    // Capture phase, so the viewer's own keys cannot take Alt+Left first; dialogs and text fields
    // above the grid or viewer keep it (they would otherwise close the viewer under them).
    const key = (e: KeyboardEvent) => {
      if (!e.altKey || e.ctrlKey || e.shiftKey || (e.key !== "ArrowLeft" && e.key !== "ArrowRight")) return;
      const sc = nav.current.screen;
      if (!activeRef.current || (sc !== "grid" && sc !== "viewer")) return;
      if (historyKeyIgnored(e.target as Element | null)) return;
      e.preventDefault();
      if (!e.repeat) go(e.key === "ArrowLeft");
    };
    window.addEventListener("mousedown", down);
    window.addEventListener("mouseup", up);
    window.addEventListener("keydown", key, true);
    return () => {
      window.removeEventListener("mousedown", down);
      window.removeEventListener("mouseup", up);
      window.removeEventListener("keydown", key, true);
    };
  }, []);

  const focusSearch = useCallback(() => {
    searchRef.current?.focus();
    searchRef.current?.select();
  }, []);

  useGlobalShortcuts({
    // Only the tab on screen acts on the keys.
    togglePrivate: active ? privateWindow.toggle : () => {},
    focusSearch,
    // The search box is under the viewer and locked by the editor.
    focusSearchEnabled: active && screen === "grid",
    up: goUp,
    upEnabled: active && screen === "grid",
    searchLibrary: () => setSearchOpen(true),
    searchLibraryEnabled: active && screen !== "editor" && screen !== "start" && screen !== "booting",
    refresh,
    refreshEnabled: active && (screen === "grid" || screen === "viewer"),
    openSettings: () => setSettingsOpen(true),
    settingsEnabled: active && screen !== "editor" && screen !== "booting",
    openPalette: () => setPaletteOpen(true),
    paletteEnabled: active && screen !== "editor" && screen !== "booting",
  });

  useEffect(() => {
    editSeq.current++;
  }, [screen, listing?.path]);

  const markControls = pane.markControls;
  const { markMode, marks } = markControls;
  const { setMarkMode } = markControls;
  /** A file to show in the viewer as soon as the listing has it (an edited copy that replaced its original). */
  const pendingViewer = useRef<{ path: string; until: number } | null>(null);
  const showInViewer = useCallback(
    (path: string) => {
      const index = itemsRef.current.files.findIndex((f) => samePath(f.path, path));
      if (index < 0) return false;
      openViewerAt(index);
      setViewState({ selectedPath: path });
      setScreen("viewer");
      return true;
    },
    [openViewerAt, setViewState],
  );
  /**
   * Leaves the editor: back to the viewer on the file it was opened from (or on `newPath`, the
   * file that replaced it), else to the grid.
   */
  const closeEditor = useCallback(
    (newPath?: string) => {
      setMarkMode(false); // marks are kept
      setEditorVideo(null);
      const back = newPath ?? returnToViewer.current;
      returnToViewer.current = null;
      if (back && showInViewer(back)) return;
      setScreen("grid");
      // A replaced file shows up with the next folder refresh; open it then.
      if (back) pendingViewer.current = { path: back, until: Date.now() + 5000 };
    },
    [setMarkMode, showInViewer],
  );
  useEffect(() => {
    const p = pendingViewer.current;
    if (!p || screen !== "grid") return;
    if (Date.now() > p.until) {
      pendingViewer.current = null;
      return;
    }
    if (showInViewer(p.path)) pendingViewer.current = null;
  }, [items, screen, showInViewer]);
  const closeEditorPlain = useCallback(() => closeEditor(), [closeEditor]);

  // A video that vanished while it was being edited (moved, deleted, hidden) closes its editor,
  // but not while it is being saved: the editor stays (on the last known entry) until that ends.
  const [videoSaving, setVideoSaving] = useState(false);
  const lastEditorEntry = useRef<Entry | null>(null);
  useEffect(() => {
    if (videoSaving) return;
    if (screen === "editor" && editorVideo !== null && listing && !listing.files.some((f) => f.path === editorVideo)) closeEditorPlain();
  }, [screen, editorVideo, listing, closeEditorPlain, videoSaving]);

  const refreshEdited = pane.refreshEdited;
  const visiblePaths = markControls.paths;
  const markedImages = pane.markedImages;
  const editMarked = () => void editPaths(markedImages);
  const folderPaths = items.folders.map((f) => f.path);
  const isFolderTile = (path: string) => items.folders.some((f) => samePath(f.path, path));
  const fileActions = useFileActions({
    targets: (viewerPath, contextPath) => targetSet(markMode, marks, visiblePaths, viewState?.selectedPath, viewerPath, contextPath, folderPaths),
    showMessage,
    openFolder: () => realFolder(listing?.path),
    isFolder: isFolderTile,
    onCreatedFolder: onSelectPath,
    onChanged: () => {
      const q = searchQueryRef.current;
      if (q && isSearchPath(listingRef.current?.path)) void openSearch(q, true);
    },
    onMoved: (pairs) => {
      markControls.moved(pairs);
      // A renamed selection stays selected under its new name; one moved to another folder
      // leaves the list, and the grid selects its neighbour.
      const sel = viewStateRef.current?.selectedPath;
      const hit = sel ? pairs.find(([from]) => samePath(from, sel)) : undefined;
      if (hit && samePath(parentOf(hit[0]) ?? "", parentOf(hit[1]) ?? "")) setViewState({ selectedPath: hit[1] });
    },
    onTagsChanged: loadFolderTags,
  });
  const menu = fileActions.menu;

  // --- between the two panes: the files the keys act on (or a menu's) go to the other pane's folder ---
  const sendOver = (kind: "copy" | "move", paths?: string[]) => {
    if (!both) return;
    const to = otherPane.folder;
    if (!to) return showMessage(otherPane.listing ? "The other pane shows search results, not a folder." : "The other pane is still opening its folder.");
    const files = paths ?? targetSet(markMode, marks, visiblePaths, viewState?.selectedPath, undefined, undefined, folderPaths);
    if (files.length === 0) return showMessage("Select what to send to the other pane first.");
    if (pane.folder && samePath(pane.folder, to)) return showMessage("Both panes show the same folder.");
    void fileActions.transfer(kind, files, to);
  };
  // F3 two panes, F6 the other pane, Shift+C / Shift+M copy / move to the other pane (grid only).
  const paneKeys = useRef({ screen, toggleSplit, switchPane, sendOver });
  paneKeys.current = { screen, toggleSplit, switchPane, sendOver };
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const k = paneKeys.current;
      if (!activeRef.current || k.screen !== "grid") return;
      const action = paneKeyAction(e);
      if (!action || paneKeyIgnored(e.target as Element | null)) return;
      // With one pane on screen there is no "other pane": the keys stay free.
      if (action !== "split" && !panes.current.both) return;
      e.preventDefault();
      if (e.repeat) return;
      if (action === "split") k.toggleSplit();
      else if (action === "switch") k.switchPane();
      else k.sendOver(action === "copyOver" ? "copy" : "move");
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  // A finished file operation becomes a note (with its Undo); one at a time, as before.
  const fileToast = fileActions.toast;
  const dismissFileToast = fileActions.dismissToast;
  useEffect(() => {
    if (!fileToast) return;
    notify({
      text: fileToast.text,
      detail: fileToast.failure,
      key: "file",
      ms: TOAST_MS,
      action: fileToast.undo ? { label: "Undo", run: fileToast.undo } : undefined,
    });
    dismissFileToast(fileToast.id);
  }, [fileToast, dismissFileToast, notify]);

  // Launches wait while the editor or a file dialog (Recycle, Rename many, a name clash) is open.
  const fileDialogOpen = !!(fileActions.recycle || fileActions.renameMany || fileActions.conflict);
  launchGate.current = { screen, fileDialogOpen };
  useEffect(() => {
    const t = pendingLaunch.current;
    if (!t || launchBlock({ screen, fileDialogOpen })) return;
    pendingLaunch.current = null;
    routeLaunch(t);
  }, [screen, fileDialogOpen, routeLaunch]);

  // Window title: the folder in the grid, the file in the viewer and editor.
  const titleFile =
    screen === "viewer"
      ? (items.files[viewerIndex]?.name ?? null)
      : screen === "editor"
        ? editorVideo
          ? baseName(editorVideo)
          : editorPaths.length === 1
            ? baseName(editorPaths[0])
            : null
        : null;
  const title = windowTitle({ screen, folder: listing?.path ?? null, searchLabel, fileName: titleFile });
  useEffect(() => {
    if (!active) return;
    getCurrentWindow()
      .setTitle(title)
      .catch((e) => console.error("set_title failed", e));
  }, [title, active]);

  const moveHandlers = (targets: string[]) => ({
    onTarget: (kind: "move" | "copy", target: string) => void fileActions.transfer(kind, targets, target),
    onChoose: (kind: "move" | "copy") => void fileActions.choose(kind, targets),
    onQuickFolders: () => void fileActions.openQuick(),
    onNewFolder: realFolder(listing?.path) ? () => fileActions.askNewFolder(targets) : undefined,
  });
  // Read again whenever the tab comes to the front: another tab may have changed them.
  const loadAskSetting = fileActions.loadAskSetting;
  useEffect(() => {
    if (active) loadAskSetting();
  }, [active, loadAskSetting]);
  const loadQuick = fileActions.loadQuick;
  useEffect(() => {
    if (active) void loadQuick();
  }, [active, loadQuick]);
  const [blankAt, setBlankAt] = useState<MenuAt | undefined>(undefined);
  const drag = useTileDrag({
    // The target set when the dragged tile is part of it, otherwise that tile alone.
    filesFor: (path) => targetSet(markMode, marks, visiblePaths, viewState?.selectedPath, undefined, path, folderPaths),
    // A real Windows drag, as in Explorer: other programs take the files themselves; a drop on one
    // of Lumen's own folders (tile or breadcrumb) moves them there, or copies with Ctrl.
    onDrag: (paths) => {
      const own = beginOwnDrag(realFolder(listing?.path) ?? "", paths);
      dragOut(paths).then(
        async (result) => {
          const { target, droppedHere } = await own.end();
          // Explorer's rules: the same drive moves, another drive copies, Ctrl copies, Shift moves.
          if (target) void fileActions.transfer(dropEffect(paths[0], target, result), paths, target);
          else if (!droppedHere && result.outcome === "moved") {
            showMessage(paths.length === 1 ? "Moved the file out." : `Moved ${paths.length} files out.`);
          }
        },
        (e) => {
          void own.end();
          console.error("drag_out failed", e);
          showMessage(errorText(e, "drag the files"), true);
        },
      );
    },
  });
  // What the window asks of this tab (Shell.tsx): launches, and files dragged in from Explorer.
  const transfer = fileActions.transfer;
  const closeMenu = fileActions.closeMenu;
  useImperativeHandle(
    handleRef,
    () => ({
      requestLaunch,
      // `right` is the tab's second pane as the window knows it: only a split tab has one; a tab
      // that is not split shows one pane, whichever it is.
      launch: (t, right) => void launchIn(panes.current.split ? right : panes.current.activeRight, t),
      dropTarget: () => (screenRef.current === "grid" ? paneRef.current.folder : null),
      // The viewer and the start screen open what is dropped on them (the editor ignores drops).
      canOpenDrop: () => screenRef.current === "viewer" || screenRef.current === "start" || !paneRef.current.listing,
      drop: (paths, target, move) => void transfer(move ? "move" : "copy", paths, target),
      tabKeysAllowed: () => screenRef.current === "grid" || screenRef.current === "start",
    }),
    [requestLaunch, launchIn, transfer],
  );
  // A menu left open does not wait for the tab to come back.
  useEffect(() => {
    if (active) return;
    closeMenu();
    setBlankAt(undefined);
  }, [active, closeMenu]);
  const rename = useCallback(
    async (path: string, newName: string) => {
      const err = await fileActions.commitRename(path, newName);
      if (err === null) gridHandle.current?.focus();
      return err;
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [fileActions.commitRename],
  );
  const cancelRename = useCallback(() => {
    fileActions.cancelRename();
    gridHandle.current?.focus();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fileActions.cancelRename]);
  const toggleModeFocus = () => {
    markControls.toggleMode();
    gridHandle.current?.focus();
  };
  const setDefaultApp = () =>
    openDefaultApps().then(
      () => showMessage("In Windows settings, choose “Set default” to open everything with Lumen"),
      (e) => {
        console.error("open_default_apps failed", e);
        showMessage(errorText(e, "open Windows settings"), true);
      },
    );
  const showLogFolder = () =>
    openLogFolder().catch((e) => {
      console.error("open_log_folder failed", e);
      showMessage(errorText(e, "show the log folder"), true);
    });

  // Right-click on empty grid space: folder actions, as in Explorer (BlankMenu below).
  const folderPath = listing ? realFolder(listing.path) : null;

  // Every action, for the command palette.
  const actionCtx: ActionContext = {
    screen,
    inFolder: !!folderPath,
    hasFiles: items.files.length > 0,
    canBack,
    canUp: pane.canUp,
    markMode,
    manyTabs: shell.manyTabs,
    split,
    twoPanes: both,
    canSplit: shell.canSplit,
    showHidden,
    privateWindow: privateWindow.enabled,
    photoMap: gridPrefs.map,
  };
  const actions = buildActions({
    openFolder: () => void pick(),
    typePath: () => editAddress(true),
    back: goBack,
    up: goUp,
    refresh,
    searchNames: focusSearch,
    searchLibrary: () => setSearchOpen(true),
    findDuplicates: () => setDupOpen(true),
    photoMap: () => setMapOpen(true),
    toggleHidden,
    togglePrivate: privateWindow.toggle,
    markAll: () => {
      setMarkMode(true);
      markControls.markAll();
    },
    toggleMarkMode: toggleModeFocus,
    paste: () => fileActions.run({ type: "paste" }),
    undo: () => fileActions.run({ type: "undo" }),
    redo: () => fileActions.run({ type: "redo" }),
    sortBy: (sort) => setViewState({ sort }),
    splitDates: setSplitDates,
    toggleSortOrder: () => viewStateRef.current && setViewState({ sortDesc: !viewStateRef.current.sortDesc }),
    settings: () => setSettingsOpen(true),
    shortcuts: () => setHelpOpen(true),
    setDefault: () => void setDefaultApp(),
    logFolder: () => void showLogFolder(),
    revealFolder: () => folderPath && void fileActions.reveal([folderPath]),
    copyFolderPath: () => folderPath && void fileActions.copyPath([folderPath]),
    newTab: shell.newTab,
    closeTab: () => shell.closeTab(tab.id),
    reopenTab: shell.reopenTab,
    duplicateTab: () => shell.duplicateTab(tab.id),
    nextTab: () => shell.cycleTab(1),
    previousTab: () => shell.cycleTab(-1),
    toggleSplit,
    switchPane,
    copyToOtherPane: () => sendOver("copy"),
    moveToOtherPane: () => sendOver("move"),
  });

  /** What both panes get; the handlers act on the active pane (a press in a pane activates it first). */
  const paneProps = {
    split: both,
    onOpenFile,
    onOpenInNewTab: shell.openInNewTab,
    onMessage: showMessage,
    onFileAction: fileActions.run,
    onContextMenu: (path: string, x: number, y: number) => fileActions.contextMenu({ x, y }, undefined, path),
    onBlankContextMenu: (x: number, y: number) => setBlankAt({ x, y }),
    onTilePress: (path: string, e: React.PointerEvent) => drag.start(e, path),
    renamingPath: fileActions.renaming,
    onRename: rename,
    onRenameCancel: cancelRename,
    showNames,
    splitDates,
    onEditMarked: editMarked,
  };

  const dialogs = (
    <>
      {settingsOpen && (
        <SettingsDialog
          showHidden={showHidden}
          onToggleHidden={toggleHidden}
          privateWindow={privateWindow.enabled}
          onTogglePrivate={privateWindow.toggle}
          photoMap={gridPrefs.map}
          onPhotoMap={(map) => changeGridPrefs({ map })}
          onSetDefault={() => void setDefaultApp()}
          onShowLog={() => void showLogFolder()}
          notify={notify}
          onClose={() => setSettingsOpen(false)}
        />
      )}
      {paletteOpen && (
        <CommandPalette
          actions={actions}
          ctx={actionCtx}
          onOpenFolder={(p) => void openTo(p, "push")}
          onClose={() => setPaletteOpen(false)}
        />
      )}
      {helpOpen && <ShortcutHelp onClose={() => setHelpOpen(false)} />}
    </>
  );

  if (!active) {
    // In the background: nothing on screen, except a question a running file operation waits on.
    return fileActions.conflict ? (
      <ConflictDialog
        conflict={fileActions.conflict.conflict}
        remaining={fileActions.conflict.remaining}
        target={fileActions.conflict.target}
        folder={fileActions.conflict.folder}
        onChoose={fileActions.conflict.resolve}
      />
    ) : null;
  }

  if (screen === "booting") {
    return <div className="app booting" aria-busy="true" />;
  }

  if (screen === "start" || !listing || !viewState) {
    return (
      <div className="app">
        <StartScreen
          onPick={pick}
          onOpen={(p) => void openTo(p, "push")}
          onLaunch={(t) => handleLaunch(t)}
          onSettings={() => setSettingsOpen(true)}
          onMessage={showMessage}
        />
        {dialogs}
      </div>
    );
  }

  return (
    <div className="app">
      {/* Under the fullscreen viewer the top bar is out of reach: no Tab stops, no screen reader text. */}
      <div className="shell-top" inert={screen === "viewer"}>
        <TopBar
          folder={listing.path}
          viewState={viewState}
          query={query}
          canBack={canBack}
          canUp={pane.canUp}
          searchLabel={searchLabel}
          onSearchLibrary={() => setSearchOpen(true)}
          editingAddress={editingAddress}
          onEditAddress={editAddress}
          onSubmitAddress={submitAddress}
          backMenu={pane.backMenu}
          onOpenInNewTab={shell.openInNewTab}
          split={split}
          canSplit={shell.canSplit}
          onToggleSplit={toggleSplit}
          onBackTo={goBackTo}
          sidebarOpen={sidebar.shown}
          onToggleSidebar={toggleSidebar}
          folderTags={isSearchPath(listing.path) ? null : folderTagList}
          onRefreshTags={loadFolderTags}
          isPinned={(path) => isPinned(places.data.pinned, path)}
          onTogglePin={togglePin}
          markMode={markMode}
          onToggleMarkMode={toggleModeFocus}
          privateWindow={privateWindow.enabled}
          onTogglePrivate={privateWindow.toggle}
          showHidden={showHidden}
          onToggleHidden={toggleHidden}
          showNames={showNames}
          onToggleNames={toggleNames}
          splitDatesMenu={splitDatesMenu}
          onShowShortcuts={() => setHelpOpen(true)}
          onFindDuplicates={() => setDupOpen(true)}
          onPhotoMap={gridPrefs.map ? () => setMapOpen(true) : undefined}
          onFileHistory={() => setHistoryOpen(true)}
          askBeforeDelete={fileActions.askBeforeRecycle}
          onToggleAskBeforeDelete={() => void fileActions.toggleAskBeforeRecycle()}
          onSetDefault={() => void setDefaultApp()}
          onSettings={() => setSettingsOpen(true)}
          locked={screen === "editor"}
          searchRef={searchRef}
          onNavigate={(p) => void openTo(p, "push")}
          onBack={goBack}
          onUp={goUp}
          onPick={pick}
          onQuery={setQuery}
          onSubmitSearch={() => {
            // Enter in the name search: the first match is selected and the grid takes the keys.
            const first = itemsRef.current.folders[0] ?? itemsRef.current.files[0];
            if (first) {
              setViewState({ selectedPath: first.path });
              gridHandle.current?.reveal(first.path);
            }
            gridHandle.current?.focus();
          }}
          onViewState={setViewState}
        />
      </div>
      {screen === "grid" && (
        <div className="browse">
        {sidebar.shown && (
          <Sidebar
            data={places.data}
            recent={places.recent}
            folder={openFolderPath}
            onNavigate={(p) => {
              if (sidebar.overlay) sidebar.closeOverlay();
              void openTo(p, "push");
            }}
            onPin={togglePin}
            onUnpin={togglePin}
            onMovePin={places.move}
            onForgetRecent={places.forgetRecent}
            onOpenInNewTab={shell.openInNewTab}
          />
        )}
        <main className="app-main grid-main" data-slot="grid">
          <QuickStrip slots={fileActions.quickList} onOpen={onOpenFolder} onEdit={() => void fileActions.openQuick()} />
          <div ref={panesEl} className={both ? "panes split" : "panes"} style={both ? ({ "--split": ratio } as React.CSSProperties) : undefined}>
            {(both || !activeRight) && <PaneView side="left" pane={leftPane} active={!activeRight} {...paneProps} onActivate={() => setRightActive(false)} />}
            {both && <PaneDivider ratio={ratio} onPreview={previewRatio} onChange={setRatio} />}
            {(both || activeRight) && <PaneView side="right" pane={rightPane} active={activeRight} {...paneProps} onActivate={() => setRightActive(true)} />}
          </div>
          <p className="grid-status">
            {statusText({
              files: listing.files.length,
              folders: listing.folders.length,
              bytes: sorted?.totalBytes ?? 0,
              shownFiles: items.files.length,
              shownFolders: items.folders.length,
              shownBytes: filtered.bytes,
              filtered: items.files.length !== listing.files.length || items.folders.length !== listing.folders.length,
            })}
          </p>
        </main>
        </div>
      )}
      {screen === "viewer" && (
        <Viewer handle={viewerHandle} files={items.files} folder={listing?.path ?? ""} index={viewerIndex} openId={viewerOpenId} onIndex={onViewerIndex} onClose={closeViewer} onEdit={editFromViewer} onEditMedia={editVideoFromViewer}
          onFileAction={fileActions.run}
          onContextMenu={(path, x, y) => fileActions.contextMenu({ x, y }, path)}
          onMessage={showMessage}
        />
      )}
      {menu && screen !== "editor" && menu.type === "context" && (() => {
        const folders = menu.targets.filter(isFolderTile);
        const one = menu.targets.length === 1 ? menu.targets[0] : null;
        const fileIndex = one === null ? -1 : items.files.findIndex((f) => samePath(f.path, one));
        return (
          <ContextMenu
            count={menu.targets.length}
            folders={folders.length}
            allRejected={menu.targets.every((p) => metaStore.get(p)?.rejected)}
            recent={fileActions.recent}
            at={menu.at}
            onAction={(action) => fileActions.exec(action, menu.targets, screen === "viewer" ? menu.targets[0] : undefined, menu.at)}
            onReveal={() => void fileActions.reveal(menu.targets)}
            onCopyPath={(quoted) => void fileActions.copyPath(menu.targets, quoted)}
            onOpenWith={() => void fileActions.chooseApp(menu.targets[0])}
            onProperties={() => void fileActions.properties(menu.targets)}
            onOpen={
              screen !== "grid" || one === null
                ? undefined
                : folders.length === 1
                  ? () => onOpenFolder(one)
                  : fileIndex >= 0
                    ? () => onOpenFile(fileIndex)
                    : undefined
            }
            onPasteInto={folders.length === 1 && one !== null ? () => void fileActions.transfer("paste", [], one) : undefined}
            onCopyImage={
              one !== null && listing.files.find((f) => samePath(f.path, one))?.kind === "image"
                ? () => fileActions.exec({ type: "copyImage" }, [one])
                : undefined
            }
            extraItems={[
              ...(both && screen === "grid" && otherPane.folder
                ? [
                    { label: "Copy to other pane", hint: "Shift+C", onSelect: () => sendOver("copy", menu.targets) },
                    { label: "Move to other pane", hint: "Shift+M", onSelect: () => sendOver("move", menu.targets) },
                  ]
                : []),
              ...(one === null
                ? []
                : folders.length === 1
                  ? [
                      { label: "Open in new tab", onSelect: () => shell.openInNewTab(one) },
                      isPinned(places.data.pinned, one)
                        ? { label: "Unpin from sidebar", onSelect: () => togglePin(one) }
                        : { label: "Pin to sidebar", onSelect: () => togglePin(one) },
                    ]
                  : imageMenuItems(items.files.find((f) => samePath(f.path, one)), showMessage, screen === "viewer" ? () => viewerHandle.current?.selectText() : undefined)),
            ]}
            onClose={fileActions.closeMenu}
            {...moveHandlers(menu.targets)}
          />
        );
      })()}
      {blankAt !== undefined && screen === "grid" && (
        <BlankMenu
          at={blankAt}
          showHidden={showHidden}
          onPaste={() => fileActions.run({ type: "paste" })}
          onNewFolder={() => fileActions.run({ type: "newFolder" })}
          onToggleHidden={toggleHidden}
          onRefresh={refresh}
          extraItems={[
            {
              label: "Sort by",
              divider: true,
              submenu: SORT_LABELS.map((s) => ({
                label: viewState.sort === s.value ? `${s.label} ✓` : s.label,
                onSelect: () => setViewState({ sort: s.value }),
              })),
            },
            { label: viewState.sortDesc ? "Ascending" : "Descending", onSelect: () => setViewState({ sortDesc: !viewState.sortDesc }) },
            splitDatesMenu,
            { label: "Select all", hint: "Ctrl+A", onSelect: actions.find((a) => a.id === "mark-all")!.run, disabled: items.files.length === 0 },
            { label: "Show in Explorer", onSelect: () => folderPath && void fileActions.reveal([folderPath]), disabled: !folderPath, divider: true },
            { label: "Copy folder path", onSelect: () => folderPath && void fileActions.copyPath([folderPath]), disabled: !folderPath },
          ]}
          onProperties={() => void fileActions.properties([])}
          onClose={() => setBlankAt(undefined)}
        />
      )}
      {menu && screen !== "editor" && menu.type !== "context" && (
        <MoveMenu
          kind={menu.type}
          count={menu.targets.length}
          folders={menu.targets.filter(isFolderTile).length}
          recent={fileActions.recent}
          at={menu.at}
          onClose={fileActions.closeMenu}
          {...moveHandlers(menu.targets)}
        />
      )}
      {fileActions.quick && (
        <QuickFolders
          slots={fileActions.quick.slots}
          focusSlot={fileActions.quick.focus}
          onChoose={(slot) => void fileActions.chooseQuick(slot)}
          onClear={fileActions.clearQuick}
          onClose={fileActions.closeQuick}
        />
      )}
      {fileActions.conflict && (
        <ConflictDialog
          conflict={fileActions.conflict.conflict}
          remaining={fileActions.conflict.remaining}
          target={fileActions.conflict.target}
          folder={fileActions.conflict.folder}
          onChoose={fileActions.conflict.resolve}
        />
      )}
      <Suspense fallback={null}>
        {fileActions.renameMany && (
          <RenameMany
            paths={fileActions.renameMany.paths}
            initialTemplate={fileActions.renameMany.template}
            onApply={(template, start) => fileActions.applyMany(fileActions.renameMany!.paths, template, start)}
            onClose={fileActions.closeRenameMany}
          />
        )}
      </Suspense>
      {fileActions.newFolder && (
        <NewFolderDialog
          count={fileActions.newFolder.paths.length}
          folders={fileActions.newFolder.paths.filter(isFolderTile).length}
          parent={fileActions.newFolder.parent}
          onCreate={(name) => void fileActions.confirmNewFolder(name)}
          onCancel={fileActions.cancelNewFolder}
        />
      )}
      {historyOpen && <FileHistory onUndoRedo={(which) => fileActions.undoRedo(which)} onClose={() => setHistoryOpen(false)} />}
      {fileActions.recycle && (
        <ConfirmRecycle
          count={fileActions.recycle.paths.length}
          binless={fileActions.recycle.binless.length}
          permanent={fileActions.recycle.permanent}
          folders={fileActions.recycle.paths.filter(isFolderTile).length}
          canSkip={fileActions.recycle.canSkip}
          onConfirm={(dontAsk) => void fileActions.confirmRecycle(dontAsk)}
          onCancel={fileActions.cancelRecycle}
        />
      )}
      <Suspense fallback={null}>
        {dupOpen && listing && realFolder(listing.path) && (
          <DuplicatesDialog
            folder={listing.path}
            onClose={() => setDupOpen(false)}
            onMessage={showMessage}
            onRemove={fileActions.removeFiles}
            onRecycled={() => void openTo(listing.path, "refresh")}
          />
        )}
        {mapOpen && listing && realFolder(listing.path) && (
          <PhotoMap
            folder={listing.path}
            onClose={() => setMapOpen(false)}
            onMessage={showMessage}
            onOpenPhoto={(file) => {
              setMapOpen(false);
              const at = parentOf(file);
              if (at) void handleLaunch({ type: "file", folder: at, file });
            }}
          />
        )}
        {searchOpen && (
          <LibrarySearch
            initial={searchQuery}
            onSearch={(q) => {
              setSearchOpen(false);
              void openSearch(q);
            }}
            onClose={() => setSearchOpen(false)}
          />
        )}
      </Suspense>
      <FileJobs waiting={fileActions.waiting} onMessage={showMessage} />
      {fileActions.popover && screen !== "editor" && (
        <TagPopover
          targets={fileActions.popover.targets}
          anchor={fileActions.popover.anchor}
          onAdd={(name) => void fileActions.addTag(fileActions.popover!.targets, name)}
          onRemove={(name) => void fileActions.removeTag(fileActions.popover!.targets, name)}
          onClose={() => {
            fileActions.closeTags();
            gridHandle.current?.focus();
          }}
        />
      )}
      <Suspense fallback={<main className="app-main editor" aria-busy="true" />}>
        {screen === "editor" && editorVideo !== null && (() => {
          const found = listing.files.find((f) => f.path === editorVideo);
          if (found) lastEditorEntry.current = found;
          const saving = videoSaving && lastEditorEntry.current?.path === editorVideo ? lastEditorEntry.current : null;
          const entry = found ?? saving;
          // The file is gone (replaced by its edited version, moved, deleted): nothing to edit.
          if (!entry) return null;
          return entry.kind === "audio" ? (
            <AudioEditor key={entry.path} entry={entry} onClose={closeEditor} onMessage={showMessage} />
          ) : (
            <VideoEditor key={entry.path} entry={entry} onClose={closeEditor} onMessage={showMessage} onBusy={setVideoSaving} />
          );
        })()}
        {screen === "editor" && editorVideo === null && (
          <Editor
            paths={editorPaths}
            files={listing.files}
            onClose={closeEditorPlain}
            onMessage={showMessage}
            onEditsChanged={refreshEdited}
          />
        )}
      </Suspense>
      {dialogs}
    </div>
  );
}

/** A tab re-renders for its own changes and for what the window hands it, not for every note. */
export default memo(TabView);
