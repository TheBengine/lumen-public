// What a tile says on hover (its title): name, size and dates, plus what media info adds.
import type { Entry, FolderEntry, MediaInfo } from "../lib/types";
import { bytesText } from "../viewer/photoInfo";
import { parentOf } from "../app/paths";
import { formatDuration } from "./duration";

const dateTime = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });
/** Taken times are the camera's wall clock stored as UTC (see `MediaInfo.takenMs`). */
const takenDate = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" });

/** "12 Mar 2024, 14:03" for a file time; empty for times before 1980 (unset clocks). */
export function fileTimeText(ms: number): string {
  if (!Number.isFinite(ms) || ms < 315_532_800_000) return "";
  return dateTime.format(new Date(ms));
}

/** Lines of a file tile's tooltip. */
export function fileTooltip(entry: Entry, info?: MediaInfo): string {
  const lines = [entry.name];
  const modified = fileTimeText(entry.modifiedMs);
  lines.push([bytesText(entry.size), modified && `modified ${modified}`].filter(Boolean).join(", "));
  if (info) {
    const extra: string[] = [];
    if (info.width && info.height) extra.push(`${info.width} × ${info.height}`);
    if (info.durationMs !== null && info.durationMs > 0) extra.push(formatDuration(info.durationMs / 1000));
    if (info.takenMs !== null) extra.push(`taken ${takenDate.format(new Date(info.takenMs))}`);
    if (extra.length > 0) lines.push(extra.join(", "));
  }
  return lines.join("\n");
}

/** Lines of a folder tile's tooltip; where it lies tells folders of one name in a search apart. */
export function folderTooltip(entry: FolderEntry): string {
  const modified = fileTimeText(entry.modifiedMs);
  const parent = parentOf(entry.path);
  return [entry.name, parent && `in ${parent}`, modified && `modified ${modified}`].filter(Boolean).join("\n");
}
