import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";
import { onDragKeys, onFileDrop, type DragKeys } from "./api";
import { folderName } from "./batch";
import { collectDropRects, dropEffect, dropHitAt, dropTargetAt, type DropRect } from "./dragTargets";
import type { LaunchTarget } from "../lib/types";

const OVER_CLASS = "drop-over";

function highlight(path: string | null) {
  for (const el of document.querySelectorAll<HTMLElement>(`.${OVER_CLASS}`)) el.classList.remove(OVER_CLASS);
  if (path === null) return;
  for (const el of document.querySelectorAll<HTMLElement>("[data-drop-path]")) {
    if (el.dataset.dropPath === path) el.classList.add(OVER_CLASS);
  }
}

/** A drag of Lumen's own tiles that is running now (a Windows drag started by `dragOut`). */
let own: { source: string; dragged: readonly string[]; target: string | null; droppedHere: boolean } | null = null;

/** How long after the drag call returns its drop event may still arrive. */
const DROP_EVENT_GRACE_MS = 200;

/**
 * Marks the start of a drag of Lumen's own tiles (`dragged`) out of the folder `source`. While it
 * runs, drops on Lumen are not treated as files from Explorer: only its folder tiles and
 * breadcrumb segments (`[data-drop-path]`) take them, never the source folder or a dragged folder
 * itself. Call `end()` when the drag call returned: it resolves to the folder the files were
 * dropped on (null: none) and whether they were dropped on Lumen at all.
 */
export function beginOwnDrag(
  source: string,
  dragged: readonly string[] = [],
): { end(): Promise<{ target: string | null; droppedHere: boolean }> } {
  const state = { source, dragged, target: null as string | null, droppedHere: false };
  own = state;
  return {
    end: () =>
      new Promise((resolve) =>
        window.setTimeout(() => {
          if (own === state) own = null;
          highlight(null);
          resolve({ target: state.target, droppedHere: state.droppedHere });
        }, DROP_EVENT_GRACE_MS),
      ),
  };
}

/** The drop target under a drag event's position (physical pixels); `excluded` never are. */
function targetUnder(position: { x: number; y: number }, excluded: string | readonly string[]): string | null {
  const scale = window.devicePixelRatio || 1;
  return dropTargetAt(position.x / scale, position.y / scale, collectDropRects(), excluded);
}

/** As `targetUnder`, but the whole target (a pane of the open folder, a tab). */
function hitUnder(position: { x: number; y: number }): DropRect | null {
  const scale = window.devicePixelRatio || 1;
  return dropHitAt(position.x / scale, position.y / scale, collectDropRects(), "");
}

/**
 * The folder a drop from Explorer at `position` goes into, when it is not simply the open one
 * (`open`, null when the screen takes no files): a folder tile, a breadcrumb segment, a sidebar
 * row or the other pane, and a tab even where the screen itself takes nothing.
 */
function folderUnder(position: { x: number; y: number }, open: string | null): string | null {
  const hit = hitUnder(position);
  if (!hit || hit.self) return null;
  return open !== null || hit.always ? hit.path : null;
}

/** What a drag of Lumen's own tiles may not drop on. */
const ownExcluded = (o: NonNullable<typeof own>) => [o.source, ...o.dragged];

export interface ExplorerOver {
  /** "open": nothing can be moved or copied here; the drop opens the first item. */
  effect: "move" | "copy" | "open";
  /** The folder tile or breadcrumb segment under the pointer; null = the open folder. */
  folder: string | null;
}

/** "Move here", "Copy to Ferie", "Open". */
export function overText(over: ExplorerOver): string {
  if (over.effect === "open") return "Open";
  const verb = over.effect === "move" ? "Move" : "Copy";
  return over.folder === null ? `${verb} here` : `${verb} to ${folderName(over.folder)}`;
}

