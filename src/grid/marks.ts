import { isEditableImage } from "../lib/editable";
export type Marks = { set: ReadonlySet<string>; anchor: string | null };

export const clear = (): Marks => ({ set: new Set(), anchor: null });

export function toggle(m: Marks, path: string): Marks {
  const set = new Set(m.set);
  if (!set.delete(path)) set.add(path);
  return { set, anchor: path };
}

/** Adds the paths from the anchor to `path`, inclusive, in list order (either direction). */
export function range(m: Marks, paths: string[], path: string): Marks {
  const to = paths.indexOf(path);
  const from = m.anchor === null ? -1 : paths.indexOf(m.anchor);
  const set = new Set(m.set);
  if (to < 0 || from < 0) {
    set.add(path);
    return { set, anchor: path };
  }
  for (let i = Math.min(from, to); i <= Math.max(from, to); i++) set.add(paths[i]);
  return { set, anchor: path };
}

export const all = (paths: string[]): Marks => ({ set: new Set(paths), anchor: paths.length ? paths[paths.length - 1] : null });

/** Marked paths that are among the visible file paths, in the order of `filePaths`. */
export const visibleMarked = (m: Marks, filePaths: string[]): string[] => filePaths.filter((p) => m.set.has(p));

/** The images among `paths` the editor can open (not video, sound, TIFF or camera raw). */
export const imagesOnly = (paths: string[], files: ReadonlyArray<{ path: string; kind: string; ext: string }>): string[] => {
  const images = new Set(files.filter(isEditableImage).map((f) => f.path));
  return paths.filter((p) => images.has(p));
};

/**
 * What a click (or Ctrl+click) on a grid cell does. In mark mode, or with Ctrl, a file of any kind
 * is marked; a folder does nothing in mark mode (opening it would drop the marks: leave mark mode
 * first). Otherwise the cell opens.
 */
export function clickAction(cell: "file" | "folder", markMode: boolean, ctrl: boolean): "mark" | "open" | "none" {
  if (cell === "file" && (markMode || ctrl)) return "mark";
  if (markMode && cell === "folder") return "none";
  return "open";
}

/** Marks after files were moved or renamed (`[from, to]` pairs): marked paths and the anchor follow. */
export function moved(m: Marks, pairs: [string, string][]): Marks {
  if (pairs.length === 0) return m;
  const to = new Map(pairs);
  let changed = false;
  const set = new Set<string>();
  for (const p of m.set) {
    const n = to.get(p);
    if (n !== undefined && n !== p) changed = true;
    set.add(n ?? p);
  }
  const anchor = m.anchor !== null ? (to.get(m.anchor) ?? m.anchor) : null;
  if (!changed && anchor === m.anchor) return m;
  return { set, anchor };
}

/**
 * Exactly the paths from `anchor` to `path` (inclusive, list order), as Shift + arrow keys select
 * in Explorer: moving back shrinks the range. The anchor stays where the range started.
 */
export function extendTo(paths: string[], anchor: string, path: string): Marks {
  const from = paths.indexOf(anchor);
  const to = paths.indexOf(path);
  if (from < 0 || to < 0) return { set: new Set([path]), anchor: path };
  const set = new Set<string>();
  for (let i = Math.min(from, to); i <= Math.max(from, to); i++) set.add(paths[i]);
  return { set, anchor };
}
