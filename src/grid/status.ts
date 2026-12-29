// The grid's status strip: what the folder holds, what is shown, what is marked.
import { bytesText } from "../viewer/photoInfo";

const count = new Intl.NumberFormat(undefined);

const plural = (n: number, one: string, many: string) => `${count.format(n)} ${n === 1 ? one : many}`;

export interface StatusCounts {
  /** In the listing (before filters). */
  files: number;
  folders: number;
  bytes: number;
  /** Shown after the type, rating and name filters. */
  shownFiles: number;
  shownFolders: number;
  shownBytes: number;
  filtered: boolean;
}

/** "2,140 files, 12 folders, 18.40 GB", or "Showing 312 of 2,140 files, 1.2 GB" while filtering. */
export function statusText(c: StatusCounts): string {
  const parts: string[] = [];
  if (c.filtered) {
    parts.push(`Showing ${count.format(c.shownFiles)} of ${plural(c.files, "file", "files")}`);
    if (c.shownFolders > 0) parts.push(plural(c.shownFolders, "folder", "folders"));
    if (c.shownFiles > 0) parts.push(bytesText(c.shownBytes));
  } else {
    parts.push(plural(c.files, "file", "files"));
    if (c.folders > 0) parts.push(plural(c.folders, "folder", "folders"));
    if (c.files > 0) parts.push(bytesText(c.bytes));
  }
  return parts.join(", ");
}

/** "5 marked, 240.0 MB"; with folders "5 marked (2 folders), 240.0 MB", the size being the files' alone. */
export function markedText(marked: number, bytes: number, folders = 0): string {
  if (marked === 0) return "0 marked";
  const head = `${count.format(marked)} marked${folders > 0 ? ` (${plural(folders, "folder", "folders")})` : ""}`;
  return marked > folders ? `${head}, ${bytesText(bytes)}` : head;
}
