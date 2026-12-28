// The window: the tab strip and the tabs under it, start-up, closing, and what every tab shares
// (notes, settings, places, the events from Rust). A tab is `TabView` (App.tsx); each one is its
// own browsing context. Tabs are mounted when first shown and stay mounted, so coming back to
// one is instant; only the active one is on screen and holds watchers and thumbnail work in Rust.

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { closeView, getGridPrefs, onLaunchTarget, onLibraryChanged, setGridPrefs, setShowHidden, type GridPrefs } from "../lib/api";
import { flushBeforeClosing } from "./closeFlush";
import { noteLaunch } from "../lib/launchStart";
import { appReady, BOOT_VIEW, closeBlockers, saveTabs, startupState, stopSaves, type SavedTab } from "../lib/shellApi";
import type { LaunchTarget } from "../lib/types";
import ToastStack from "../fileops/Toast";
import { overText, useExplorerDrop } from "../fileops/useExplorerDrop";
import { useThumbEvents } from "../grid/useThumbEvents";
import { metaStore } from "../library/metaStore";
import { usePlaces } from "../places/usePlaces";
import { startupTabs } from "../tabs/startup";
import TabStrip from "../tabs/TabStrip";
import { tabKeyAction } from "../tabs/tabKeys";
import {
  activateTab,
  activeTab,
  addTab,
  CLOSED_TABS_KEPT,
  closeTab as withoutTab,
  duplicateTab as duplicated,
  reopenTab as reopened,
  savedOf,
  cycleTab as cycled,
  initialTabs,
  moveTab,
  patchTab,
  SPLIT_MIN_WIDTH,
  tabFolder,
  tabShowing,
  toSession,
  type TabPatch,
  type Tabs,
} from "../tabs/tabsModel";
import { useTabDragHover } from "../tabs/useTabDragHover";
import TabView from "./App";
import CloseGuard from "./CloseGuard";
import { CACHE_WARNING, errorText } from "./messages";
import { useNotifications } from "./notifications";
import type { ShellContext, TabBoot, TabHandle } from "./shellContext";
import { nativeMenuAllowed, type ShellScreen } from "./shellRules";
import { applyTextScale, onTextScale } from "./textScale";
import { flushAllViewStates, usePaneEvents } from "./usePane";
import { usePrivateWindow } from "./usePrivateWindow";

/** A start-up slower than this shows a start screen to work in, with "Opening…" and Cancel. */
const SLOW_START_MS = 400;
/** A closing window waits at most this long for the last saves (views, tabs). */
const CLOSE_FLUSH_MS = 1500;
/** The open tabs are remembered this long after the last change. */
const SESSION_SAVE_MS = 400;

// Two folders side by side need room: narrower than SPLIT_MIN_WIDTH, a tab shows one pane.
const WIDE_QUERY = `(min-width: ${SPLIT_MIN_WIDTH}px)`;
function subscribeWide(onChange: () => void) {
  const mq = window.matchMedia(WIDE_QUERY);
  mq.addEventListener("change", onChange);
  return () => mq.removeEventListener("change", onChange);
}
const isWide = () => window.matchMedia(WIDE_QUERY).matches;

/** `value`, but the object of the render before while nothing in it changed (so memoised children stay as they are). */
function useShallowStable<T extends object>(value: T): T {
  const ref = useRef(value);
  const prev = ref.current as Record<string, unknown>;
  const next = value as Record<string, unknown>;
  const keys = Object.keys(next);
  if (keys.length !== Object.keys(prev).length || keys.some((k) => prev[k] !== next[k])) ref.current = value;
  return ref.current;
}

