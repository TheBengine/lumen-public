import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Entry, FolderEntry } from "../lib/types";
import { bandMarks } from "./band";
import { all, clear, extendTo, moved as movedMarks, range, toggle, type Marks } from "./marks";

export interface MarkMods {
  shift: boolean;
  ctrl: boolean;
}

/** What a rubber band started from (Esc puts it back). */
export interface BandBase {
  marks: Marks;
  markMode: boolean;
}

/** Mark mode state for the grid. Folders and any file kind can be marked. Marks reset when `folder` changes. */
export function useMarks(folder: string | null, items: { folders: FolderEntry[]; files: Entry[] }) {
  const [markMode, setMarkMode] = useState(false);
  const markModeRef = useRef(markMode);
  markModeRef.current = markMode;
  const [marks, setMarksState] = useState<Marks>(clear);
  const marksRef = useRef(marks); // synchronous source of truth; state mirrors it for rendering
  // One array per list (not per render): the grid's order (folders first) for ranges and the target set.
  const paths = useMemo(() => [...items.folders, ...items.files].map((f) => f.path), [items]);
  const listed = useRef<string[]>(paths);
  listed.current = paths;

  const apply = useCallback((m: Marks) => {
    marksRef.current = m;
    setMarksState(m);
  }, []);

  const clearMarks = useCallback(() => apply(clear()), [apply]);

  const reset = useCallback(() => {
    clearMarks();
    setMarkMode(false);
  }, [clearMarks]);
  useEffect(reset, [folder, reset]);

  const mark = useCallback(
    (path: string, mods: MarkMods) => {
      setMarkMode(true);
      const m = marksRef.current;
      apply(mods.shift ? range(m, listed.current, path) : toggle(m, path));
    },
    [apply],
  );
  const markAll = useCallback(() => {
    setMarkMode(true);
    apply(all(listed.current));
  }, [apply]);
  /**
   * Shift + arrow keys: marks exactly the tiles from the anchor (where the range started, else
   * `from`, the selection before the key) to `to`.
   */
  const extend = useCallback(
    (from: string, to: string) => {
      setMarkMode(true);
      const m = marksRef.current;
      const anchor = m.anchor !== null && listed.current.includes(m.anchor) ? m.anchor : from;
      apply(extendTo(listed.current, anchor, to));
    },
    [apply],
  );
  /** Files were moved or renamed by Lumen: their marks follow them. */
  const moved = useCallback((pairs: [string, string][]) => apply(movedMarks(marksRef.current, pairs)), [apply]);
  const toggleMode = useCallback(() => {
    if (markMode) reset();
    else setMarkMode(true);
  }, [markMode, reset]);

  // Rubber band: the marks follow the band while it is dragged (Ctrl adds to the marks before it).
  const bandStart = useCallback((): BandBase => ({ marks: marksRef.current, markMode: markModeRef.current }), []);
  const band = useCallback(
    (base: BandBase, hits: string[], additive: boolean) => {
      setMarkMode(true);
      apply(bandMarks(base.marks, hits, additive));
    },
    [apply],
  );
  const bandCancel = useCallback(
    (base: BandBase) => {
      apply(base.marks);
      setMarkMode(base.markMode);
    },
    [apply],
  );

  return { markMode, marks, mark, markAll, extend, moved, toggleMode, clearMarks, reset, setMarkMode, paths, bandStart, band, bandCancel };
}
