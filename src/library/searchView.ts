import type { Entry, FolderEntry, FolderListing, SearchQuery } from "../lib/types";

/**
 * A library search shows its hits as a folder-like "search view". Its listing path starts with this
 * prefix, which no Windows path can (a colon is only valid after a drive letter).
 */
export const SEARCH_PREFIX = "search:";

export const isSearchPath = (path: string | null | undefined): boolean => !!path && path.startsWith(SEARCH_PREFIX);

/** The open folder, or null in a search view (no paste, drops or watcher there). */
export const realFolder = (path: string | null | undefined): string | null => (path && !isSearchPath(path) ? path : null);

/** A stable listing path for a query, so view state and caches are per search. */
export function searchPath(q: SearchQuery): string {
  return `${SEARCH_PREFIX}${JSON.stringify([q.text.trim(), q.minStars ?? 0, q.rejected, q.unrated])}`;
}

/** The query a search view's path was made from, so Back can run it again. */
export function queryOf(path: string): SearchQuery {
  const [text, minStars, rejected, unrated] = JSON.parse(path.slice(SEARCH_PREFIX.length)) as [string, number, boolean, boolean];
  return { text, minStars: minStars || null, rejected, unrated };
}

/** What the breadcrumb shows after "Search:". */
export function queryLabel(q: SearchQuery): string {
  const parts: string[] = [];
  if (q.text.trim()) parts.push(q.text.trim());
  if (q.minStars) parts.push(`★ ${q.minStars}+`);
  if (q.rejected) parts.push("Rejected");
  if (q.unrated) parts.push("Unrated");
  return parts.length > 0 ? parts.join(" · ") : "All known files";
}

export function searchListing(q: SearchQuery, folders: FolderEntry[], files: Entry[]): FolderListing {
  return { path: searchPath(q), folders, files };
}
