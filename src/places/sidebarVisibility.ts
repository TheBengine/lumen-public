import { useCallback, useEffect, useState, useSyncExternalStore } from "react";

/** Below this width the sidebar would squeeze the grid: it opens over the grid instead (app.css). */
export const NARROW_QUERY = "(max-width: 720px)";

export interface SidebarVisibility {
  /** The sidebar is on screen (the Places button shows this as pressed). */
  shown: boolean;
  /** It lies over the grid (narrow window) rather than beside it. */
  overlay: boolean;
}

/**
 * Where the sidebar is. A wide window follows the remembered setting (`places.open`); a narrow one
 * shows it over the grid only while it was opened there, and leaves the setting alone.
 */
export function sidebarVisibility(saved: boolean, narrow: boolean, overlayOpen: boolean): SidebarVisibility {
  return narrow ? { shown: overlayOpen, overlay: true } : { shown: saved, overlay: false };
}

function subscribeNarrow(onChange: () => void) {
  const mq = window.matchMedia(NARROW_QUERY);
  mq.addEventListener("change", onChange);
  return () => mq.removeEventListener("change", onChange);
}
const isNarrow = () => window.matchMedia(NARROW_QUERY).matches;

/**
 * The sidebar's visibility and its toggle (Ctrl+B, the Places button): in a wide window the toggle
 * changes the remembered setting, in a narrow one it opens or closes the overlay. `closeOverlay`
 * is for a choice made in the overlay (it gives the grid its room back).
 */
export function useSidebarVisibility(saved: boolean, toggleSaved: () => void) {
  const narrow = useSyncExternalStore(subscribeNarrow, isNarrow);
  const [overlayOpen, setOverlayOpen] = useState(false);
  // Widening the window ends the overlay; the remembered setting decides again.
  useEffect(() => {
    if (!narrow) setOverlayOpen(false);
  }, [narrow]);
  const toggle = useCallback(() => {
    if (isNarrow()) setOverlayOpen((o) => !o);
    else toggleSaved();
  }, [toggleSaved]);
  const closeOverlay = useCallback(() => setOverlayOpen(false), []);
  return { ...sidebarVisibility(saved, narrow, overlayOpen), toggle, closeOverlay };
}
