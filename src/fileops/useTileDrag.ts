import { useCallback, useEffect, useRef } from "react";
import { dragStarted } from "./dragTargets";

interface Options {
  /** The files a drag starting on `path` moves: the target set when `path` is part of it. */
  filesFor(path: string): string[];
  /** The press became a drag: it continues as a Windows drag (see `ownDrag` in useExplorerDrop). */
  onDrag(paths: string[]): void;
}

/**
 * Starts tile drags: a press on a tile becomes a drag after 6 px, and from then on it is a real
 * Windows drag, exactly like dragging files in Explorer. It can be dropped on other programs, on
 * the desktop or taskbar, and on Lumen's own folder tiles and breadcrumb segments.
 */
export function useTileDrag({ filesFor, onDrag }: Options) {
  const opts = useRef({ filesFor, onDrag });
  opts.current = { filesFor, onDrag };
  const cleanup = useRef<(() => void) | null>(null);

  useEffect(() => () => cleanup.current?.(), []);

  const start = useCallback((e: React.PointerEvent, path: string) => {
    if (e.button !== 0 || e.shiftKey || e.altKey) return;
    cleanup.current?.();
    const x0 = e.clientX;
    const y0 = e.clientY;

    const finish = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      cleanup.current = null;
    };
    const move = (ev: PointerEvent) => {
      if (!dragStarted(ev.clientX - x0, ev.clientY - y0)) return;
      finish();
      const paths = opts.current.filesFor(path);
      if (paths.length > 0) opts.current.onDrag(paths);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    cleanup.current = finish;
  }, []);

  return { start };
}
