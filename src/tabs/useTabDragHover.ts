import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef } from "react";

/** Files held over a tab this long bring that tab to the front, as in Explorer. */
export const TAB_HOVER_MS = 600;

export interface TabRect {
  id: number;
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** The tab under (x, y), or null. */
export function tabAt(x: number, y: number, rects: readonly TabRect[]): number | null {
  for (const r of rects) if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return r.id;
  return null;
}

/**
 * Follows a drag over the tabs: `hover(id)` is called once the pointer has stayed on tab `id` for
 * `TAB_HOVER_MS`, `hover(null)` when it moves to another tab, off the tabs, or the drag ends.
 * Pure, so the timing is testable; `now` is in milliseconds.
 */
export function hoverTracker(onStay: (id: number) => void, ms = TAB_HOVER_MS) {
  let over: number | null = null;
  let since = 0;
  let fired = false;
  return {
    /** The pointer is over tab `id` (null: over none, or the drag ended) at time `now`. */
    at(id: number | null, now: number) {
      if (id !== over) {
        over = id;
        since = now;
        fired = false;
      }
      if (over !== null && !fired && now - since >= ms) {
        fired = true;
        onStay(over);
      }
    },
  };
}

function tabRects(): TabRect[] {
  return [...document.querySelectorAll<HTMLElement>("[data-tab-id]")].flatMap((el) => {
    const b = el.getBoundingClientRect();
    if (b.width <= 0 || b.height <= 0) return [];
    return [{ id: Number(el.dataset.tabId), left: b.left, top: b.top, right: b.right, bottom: b.bottom }];
  });
}

/**
 * While files are dragged over the window (from Explorer, or Lumen's own tiles: both are Windows
 * drags), holding them over a tab for 0.6 s shows that tab, so they can be dropped into a folder
 * there. Windows sends "over" only while the pointer moves, so a timer checks the last position.
 */
export function useTabDragHover(onStay: (id: number) => void) {
  const stay = useRef(onStay);
  stay.current = onStay;
  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;
    let timer: number | undefined;
    let last: { x: number; y: number } | null = null;
    const tracker = hoverTracker((id) => stay.current(id));
    const check = () => {
      const scale = window.devicePixelRatio || 1;
      tracker.at(last ? tabAt(last.x / scale, last.y / scale, tabRects()) : null, performance.now());
    };
    const stop = () => {
      window.clearInterval(timer);
      timer = undefined;
      last = null;
      check();
    };
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const p = event.payload;
        if (p.type === "enter" || p.type === "over") {
          last = p.position;
          check();
          timer ??= window.setInterval(check, 100);
        } else stop();
      })
      .then(
        (u) => (live ? (unlisten = u) : u()),
        (e) => console.error("listening for drags over the tabs failed", e),
      );
    return () => {
      live = false;
      unlisten?.();
      window.clearInterval(timer);
    };
  }, []);
}
