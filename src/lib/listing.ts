import type { Entry, FileMeta, Filter, FolderChange, FolderEntry, FolderListing, RatingFilter, SortKey } from "./types";

// Names compare by the order key Rust computed once per entry (Explorer order: case and accents
// ignored, numbers by value), so sorting a big folder is plain string compares, no collator.
const plain = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
const byName = (a: { sortKey: string; name: string }, b: { sortKey: string; name: string }) =>
  plain(a.sortKey, b.sortKey) || plain(a.name, b.name);

export interface ViewOptions {
  sort: SortKey;
  sortDesc: boolean;
  filter: Filter;
  query: string;
  ratingFilter: RatingFilter;
  /** Only files with this tag (any case); null or absent: every file. */
  tagFilter?: string | null;
}

/** Looks up a file's meta by path; undefined means unrated, not rejected. */
export type MetaLookup = (path: string) => FileMeta | undefined;
/** A file's "Date taken" sort key by path; undefined while it is not known (the modified time stands in). */
export type TakenLookup = (path: string) => number | undefined;

function passesRating(f: RatingFilter, m: FileMeta | undefined): boolean {
  const stars = m?.stars ?? 0;
  const rejected = m?.rejected ?? false;
  switch (f) {
    case "any": return true;
    case "rejected": return rejected;
    case "unrated": return stars === 0 && !rejected;
    default: return !rejected && stars >= Number(f);
  }
}

function compareFiles(sort: SortKey, meta: MetaLookup, taken: TakenLookup): (a: Entry, b: Entry) => number {
  switch (sort) {
    case "modified": return (a, b) => a.modifiedMs - b.modifiedMs || byName(a, b);
    case "taken": return (a, b) => (taken(a.path) ?? a.modifiedMs) - (taken(b.path) ?? b.modifiedMs) || byName(a, b);
    case "size": return (a, b) => a.size - b.size || byName(a, b);
    case "type": return (a, b) => plain(a.kind, b.kind) || plain(a.ext, b.ext) || byName(a, b);
    case "rating":
      // Rejected last, then stars descending, then name.
      return (a, b) => {
        const ma = meta(a.path);
        const mb = meta(b.path);
        return (
          Number(ma?.rejected ?? false) - Number(mb?.rejected ?? false) ||
          (mb?.stars ?? 0) - (ma?.stars ?? 0) ||
          byName(a, b)
        );
      };
    default: return byName;
  }
}

/** A listing in display order, with each name lower-cased once (for the name search). */
export interface SortedListing {
  folders: FolderEntry[];
  files: Entry[];
  folderNames: string[];
  fileNames: string[];
  /** Bytes of all files in the listing. */
  totalBytes: number;
}

/**
 * Sorts a listing for display (folders by name first; `sortDesc` only reverses files). The
 * backend lists in natural name order already, so the name sort only confirms it. Run this
 * when the listing or the sort changes, not per keystroke: `filterItems` does the rest.
 */
export function sortItems(
  listing: FolderListing,
  sort: SortKey,
  sortDesc: boolean,
  meta: MetaLookup = () => undefined,
  taken: TakenLookup = () => undefined,
): SortedListing {
  const folders = [...listing.folders].sort(byName);
  const files = [...listing.files].sort(compareFiles(sort, meta, taken));
  if (sortDesc) files.reverse();
  let totalBytes = 0;
  const fileNames = files.map((f) => {
    totalBytes += f.size;
    return f.name.toLowerCase();
  });
  return { folders, files, folderNames: folders.map((f) => f.name.toLowerCase()), fileNames, totalBytes };
}

export interface FilteredItems {
  folders: FolderEntry[];
  files: Entry[];
  /** Bytes of the files shown. */
  bytes: number;
}

/** The type, name and rating filters over a sorted listing (keeps its order). */
export function filterItems(sorted: SortedListing, opts: Omit<ViewOptions, "sort" | "sortDesc">, meta: MetaLookup = () => undefined): FilteredItems {
  const q = opts.query.trim().toLowerCase();
  const anyKind = opts.filter === "all";
  const anyRating = opts.ratingFilter === "any";
  const tag = opts.tagFilter ? opts.tagFilter.toLowerCase() : null;
  if (q === "" && anyKind && anyRating && tag === null) return { folders: sorted.folders, files: sorted.files, bytes: sorted.totalBytes };
  const folders = q === "" ? sorted.folders : sorted.folders.filter((_, i) => sorted.folderNames[i].includes(q));
  const files: Entry[] = [];
  let bytes = 0;
  for (let i = 0; i < sorted.files.length; i++) {
    const f = sorted.files[i];
    if (!anyKind && f.kind !== opts.filter) continue;
    if (q !== "" && !sorted.fileNames[i].includes(q)) continue;
    if (!anyRating && !passesRating(opts.ratingFilter, meta(f.path))) continue;
    if (tag !== null && !(meta(f.path)?.tags ?? []).some((t) => t.toLowerCase() === tag)) continue;
    files.push(f);
    bytes += f.size;
  }
  return { folders, files, bytes };
}

/** Filtered and sorted view. Folders always come first, name ascending; `sortDesc` only reverses files. */
export function visibleItems(
  listing: FolderListing,
  opts: ViewOptions,
  meta: MetaLookup = () => undefined,
  taken: TakenLookup = () => undefined,
): { folders: FolderEntry[]; files: Entry[] } {
  const { folders, files } = filterItems(sortItems(listing, opts.sort, opts.sortDesc, meta, taken), opts, meta);
  return { folders, files };
}

const norm = (p: string) => p.replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();

function isDirectChild(folder: string, path: string): boolean {
  const p = norm(path);
  const i = p.lastIndexOf("\\");
  return i >= 0 && p.slice(0, i) === folder;
}

/** True when the change touched subfolders or may have lost changes, which `applyChange` cannot apply: the caller must rescan. */
export function needsRescan(change: FolderChange): boolean {
  return change.foldersChanged || change.rescan === true;
}

/**
 * Applies a watcher batch to a listing (pure). `added` is an upsert by path (a file deleted and
 * recreated within one debounce window arrives only as `added`), `removed` deletes by path,
 * `modified` replaces by path; paths never duplicate. Entries outside `listing.path` (a stale batch
 * from the previous folder's watcher) are ignored. Folders are returned unchanged even when
 * `foldersChanged` is set; use `needsRescan(change)` to decide whether to reopen the folder.
 */
export function applyChange(listing: FolderListing, change: FolderChange): FolderListing {
  const folder = norm(listing.path);
  const map = new Map<string, Entry>();
  for (const f of listing.files) map.set(norm(f.path), f);
  for (const p of change.removed) if (isDirectChild(folder, p)) map.delete(norm(p));
  for (const e of [...change.added, ...change.modified]) {
    if (isDirectChild(folder, e.path)) map.set(norm(e.path), e);
  }
  return { ...listing, files: [...map.values()] };
}
