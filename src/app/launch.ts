import { type TakenLookup, visibleItems } from "../lib/listing";
import type { Entry, FileMeta, Filter, FolderListing, RatingFilter, ViewState } from "../lib/types";
import { samePath } from "./paths";

export interface LaunchPlacement {
  /** Index of the launched file in `files`. */
  index: number;
  /** The visible file list the index refers to. */
  files: Entry[];
  /** Set when the saved filters (type, rating, tag) hid the file: the view must switch to this type filter, rating "any" and no tag (query is cleared). */
  resetFilter: Filter | null;
}

/**
 * Where an Explorer "Open with" file lands in a freshly opened folder. The saved filter is kept when
 * it shows the file; otherwise the view falls back to filter "all" so the file is reachable. The
 * query is always empty after opening a folder. Null when the file is not in the listing at all.
 * `meta` and `taken` must be the lookups the app sorts its own list with, so the index points at
 * the same file in the viewer's list (the "Date taken" sort keeps the open folder's known dates).
 */
export function placeLaunchedFile(
  listing: FolderListing,
  vs: ViewState,
  file: string,
  meta: (path: string) => FileMeta | undefined = () => undefined,
  taken: TakenLookup = () => undefined,
): LaunchPlacement | null {
  const find = (filter: Filter, ratingFilter: RatingFilter, tagFilter: string | null) => {
    const { files } = visibleItems(listing, { sort: vs.sort, sortDesc: vs.sortDesc, filter, query: "", ratingFilter, tagFilter }, meta, taken);
    return { files, index: files.findIndex((f) => samePath(f.path, file)) };
  };
  const saved = find(vs.filter, vs.ratingFilter, vs.tagFilter ?? null);
  if (saved.index >= 0) return { ...saved, resetFilter: null };
  if (vs.filter === "all" && vs.ratingFilter === "any" && !vs.tagFilter) return null;
  const all = find("all", "any", null);
  return all.index >= 0 ? { ...all, resetFilter: "all" } : null;
}
