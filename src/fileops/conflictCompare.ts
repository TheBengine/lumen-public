import { invoke } from "@tauri-apps/api/core";
import { bytesText } from "../viewer/photoInfo";

/** One side of a conflict (Rust `compare::Side`). */
export interface ConflictSide {
  size: number;
  modifiedMs: number | null;
  width: number | null;
  height: number | null;
  isFolder: boolean;
}

export interface Comparison {
  incoming: ConflictSide;
  existing: ConflictSide;
  /** The same bytes. */
  identical: boolean;
}

/** Both sides of a conflict the last batch reported (Rust refuses any other pair). */
export const compareConflict = (from: string, existing: string) => invoke<Comparison>("compare_conflict", { from, existing });

export interface CompareRow {
  label: string;
  existing: string;
  incoming: string;
  /** The side with the larger or newer value (drawn in --text, the other muted); null when equal. */
  more: "existing" | "incoming" | null;
}

const dateText = (ms: number) => new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
const sizeText = (n: number) => (n < 1000 ? `${n} bytes` : bytesText(n));
const more = (a: number, b: number): CompareRow["more"] => (a > b ? "existing" : b > a ? "incoming" : null);

/** The rows of the side-by-side comparison: picture size, file size, date. */
export function compareRows(c: Comparison): CompareRow[] {
  const rows: CompareRow[] = [];
  const { existing: e, incoming: i } = c;
  if (e.width !== null && e.height !== null && i.width !== null && i.height !== null) {
    rows.push({
      label: "Picture",
      existing: `${e.width} × ${e.height}`,
      incoming: `${i.width} × ${i.height}`,
      more: more(e.width * e.height, i.width * i.height),
    });
  }
  if (!e.isFolder && !i.isFolder) rows.push({ label: "Size", existing: sizeText(e.size), incoming: sizeText(i.size), more: more(e.size, i.size) });
  if (e.modifiedMs !== null && i.modifiedMs !== null) {
    rows.push({ label: "Changed", existing: dateText(e.modifiedMs), incoming: dateText(i.modifiedMs), more: more(e.modifiedMs, i.modifiedMs) });
  }
  return rows;
}

export interface ConflictWording {
  title: string;
  /** What follows the target folder's name in the first line. */
  after: string;
  /** The Replace button's name ("Merge" for folders), or null when it cannot be offered. */
  replace: "Replace" | "Merge" | null;
}

/**
 * The question's words. A folder clash merges (Replace puts the contents in, files of the same
 * name are replaced); a file clash replaces; a file and a folder of the same name cannot replace
 * each other. `folder` is whether this item is a folder (known at once); the comparison, once it
 * is there, also says what the existing one is.
 */
export function conflictWording(name: string, folder: boolean, c: Comparison | null | undefined): ConflictWording {
  const incoming = c ? c.incoming.isFolder : folder;
  const existing = c ? c.existing.isFolder : folder;
  if (incoming !== existing) {
    return {
      title: `“${name}” already exists`,
      after: `, as a ${existing ? "folder" : "file"}. Keep both saves this one under a numbered name.`,
      replace: null,
    };
  }
  if (incoming) {
    return {
      title: `A folder named “${name}” already exists`,
      after:
        ". Keep both saves this one as a numbered folder; Merge puts its contents into the existing folder, and files there with the same name go to the Recycle Bin.",
      replace: "Merge",
    };
  }
  return {
    title: `A file named “${name}” already exists`,
    after: ". Keep both saves this one as a numbered copy; Replace sends the existing file to the Recycle Bin.",
    replace: "Replace",
  };
}

/** One calm line under the table: "The two files are identical.", "This one is newer and larger." */
export function compareSummary(c: Comparison): string | null {
  if (c.identical) return "The two files are identical.";
  if (c.existing.isFolder || c.incoming.isFolder) return null;
  const traits: string[] = [];
  const { existing: e, incoming: i } = c;
  if (e.modifiedMs !== null && i.modifiedMs !== null && i.modifiedMs !== e.modifiedMs) traits.push(i.modifiedMs > e.modifiedMs ? "newer" : "older");
  if (i.size !== e.size) traits.push(i.size > e.size ? "larger" : "smaller");
  return traits.length > 0 ? `This one is ${traits.join(" and ")}.` : null;
}
