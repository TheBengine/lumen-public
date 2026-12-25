import { clipboardPaste, copyFiles, moveFiles } from "../lib/api";
import type { ConflictPolicy, FileResult, MediaError, TransferOutcome } from "../lib/types";
import { isMediaError } from "../app/messages";
import { norm } from "../app/paths";
import { itemsText } from "./renameModel";

export type BatchKind = "move" | "copy" | "paste";
export type Conflict = Extract<FileResult, { status: "conflict" }>;
export type Resolution = Exclude<ConflictPolicy, "ask">;
export interface ConflictChoice {
  policy: Resolution;
  /** Apply `policy` to every conflict after this one too. */
  forAll: boolean;
}
/** Asks about one conflict; `remaining` is how many conflicts come after it, `folder` whether it is a folder. */
export type AskConflict = (conflict: Conflict, remaining: number, folder: boolean) => Promise<ConflictChoice>;

export interface BatchApi {
  moveFiles(paths: string[], target: string, policy: ConflictPolicy): Promise<TransferOutcome>;
  copyFiles(paths: string[], target: string, policy: ConflictPolicy): Promise<TransferOutcome>;
  clipboardPaste(target: string, policy: ConflictPolicy, only?: string[]): Promise<TransferOutcome>;
}

const realApi: BatchApi = { moveFiles, copyFiles, clipboardPaste };

export interface BatchOutcome {
  /** One result per file, in the order of the first pass. */
  results: FileResult[];
  /** Undo batches the backend journaled (it says so per call: whatever moved, copied or recycled). */
  batches: number;
  /** `from` of the items that are folders. */
  folders: string[];
  /** `from` of items moved or copied in part (a merge that failed or was cancelled half way). */
  partial: string[];
}

const call = (api: BatchApi, kind: BatchKind, paths: string[], target: string, policy: ConflictPolicy, rerun: boolean) => {
  switch (kind) {
    case "move":
      return api.moveFiles(paths, target, policy);
    case "copy":
      return api.copyFiles(paths, target, policy);
    case "paste":
      return api.clipboardPaste(target, policy, rerun ? paths : undefined);
  }
};

const asMediaError = (e: unknown): MediaError => (isMediaError(e) ? e : { kind: "Io", message: String(e) });

/**
 * Runs a move, copy or paste: first with policy "ask" (conflicting files are left alone), then asks
 * about each conflict (`forAll` answers the rest) and re-runs the conflicting files, one call per
 * chosen policy. A failing first pass rejects (nothing was touched); a failing re-run fails its files.
 * `paths` is ignored for "paste" (the clipboard holds the files).
 */
export async function runBatch(
  kind: BatchKind,
  paths: string[],
  target: string,
  ask: AskConflict,
  api: BatchApi = realApi,
): Promise<BatchOutcome> {
  const firstOut = await call(api, kind, paths, target, "ask", false);
  const first = firstOut.results;
  let batches = firstOut.journaled ? 1 : 0;
  const folders = [...firstOut.folders];
  const partial = [...firstOut.partial];
  const conflicts = first.filter((r): r is Conflict => r.status === "conflict");
  if (conflicts.length === 0) return { results: first, batches, folders, partial };

  const byPolicy = new Map<Resolution, string[]>();
  const folderSet = new Set(folders.map(norm));
  let all: Resolution | null = null;
  for (let i = 0; i < conflicts.length; i++) {
    let policy: Resolution | null = all;
    if (policy === null) {
      const choice = await ask(conflicts[i], conflicts.length - 1 - i, folderSet.has(norm(conflicts[i].from)));
      policy = choice.policy;
      if (choice.forAll) all = policy;
    }
    const list = byPolicy.get(policy) ?? [];
    list.push(conflicts[i].from);
    byPolicy.set(policy, list);
  }

  const rerun: FileResult[] = [];
  for (const [policy, list] of byPolicy) {
    try {
      const out = await call(api, kind, list, target, policy, true);
      if (out.journaled) batches++;
      rerun.push(...out.results);
      partial.push(...out.partial);
    } catch (e) {
      console.error(`${kind} re-run with ${policy} failed`, e);
      const error = asMediaError(e);
      rerun.push(...list.map((from): FileResult => ({ status: "failed", from, error })));
    }
  }

  // One lookup per conflict (a paste of 2,000 conflicting files must not compare every pair).
  const byFrom = new Map(rerun.map((x) => [norm(x.from), x]));
  const results = first.map((r): FileResult => {
    if (r.status !== "conflict") return r;
    return (
      byFrom.get(norm(r.from)) ?? {
        status: "failed",
        from: r.from,
        error: { kind: "NotFound", message: "no longer on the clipboard" },
      }
    );
  });
  return { results, batches, folders, partial };
}

/** Last segment of a folder path; a drive root stays as it is. */
export function folderName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  if (/^[a-z]:$/i.test(trimmed)) return `${trimmed}\\`;
  const i = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  return i >= 0 ? trimmed.slice(i + 1) : trimmed;
}

