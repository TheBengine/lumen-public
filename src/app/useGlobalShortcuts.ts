import { useEffect, useRef } from "react";

export interface Shortcuts {
  /** Ctrl+F (grid only: the search box is hidden under the viewer and the editor). */
  focusSearch(): void;
  focusSearchEnabled: boolean;
  /** Backspace outside text inputs */
  up(): void;
  /** Gate for Backspace; grid screen only. */
  upEnabled: boolean;
  /** Ctrl+Shift+F: "Search library" (not while the editor is open). */
  searchLibrary(): void;
  searchLibraryEnabled: boolean;
  /** Ctrl+Shift+P: private mode on/off (everywhere). */
  togglePrivate(): void;
  /** F5: reload the folder (grid and viewer). */
  refresh(): void;
  refreshEnabled: boolean;
  /** Ctrl+, : settings (everywhere but the editor). */
  openSettings(): void;
  settingsEnabled: boolean;
  /** Ctrl+K: command palette (everywhere but the editor). */
  openPalette(): void;
  paletteEnabled: boolean;
}

export type GlobalAction =
  | "togglePrivate"
  | "searchLibrary"
  | "focusSearch"
  | "up"
  | "refresh"
  | "openSettings"
  | "openPalette";

export interface KeyLike {
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey?: boolean;
  repeat?: boolean;
}

const isTextTarget = (t: EventTarget | null) => {
  const el = t as HTMLElement | null;
  return !!el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName));
};

type Gates = Pick<
  Shortcuts,
  "focusSearchEnabled" | "upEnabled" | "searchLibraryEnabled" | "refreshEnabled" | "settingsEnabled" | "paletteEnabled"
>;

/** Maps a keydown to an app-wide action; null leaves the key to the screen. */
export function globalKeyAction(e: KeyLike, target: EventTarget | null, g: Gates): GlobalAction | null {
  if (e.metaKey) return null;
  const k = e.key.toLowerCase();
  if (e.ctrlKey && !e.altKey && e.shiftKey && k === "p") return "togglePrivate";
  if (e.ctrlKey && !e.altKey && e.shiftKey && k === "f") return g.searchLibraryEnabled ? "searchLibrary" : null;
  if (e.ctrlKey && !e.altKey && !e.shiftKey && k === "f") return g.focusSearchEnabled ? "focusSearch" : null;
  if (e.ctrlKey && !e.altKey && !e.shiftKey && e.key === ",") return g.settingsEnabled ? "openSettings" : null;
  if (e.ctrlKey && !e.altKey && !e.shiftKey && k === "k") return g.paletteEnabled ? "openPalette" : null;
  if (e.key === "F5" && !e.ctrlKey && !e.altKey && !e.shiftKey) return g.refreshEnabled ? "refresh" : null;
  // Ctrl+L, Alt+D and F4 (the address field) belong to the grid's frame: app/browseKeys.ts.
  if (e.key === "Backspace" && !e.ctrlKey && !e.altKey && !isTextTarget(target)) return g.upEnabled ? "up" : null;
  return null;
}

/**
 * Keys the webview would otherwise act on itself (find, reload, print, select all page text) even
 * where Lumen does not use them. Text fields keep Ctrl+A.
 */
export function swallowsBrowserKey(e: KeyLike, target: EventTarget | null): boolean {
  const k = e.key.toLowerCase();
  if (e.key === "F5") return true;
  if (e.ctrlKey && !e.altKey && k === "a") return !isTextTarget(target);
  return e.ctrlKey && !e.altKey && (k === "f" || k === "p" || k === "r" || k === "k" || k === "l" || e.key === ",");
}

/** The single place for app-wide key shortcuts. Grid-local keys live in the grid (Task 12). */
export function useGlobalShortcuts(handlers: Shortcuts) {
  const ref = useRef(handlers);
  ref.current = handlers;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const action = globalKeyAction(e, e.target, ref.current);
      if (!action) {
        // Find, print and reload of the webview itself never run, also where Lumen does not use the
        // key (a second guard: Rust turns the webview's browser keys off at start).
        if (swallowsBrowserKey(e, e.target)) e.preventDefault();
        return;
      }
      e.preventDefault();
      if (e.repeat && action !== "up") return;
      ref.current[action]();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}