export default function Shell() {
  const { notes, notify, dismiss, showMessage } = useNotifications();
  const privateWindow = usePrivateWindow(notify);
  const syncPrivate = privateWindow.sync;

  // --- the tabs ---
  const [tabs, setTabsState] = useState<Tabs | null>(null);
  /** The tabs as of the last change (callbacks read them here, never a render's copy). */
  const tabsRef = useRef<Tabs | null>(null);
  const setTabs = useCallback((next: Tabs) => {
    if (next === tabsRef.current) return;
    tabsRef.current = next;
    setTabsState(next);
  }, []);
  /** Tabs that have been shown: only those are mounted. */
  const shownTabs = useRef(new Set<number>());
  /** What start-up hands the first tab. */
  const boots = useRef(new Map<number, TabBoot>());
  /** A file opened from outside for a tab that is not mounted yet: it takes it when it mounts. */
  const lateLaunches = useRef(new Map<number, { target: LaunchTarget; right: boolean }>());
  const handles = useRef(new Map<number, TabHandle>());
  const handleRefs = useRef(new Map<number, (h: TabHandle | null) => void>());
  const handleRefFor = (id: number) => {
    let ref = handleRefs.current.get(id);
    if (!ref) {
      ref = (h) => {
        if (h) handles.current.set(id, h);
        else handles.current.delete(id);
      };
      handleRefs.current.set(id, ref);
    }
    return ref;
  };
  const activeHandle = useCallback(() => {
    const cur = tabsRef.current;
    return cur ? (handles.current.get(cur.active) ?? null) : null;
  }, []);
  const [screens, setScreens] = useState<Record<number, ShellScreen>>({});
  const reportScreen = useCallback((tab: number, screen: ShellScreen) => setScreens((m) => (m[tab] === screen ? m : { ...m, [tab]: screen })), []);
  const activeScreen: ShellScreen = tabs ? (screens[tabs.active] ?? "booting") : "booting";

  // --- remembering the tabs for the next start ---
  /** False until start-up has answered: the tabs of the last session must not be overwritten before they were read. */
  const sessionReady = useRef(false);
  const lastSaved = useRef<string | null>(null);
  const saveTimer = useRef<number | undefined>(undefined);
  const saveSession = useCallback((): Promise<void> => {
    window.clearTimeout(saveTimer.current);
    const cur = tabsRef.current;
    if (!cur || !sessionReady.current) return Promise.resolve();
    const session = toSession(cur);
    const text = JSON.stringify(session);
    if (text === lastSaved.current) return Promise.resolve();
    lastSaved.current = text;
    return saveTabs(session).then(
      () => undefined,
      (e) => {
        // Not worth a note: the next change saves again, and the tabs on screen are unaffected.
        lastSaved.current = null;
        console.error("save_tabs failed", e);
      },
    );
  }, []);
  useEffect(() => {
    if (!tabs) return;
    window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => void saveSession(), SESSION_SAVE_MS);
  }, [tabs, saveSession]);

  /** Tabs closed in this window, newest last (Ctrl+Shift+T brings the last one back). */
  const closedTabs = useRef<SavedTab[]>([]);
  // --- what the tabs do to the strip ---
  const activate = useCallback(
    (id: number) => {
      const cur = tabsRef.current;
      if (cur) setTabs(activateTab(cur, id));
    },
    [setTabs],
  );
  const newTab = useCallback(() => {
    const cur = tabsRef.current;
    if (cur) setTabs(addTab(cur, null));
  }, [setTabs]);
  const openInNewTab = useCallback(
    (folder: string) => {
      const cur = tabsRef.current;
      if (cur) setTabs(addTab(cur, folder, true));
    },
    [setTabs],
  );
  const closeTab = useCallback(
    (id: number) => {
      const cur = tabsRef.current;
      if (!cur) return;
      const next = withoutTab(cur, id);
      if (next === null) {
        // The last tab: the window closes, by the same road as its own close button (a running
        // save is asked about first, the views and the tabs are saved).
        getCurrentWindow()
          .close()
          .catch((e) => {
            console.error("close failed", e);
            showMessage(errorText(e, "close the window"), true);
          });
        return;
      }
      // A closed tab on a folder can be brought back (Ctrl+Shift+T); one on the start screen is
      // not worth keeping.
      const closing = cur.tabs.find((x) => x.id === id);
      if (closing && closing.left !== null) closedTabs.current = [...closedTabs.current, savedOf(closing)].slice(-CLOSED_TABS_KEPT);
      shownTabs.current.delete(id);
      boots.current.delete(id);
      lateLaunches.current.delete(id);
      handleRefs.current.delete(id);
      setScreens((m) => {
        if (!(id in m)) return m;
        const rest = { ...m };
        delete rest[id];
        return rest;
      });
      setTabs(next);
    },
    [setTabs, showMessage],
  );
  const closeOtherTabs = useCallback(
    (id: number) => {
      // One at a time, by the same road as a single close (each can be brought back).
      for (const other of (tabsRef.current?.tabs ?? []).filter((x) => x.id !== id)) closeTab(other.id);
    },
    [closeTab],
  );
  const reopenTab = useCallback(() => {
    const cur = tabsRef.current;
    const saved = closedTabs.current[closedTabs.current.length - 1];
    if (!cur) return;
    if (!saved) {
      showMessage("No closed tab to bring back.");
      return;
    }
    closedTabs.current = closedTabs.current.slice(0, -1);
    setTabs(reopened(cur, saved));
  }, [setTabs, showMessage]);
  const duplicateTab = useCallback(
    (id: number) => {
      const cur = tabsRef.current;
      if (cur) setTabs(duplicated(cur, id));
    },
    [setTabs],
  );
  const cycleTab = useCallback(
    (by: 1 | -1) => {
      const cur = tabsRef.current;
      if (cur) setTabs(cycled(cur, by));
    },
    [setTabs],
  );
  const moveTabTo = useCallback(
    (id: number, to: number) => {
      const cur = tabsRef.current;
      if (cur) setTabs(moveTab(cur, id, to));
    },
    [setTabs],
  );
  const report = useCallback(
    (tab: number, patch: TabPatch) => {
      const cur = tabsRef.current;
      if (cur) setTabs(patchTab(cur, tab, patch));
    },
    [setTabs],
  );

  /** A file or folder opened from outside: in the tab that shows its folder, else in the active one. */
  const earlyLaunch = useRef<LaunchTarget | null>(null);
  const launch = useCallback(
    (target: LaunchTarget) => {
      const cur = tabsRef.current;
      if (!cur) {
        earlyLaunch.current = target; // start-up has not answered yet
        return;
      }
      const active = activeTab(cur);
      const to = tabShowing(cur, target.folder) ?? { id: active.id, right: active.split && active.rightActive };
      setTabs(activateTab(cur, to.id));
      const handle = handles.current.get(to.id);
      if (handle) handle.launch(target, to.right);
      else lateLaunches.current.set(to.id, { target, right: to.right });
    },
    [setTabs],
  );
  const takeLaunch = useCallback((tab: number) => {
    const late = lateLaunches.current.get(tab) ?? null;
    lateLaunches.current.delete(tab);
    return late;
  }, []);

  // --- start-up: one call decides the tabs and the first screen ---
  const started = useRef(false);
  /** The user did something on the start screen of a slow start-up: what start-up would open is dropped. */
  const movedOn = useRef(false);
  const navigated = useCallback(() => {
    movedOn.current = true;
  }, []);
  useEffect(() => {
    if (started.current) return; // StrictMode runs effects twice; the launch target is take-once
    started.current = true;
    // A slow start (a folder on a sleeping disk) must not leave a blank window: after a moment a
    // start screen shows with "Opening…", and whatever the user opens there wins.
    let note: number | null = null;
    const slow = window.setTimeout(() => {
      setTabs(initialTabs(null));
      note = notify({ text: "Opening…", sticky: true, key: "opening", action: { label: "Cancel", run: navigated } });
    }, SLOW_START_MS);
    const endBoot = () => {
      window.clearTimeout(slow);
      if (note !== null) dismiss(note);
      sessionReady.current = true;
    };
    startupState().then(
      (s) => {
        endBoot();
        // A launch that came in meanwhile is newer.
        if (!earlyLaunch.current) noteLaunch(s.launch);
        syncPrivate(s.privateWindow);
        applyTextScale(s.textScale);
        hiddenRef.current = s.showHidden;
        setShowHiddenState(s.showHidden);
        if (s.cacheMemoryOnly) notify({ text: CACHE_WARNING, sticky: true, key: "cache" });
        const provisional = tabsRef.current;
        if (provisional && movedOn.current) {
          // Nothing shows what start-up listed: its view is given back.
          if (s.open) closeView(BOOT_VIEW).catch((e) => console.error("close_view failed", e));
          return;
        }
        const plan = startupTabs(s, provisional ? provisional.nextId : 1);
        if (plan.boot) boots.current.set(plan.tabs.active, plan.boot);
        setTabs(plan.tabs);
        if (plan.failed) {
          notify({ text: errorText(plan.failed.error, "open the folder", { folder: true }), detail: plan.failed.folder, kind: "error", key: "open" });
        }
        const early = earlyLaunch.current;
        earlyLaunch.current = null;
        if (early) launch(early);
      },
      (e) => {
        endBoot();
        console.error("startup_state failed", e);
        if (!tabsRef.current) setTabs(initialTabs(null));
        showMessage(errorText(e, "restore the last folder"), true);
      },
    );
    // Start-up runs once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The window starts hidden; it is shown once the first real screen has rendered.
  const readySent = useRef(false);
  useEffect(() => {
    if (activeScreen === "booting" || readySent.current) return;
    readySent.current = true;
    appReady().catch((e) => console.error("app_ready failed", e));
  }, [activeScreen]);

  // A closing window destroys the page without unmounting React: save the last views and the tabs
  // first. A running video or sound save is asked about before it is cut off.
  const [closeAsk, setCloseAsk] = useState<string | null>(null);
  const flushBeforeClose = useCallback(
    () => Promise.race([Promise.all([flushAllViewStates(), flushBeforeClosing(), saveSession()]), new Promise((r) => window.setTimeout(r, CLOSE_FLUSH_MS))]),
    [saveSession],
  );
  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;
    getCurrentWindow()
      .onCloseRequested(async (event) => {
        let blocker: string | null = null;
        try {
          blocker = await closeBlockers();
        } catch (e) {
          // Not knowing must not keep the window open.
          console.error("close_blockers failed", e);
        }
        if (blocker) {
          event.preventDefault();
          setCloseAsk(blocker);
          return;
        }
        await flushBeforeClose();
      })
      .then(
        (u) => (live ? (unlisten = u) : u()),
        (e) => console.error("close listener failed", e),
      );
    return () => {
      live = false;
      unlisten?.();
    };
  }, [flushBeforeClose]);

  // The webview's own right-click menu (Back, Refresh, Save as, Print) only in text fields.
  useEffect(() => {
    const onMenu = (e: MouseEvent) => {
      if (!nativeMenuAllowed(e.target as HTMLElement | null, import.meta.env.DEV && e.shiftKey)) e.preventDefault();
    };
    window.addEventListener("contextmenu", onMenu);
    return () => window.removeEventListener("contextmenu", onMenu);
  }, []);

  // --- events from Rust that are not one tab's ---
  useEffect(() => {
    let live = true;
    const unlisten: Array<() => void> = [];
    const keep = (p: Promise<() => void>) =>
      p.then(
        (u) => (live ? unlisten.push(u) : u()),
        (e) => console.error("event listener failed", e),
      );
    // The tab on screen decides whether it can be interrupted (an editor, a file dialog), then
    // hands the target back to `launch` above.
    keep(
      onLaunchTarget((t) => {
        noteLaunch(t);
        const handle = activeHandle();
        if (handle) handle.requestLaunch(t);
        else launch(t);
      }),
    );
    keep(onLibraryChanged((e) => metaStore.moved(e.moved)));
    keep(onTextScale(applyTextScale));
    return () => {
      live = false;
      unlisten.forEach((u) => u());
    };
  }, [activeHandle, launch]);
  useThumbEvents();
  usePaneEvents();

  // --- settings every tab shares ---
  // Hidden files and folders: listed unless turned off (Ctrl+H or the ⋯ menu). The tabs list
  // their folders again when the value changes, so it changes only once Rust has it.
  const [showHidden, setShowHiddenState] = useState(true);
  const hiddenRef = useRef(true);
  const hiddenBusy = useRef(false);
  const toggleHidden = useCallback(() => {
    if (hiddenBusy.current) return;
    hiddenBusy.current = true;
    const next = !hiddenRef.current;
    setShowHidden(next)
      .then(
        () => {
          hiddenRef.current = next;
          setShowHiddenState(next);
          showMessage(next ? "Hidden files and folders are shown" : "Hidden files and folders are not shown");
        },
        (e) => {
          console.error("set_show_hidden failed", e);
          showMessage(errorText(e, "change the setting"), true);
        },
      )
      .finally(() => {
        hiddenBusy.current = false;
      });
  }, [showMessage]);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (!e.ctrlKey || e.altKey || e.shiftKey || e.key.toLowerCase() !== "h") return;
      const t = e.target as HTMLElement | null;
      if (t && ["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName)) return;
      e.preventDefault();
      if (!e.repeat) toggleHidden();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [toggleHidden]);

  // Grid display choices, remembered: "Always show names" and the places sidebar.
  const [gridPrefs, setGridPrefsState] = useState<GridPrefs>({ names: false, places: true, map: false, dates: "off" });
  const gridPrefsRef = useRef(gridPrefs);
  gridPrefsRef.current = gridPrefs;
  useEffect(() => {
    getGridPrefs().then(setGridPrefsState, (e) => console.error("get_grid_prefs failed", e));
  }, []);
  const changeGridPrefs = useCallback(
    (patch: Partial<GridPrefs>) => {
      const was = gridPrefsRef.current;
      const next = { ...was, ...patch };
      gridPrefsRef.current = next;
      setGridPrefsState(next);
      setGridPrefs(next).catch((e) => {
        console.error("set_grid_prefs failed", e);
        gridPrefsRef.current = was;
        setGridPrefsState(was);
        showMessage(errorText(e, "change the setting"), true);
      });
    },
    [showMessage],
  );

  // The sidebar's places; its recent folders follow the folder of the tab on screen.
  const places = useShallowStable(usePlaces(tabs ? tabFolder(activeTab(tabs)) : null, showMessage));

  // --- tab keys: Ctrl+T, Ctrl+W, Ctrl+Shift+T, Ctrl+Tab, Ctrl+Shift+Tab (grid and start screen, no dialog open) ---
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const action = tabKeyAction(e);
      const cur = tabsRef.current;
      if (!action || !cur) return;
      if (document.querySelector('[role="dialog"]') || !(handles.current.get(cur.active)?.tabKeysAllowed() ?? true)) return;
      e.preventDefault();
      e.stopPropagation();
      if (action === "next") cycleTab(1);
      else if (action === "previous") cycleTab(-1);
      else if (e.repeat) return; // a held key opens or closes one tab
      else if (action === "new") newTab();
      else if (action === "reopen") reopenTab();
      else closeTab(cur.active);
    };
    // Capture: no screen takes these keys first.
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [cycleTab, newTab, closeTab, reopenTab]);

  // --- files dragged in from Explorer go to the tab on screen; held over a tab, they bring it up ---
  const explorerOver = useExplorerDrop({
    target: () => activeHandle()?.dropTarget() ?? null,
    onDrop: (paths, target, move) => activeHandle()?.drop(paths, target, move),
    canOpen: () => activeHandle()?.canOpenDrop() ?? false,
    onOpen: (t) => {
      const cur = tabsRef.current;
      if (!cur) return;
      const tab = activeTab(cur);
      handles.current.get(tab.id)?.launch(t, tab.split && tab.rightActive);
    },
  });
  useTabDragHover(activate);

  const manyTabs = (tabs?.tabs.length ?? 0) > 1;
  const canSplit = useSyncExternalStore(subscribeWide, isWide);
  const privateEnabled = privateWindow.enabled;
  const togglePrivate = privateWindow.toggle;
  const ctx = useMemo<ShellContext>(
    () => ({
      notify,
      dismiss,
      showMessage,
      privateWindow: { enabled: privateEnabled, toggle: togglePrivate },
      showHidden,
      toggleHidden,
      gridPrefs,
      changeGridPrefs,
      places,
      manyTabs,
      canSplit,
      launch,
      takeLaunch,
      reportScreen,
      report,
      navigated,
      openInNewTab,
      newTab,
      closeTab,
      reopenTab,
      duplicateTab,
      cycleTab,
    }),
    [
      notify,
      dismiss,
      showMessage,
      privateEnabled,
      togglePrivate,
      showHidden,
      toggleHidden,
      gridPrefs,
      changeGridPrefs,
      places,
      manyTabs,
      canSplit,
      launch,
      takeLaunch,
      reportScreen,
      report,
      navigated,
      openInNewTab,
      newTab,
      closeTab,
      reopenTab,
      duplicateTab,
      cycleTab,
    ],
  );

  if (tabs) shownTabs.current.add(tabs.active);
  return (
    <div className="shell">
      {tabs ? (
        <>
          {/* Under the fullscreen viewer and the editors there are no tabs: they cover the window. */}
          <TabStrip
            tabs={tabs.tabs}
            active={tabs.active}
            hidden={activeScreen === "viewer" || activeScreen === "editor"}
            onActivate={activate}
            onClose={closeTab}
            onNew={newTab}
            onDuplicate={duplicateTab}
            onCloseOthers={closeOtherTabs}
            onReopen={reopenTab}
            onMove={moveTabTo}
          />
          {tabs.tabs.map((tab) =>
            shownTabs.current.has(tab.id) ? (
              <TabView key={tab.id} tab={tab} active={tab.id === tabs.active} boot={boots.current.get(tab.id) ?? null} shell={ctx} handleRef={handleRefFor(tab.id)} />
            ) : null,
          )}
        </>
      ) : (
        <div className="app booting" aria-busy="true" />
      )}
      {explorerOver && activeScreen !== "editor" && (explorerOver.effect !== "open" || activeScreen === "viewer") && (
        <div className="drop-overlay" aria-hidden="true">
          <span>{overText(explorerOver)}</span>
        </div>
      )}
      {closeAsk !== null && (
        <CloseGuard
          reason={closeAsk}
          onKeepWorking={() => setCloseAsk(null)}
          onStopAndClose={async () => {
            try {
              await stopSaves();
            } catch (e) {
              console.error("stop_saves failed", e);
            }
            await flushBeforeClose();
            await getCurrentWindow()
              .destroy()
              .catch((e) => {
                console.error("destroy failed", e);
                showMessage(errorText(e, "close the window"), true);
                setCloseAsk(null);
              });
          }}
        />
      )}
      <ToastStack notes={notes} onDismiss={dismiss} />
    </div>
  );
}