interface Options {
  /** The open folder files can be dropped into, or null when dropping isn't possible right now. */
  target(): string | null;
  /** Whether a drop opens what was dropped instead (the viewer, the start screen). */
  canOpen?(): boolean;
  /** Opens the first dropped item (a folder, or a file in its folder). */
  onOpen?(target: LaunchTarget): void;
  onDrop(paths: string[], target: string, move: boolean): void;
}

/**
 * Files dragged in from Explorer, with Explorer's rules: from the same drive they move, from
 * another drive they are copied, Shift moves and Ctrl copies. A drop on a folder tile or a
 * breadcrumb segment goes into that folder, anywhere else into the open folder. The keys are read
 * by Rust (Lumen gets no key events while Explorer has the focus), which also allows exactly the
 * dropped paths. Mounted once for the window: `target` and the callbacks are those of the tab on
 * screen.
 */
export function useExplorerDrop({ target, onDrop, canOpen, onOpen }: Options) {
  const [over, setOver] = useState<ExplorerOver | null>(null);
  const opts = useRef({ target, onDrop, canOpen, onOpen });
  opts.current = { target, onDrop, canOpen, onOpen };

  useEffect(() => {
    const keys: DragKeys = { shift: false, ctrl: false };
    let first: string | null = null;
    let at: { x: number; y: number } | null = null;
    const show = () => {
      const open = opts.current.target();
      const folder = first !== null && at !== null ? folderUnder(at, open) : null;
      if (open === null && folder === null && first !== null && at !== null && opts.current.canOpen?.()) {
        highlight(null);
        setOver((o) => (o?.effect === "open" ? o : { effect: "open", folder: null }));
        return;
      }
      const into = folder ?? open;
      if (into === null || first === null || at === null) {
        setOver(null);
        highlight(null);
        return;
      }
      highlight(folder);
      const effect = dropEffect(first, into, keys);
      setOver((o) => (o && o.effect === effect && o.folder === folder ? o : { effect, folder }));
    };
    const unlisteners: (() => void)[] = [];
    let live = true;
    const keep = (p: Promise<() => void>, what: string) =>
      p.then(
        (u) => (live ? unlisteners.push(u) : u()),
        (err) => console.error(`listening for ${what} failed`, err),
      );

    keep(
      getCurrentWebview().onDragDropEvent((event) => {
        const p = event.payload;
        if (own) {
          // Lumen's own files: only its folders take them, never "copy into the open folder".
          setOver(null);
          if (p.type === "leave") highlight(null);
          else if (p.type === "drop") {
            own.target = targetUnder(p.position, ownExcluded(own));
            own.droppedHere = true;
            highlight(null);
          } else highlight(targetUnder(p.position, ownExcluded(own)));
          return;
        }
        if (p.type === "enter") {
          first = p.paths[0] ?? null;
          at = p.position;
          show();
        } else if (p.type === "over") {
          at = p.position;
          show();
        } else {
          // "leave", or "drop" (handled by the file-drop event from Rust, which has the keys).
          first = null;
          at = null;
          setOver(null);
          highlight(null);
        }
      }),
      "file drags",
    );
    keep(
      onDragKeys((k) => {
        keys.shift = k.shift;
        keys.ctrl = k.ctrl;
        show();
      }),
      "drag keys",
    );
    keep(
      onFileDrop((drop) => {
        setOver(null);
        highlight(null);
        first = null;
        at = null;
        if (own || drop.paths.length === 0) return;
        const open = opts.current.target();
        const folder = folderUnder({ x: drop.x, y: drop.y }, open) ?? open;
        if (folder === null) {
          if (drop.open && opts.current.canOpen?.()) opts.current.onOpen?.(drop.open);
          return;
        }
        opts.current.onDrop(drop.paths, folder, dropEffect(drop.paths[0], folder, drop) === "move");
      }),
      "file drops",
    );
    return () => {
      live = false;
      for (const u of unlisteners) u();
    };
  }, []);

  return over;
}
