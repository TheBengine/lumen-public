// Wording and lists of the places sidebar (pure; tested).
import { norm } from "../app/paths";
import type { Drive, Place } from "../lib/api";
import { bytesText } from "../viewer/photoInfo";

/** "Photos (D:)", or "D:" for a drive without a label; network drives say so. */
export function driveLabel(d: Drive): string {
  const letter = d.path.replace(/\\$/, "");
  if (d.label) return `${d.label} (${letter})`;
  if (d.kind === "network") return `Network drive (${letter})`;
  if (d.kind === "removable") return `Removable (${letter})`;
  if (d.kind === "optical") return `Optical drive (${letter})`;
  return letter;
}

/** "120 GB free of 500 GB", or "" when the drive did not say. */
export function driveSpace(d: Drive): string {
  if (d.freeBytes === null || d.totalBytes === null || d.totalBytes === 0) return "";
  return `${bytesText(d.freeBytes)} free of ${bytesText(d.totalBytes)}`;
}

/** Whether `path` is the open folder. */
export const isCurrent = (path: string, folder: string | null) => folder !== null && norm(path) === norm(folder);

/** Recent folders worth listing: not the open one, not already pinned, no repeats, newest first. */
export function recentPlaces(recent: string[], folder: string | null, pinned: Place[], limit = 5): Place[] {
  const skip = new Set(pinned.map((p) => norm(p.path)));
  if (folder) skip.add(norm(folder));
  const out: Place[] = [];
  for (const path of recent) {
    const k = norm(path);
    if (skip.has(k)) continue;
    skip.add(k);
    const parts = path.replace(/\\+$/, "").split("\\");
    out.push({ path, label: parts[parts.length - 1] || path });
    if (out.length >= limit) break;
  }
  return out;
}

/** Whether `folder` is pinned. */
export const isPinned = (pinned: Place[], folder: string | null) => folder !== null && pinned.some((p) => norm(p.path) === norm(folder));
