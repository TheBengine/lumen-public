// Date headings in the grid: where each day or month starts in a list sorted by a date, and what
// its heading says (pure; tested).
import type { TakenLookup } from "../lib/listing";
import type { DateSplit, Entry, SortKey } from "../lib/types";

export interface Section {
  /** Index in the files of the first one under the heading. */
  start: number;
  label: string;
}

/** Sorts that put the files in date order, so they can be split by date. */
export const isDateSort = (sort: SortKey) => sort === "modified" || sort === "taken";

/** Times before 1980 are unset clocks (as in tileInfo.ts). */
const EARLIEST_MS = 315_532_800_000;

const formats = (timeZone?: string) => ({
  day: new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long", year: "numeric", timeZone }),
  month: new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric", timeZone }),
});
const local = formats();
/** Taken times are the camera's wall clock stored as UTC. */
const wallClock = formats("UTC");

/** "Today" and "Yesterday" in the language the dates are written in. */
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });

const capital = (s: string) => s.charAt(0).toLocaleUpperCase() + s.slice(1);

/**
 * The headings for `files`, which are in the order of `sort`: one for each run of files from the
 * same day or month. Empty when the split is off or the order is not by date.
 */
export function dateSections(files: readonly Entry[], sort: SortKey, split: DateSplit, taken: TakenLookup, now = new Date()): Section[] {
  if (split === "off" || !isDateSort(sort)) return [];
  const byTaken = sort === "taken";
  const dayKey = (y: number, m: number, d: number) => (split === "day" ? (y * 12 + m) * 32 + d : y * 12 + m);
  const today = dayKey(now.getFullYear(), now.getMonth(), now.getDate());
  const before = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  const yesterday = dayKey(before.getFullYear(), before.getMonth(), before.getDate());
  const out: Section[] = [];
  let last: number | null = null;
  const date = new Date(0);
  files.forEach((f, i) => {
    const ms = byTaken ? (taken(f.path) ?? f.modifiedMs) : f.modifiedMs;
    date.setTime(ms);
    const known = ms >= EARLIEST_MS && !Number.isNaN(date.getTime());
    const key = !known
      ? -1
      : byTaken
        ? dayKey(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate())
        : dayKey(date.getFullYear(), date.getMonth(), date.getDate());
    if (key === last) return;
    last = key;
    const label = !known
      ? "No date"
      : split === "day" && key === today
        ? capital(relative.format(0, "day"))
        : split === "day" && key === yesterday
          ? capital(relative.format(-1, "day"))
          : capital((byTaken ? wallClock : local)[split].format(date));
    out.push({ start: i, label });
  });
  return out;
}
