import type { RenamePreview } from "../lib/types";

/** The fields a rename template understands (shown as insertable chips). */
export const RENAME_FIELDS = ["{name}", "{nr:3}", "{date}", "{time}", "{date:YYYYMMDD-hhmmss}", "{camera}", "{size}", "{folder}"] as const;

/** The formats the chips do not show, as one muted line under them. */
export const RENAME_FORMATS = "Also {name:lower}, {name:upper}, {name:title}, {w}, {h}, and dates as {date:YY.MM.DD hh.mm}. Videos use their recording time.";

/** Debounce before asking the backend for a new preview. */
export const PREVIEW_DEBOUNCE_MS = 150;

export interface RenameView {
  /** Rows with an error. */
  errors: number;
  /** Rows whose name actually changes. */
  changes: number;
  /** Apply is allowed: a fresh preview, no errors, and at least one change. */
  canApply: boolean;
}

/**
 * What the "Rename many" dialog shows for a preview. `stale` is true while a newer template is
 * waiting for its preview (Apply must not use an outdated list).
 */
export function renameView(previews: RenamePreview[] | null, stale: boolean, templateError: string | null): RenameView {
  if (previews === null) return { errors: 0, changes: 0, canApply: false };
  const errors = previews.filter((p) => p.error !== null).length;
  const changes = previews.filter((p) => p.error === null && p.from !== p.to).length;
  return { errors, changes, canApply: !stale && templateError === null && errors === 0 && changes > 0 };
}

/** File name without the extension (the inline rename selects this part). */
export function stemLength(name: string): number {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? dot : name.length;
}

/** Root of a Windows path: "C:\" or "\\server\share\"; null when it has none. */
export function driveRoot(path: string): string | null {
  const p = path.replace(/\//g, "\\");
  const drive = /^([a-z]:)\\?/i.exec(p);
  if (drive) return `${drive[1].toUpperCase()}\\`;
  const unc = /^\\\\([^\\]+)\\([^\\]+)/.exec(p);
  return unc ? `\\\\${unc[1]}\\${unc[2]}\\` : null;
}

/** "1 file", "3 files"; "1 folder", "2 folders" when all are folders; "4 items" when mixed. */
export function itemsText(count: number, folders = 0): string {
  const noun = folders === 0 ? "file" : folders === count ? "folder" : "item";
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

/**
 * The dialog text for a delete of `count` items (`folders` of them folders): `binless` of them are
 * on drives with no Recycle Bin; `permanent` is Shift+Delete (everything deleted for good).
 */
export function recycleQuestion(
  count: number,
  binless: number,
  permanent = false,
  folders = 0,
): { title: string; confirm: string; permanent: boolean } {
  const all = itemsText(count, folders);
  if (permanent) return { title: `Delete ${all} permanently?`, confirm: "Delete permanently", permanent: true };
  if (binless === 0) return { title: `Move ${all} to the Recycle Bin?`, confirm: "Move to Recycle Bin", permanent: false };
  if (binless === count)
    return { title: `This drive has no Recycle Bin. Delete ${all} permanently?`, confirm: "Delete permanently", permanent: true };
  const files = (n: number) => (n === 1 ? "1 file" : `${n} files`);
  return {
    title: `Move ${files(count - binless)} to the Recycle Bin and delete ${files(binless)} permanently? Their drive has no Recycle Bin.`,
    confirm: "Delete",
    permanent: true,
  };
}