const fileName = (path: string) => folderName(path);

/** Short reason for one failed file. */
export function failureReason(e: MediaError): string {
  switch (e.kind) {
    case "NotFound":
      return "not found";
    case "AccessDenied":
      return "access denied";
    case "InUse":
      return "in use by another program";
    case "DiskFull":
      return "the disk is full";
    case "HeifExtensionMissing":
      return "HEIF Image Extensions are not installed";
    case "RawExtensionMissing":
      return "Raw Image Extension is not installed";
    default:
      return e.message;
  }
}

export interface BatchSummary {
  /** "Moved 12 files to Ferie", "Moved part of Trip to Backup" (the batch's name, used by the undo report) */
  head: string;
  /** "Moved 12 files to Ferie · 2 skipped" */
  text: string;
  /** "3 failed (IMG_1.jpg: in use by another program)", or null */
  failure: string | null;
  done: number;
  /** Items moved or copied in part. */
  partial: number;
}

const VERBS: Record<BatchKind, [string, string]> = {
  move: ["Moved", "moved"],
  copy: ["Copied", "copied"],
  paste: ["Pasted", "pasted"],
};

/**
 * Toast text for a batch's results. `folders` are the items that are folders ("Moved 2 folders"),
 * `partial` those moved or copied in part ("Moved part of Trip to Backup").
 */
export function summarize(
  kind: BatchKind,
  results: FileResult[],
  target: string,
  items: { folders?: readonly string[]; partial?: readonly string[] } = {},
): BatchSummary {
  const folderSet = new Set((items.folders ?? []).map(norm));
  const partialSet = new Set((items.partial ?? []).map(norm));
  const isFolder = (r: FileResult) => folderSet.has(norm(r.from));
  const doneList = results.filter((r) => r.status === "done");
  const done = doneList.length;
  const partial = results.filter((r) => r.status !== "done" && partialSet.has(norm(r.from)));
  const cancelled = results.filter((r) => r.status === "skipped" && r.reason === "cancelled").length;
  const skipped = results.filter((r) => (r.status === "skipped" && r.reason !== "cancelled") || r.status === "conflict").length;
  const failed = results.filter((r): r is Extract<FileResult, { status: "failed" }> => r.status === "failed");
  const [Verb, verb] = VERBS[kind];
  const parts: string[] = [];
  if (done > 0) parts.push(itemsText(done, doneList.filter(isFolder).length));
  if (partial.length === 1) parts.push(`part of ${fileName(partial[0].from)}`);
  else if (partial.length > 1) parts.push(`parts of ${partial.length} items`);
  const allFolders = results.filter(isFolder).length;
  const nothing = allFolders === 0 ? "files" : allFolders === results.length ? "folders" : "items";
  const head = parts.length > 0 ? `${Verb} ${parts.join(" and ")} ${kind === "paste" ? "into" : "to"} ${folderName(target)}` : `No ${nothing} ${verb}`;
  const tail = [skipped > 0 ? `${skipped} skipped` : null, cancelled > 0 ? `${cancelled} cancelled` : null].filter(Boolean);
  const text = tail.length > 0 ? `${head} · ${tail.join(" · ")}` : head;
  const failure =
    failed.length > 0 ? `${failed.length} failed (${fileName(failed[0].from)}: ${failureReason(failed[0].error)})` : null;
  return { head, text, failure, done, partial: partial.length };
}

export const toastText = (s: { text: string; failure: string | null }) =>
  s.failure ? `${s.text} · ${s.failure}` : s.text;

/** "Undid: Moved 12 files to Ferie · 2 skipped (a.jpg: reason)" */
export function undoText(verb: "Undid" | "Redid", label: string, skipped: { path: string; reason: string }[]): string {
  const head = `${verb}: ${label}`;
  return skipped.length > 0 ? `${head} · ${skipped.length} skipped (${fileName(skipped[0].path)}: ${skipped[0].reason})` : head;
}

/**
 * The toast after Ctrl+Z / Ctrl+Y. When nothing could be undone (a permanent delete, files that
 * changed meanwhile) it says so instead of "Undid": "Not undone: Deleted 3 files permanently",
 * with the reason as the failure line.
 */
export function undoToast(
  verb: "Undid" | "Redid",
  label: string,
  skipped: { path: string; reason: string }[],
  done: number,
): { text: string; failure: string | null } {
  if (done > 0 || skipped.length === 0) return { text: undoText(verb, label, skipped), failure: null };
  const first = skipped[0];
  const more = skipped.length > 1 ? ` (and ${skipped.length - 1} more)` : "";
  return {
    text: `${verb === "Undid" ? "Not undone" : "Not redone"}: ${label}`,
    failure: `${fileName(first.path)}: ${first.reason}${more}`,
  };
}

/** [from, to] of every placed file. */
export const movedPairs = (results: FileResult[]): [string, string][] =>
  results.flatMap((r) => (r.status === "done" ? [[r.from, r.to] as [string, string]] : []));
