// Which files are cut (waiting to be moved by a paste). The Windows clipboard is the truth: Rust
// follows it (fileops/cut_watch.rs) and sends the list whenever it changes, whoever changed it.
// Tiles ask per path, so a folder of 2,000 files costs one Set lookup per tile.
import { norm } from "../app/paths";

let cut: ReadonlySet<string> = new Set();
const byPath = new Map<string, Set<() => void>>();

export const cutStore = {
  /** Whether `path` is cut now. */
  has(path: string): boolean {
    return cut.size > 0 && cut.has(norm(path));
  },
  /** Replaces the cut list; only the paths whose state changed are told. */
  set(paths: string[]) {
    const next = new Set(paths.map(norm));
    const before = cut;
    cut = next;
    for (const key of before) if (!next.has(key)) byPath.get(key)?.forEach((l) => l());
    for (const key of next) if (!before.has(key)) byPath.get(key)?.forEach((l) => l());
  },
  /** `l` is called when `path` becomes cut or stops being cut. */
  subscribe(l: () => void, path: string) {
    const key = norm(path);
    let set = byPath.get(key);
    if (!set) byPath.set(key, (set = new Set()));
    set.add(l);
    return () => {
      set.delete(l);
      if (set.size === 0 && byPath.get(key) === set) byPath.delete(key);
    };
  },
};

export interface CutApi {
  /** The cut list now. */
  cutFiles(): Promise<string[]>;
  /** Every later change of it. */
  onCutFiles(cb: (paths: string[]) => void): Promise<() => void>;
}

/**
 * Feeds the store: listens first, then asks what is cut already (files cut in Explorer before
 * Lumen started). A change that arrives before that answer wins over it. Returns the stop function.
 */
export function followCutFiles(api: CutApi, onError: (what: string, e: unknown) => void): () => void {
  let live = true;
  let heard = false;
  let unlisten: (() => void) | null = null;
  api
    .onCutFiles((paths) => {
      if (!live) return;
      heard = true;
      cutStore.set(paths);
    })
    .then(
      (u) => {
        if (!live) return u();
        unlisten = u;
        api.cutFiles().then(
          (paths) => {
            if (live && !heard) cutStore.set(paths);
          },
          (e) => onError("cut_files", e),
        );
      },
      (e) => onError("cut-files listener", e),
    );
  return () => {
    live = false;
    unlisten?.();
    unlisten = null;
  };
}
