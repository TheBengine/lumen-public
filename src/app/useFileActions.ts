import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { useCallback, useRef, useState, useSyncExternalStore } from "react";
import {
  addTag,
  applyRename,
  clipboardSet,
  driveHasRecycleBin,
  recycleFiles,
  renameFile,
  editInfos,
  getQuickFolders,
  getRecentTargets,
  pickFolder,
  redoFileBatch,
  removeTag,
  setQuickFolders,
  setRating,
  setRejected,
  undoFileBatch,
} from "../lib/api";
import type { EditInfoResult, FileMeta, FileResult, UndoReport } from "../lib/types";
import { driveRoot, itemsText } from "../fileops/renameModel";
import { metaStore } from "../library/metaStore";
import { withTag, withoutTag } from "../library/tags";
import { movedPairs, runBatch, summarize, undoToast, type BatchKind, type Conflict, type ConflictChoice } from "../fileops/batch";
import type { MenuAt } from "../fileops/Menu";
import type { ToastState } from "../fileops/Toast";
import { clipboardCopyImage, clipboardPasteImage, createFolder, getConfirmRecycle, openWith, setConfirmRecycle, showProperties } from "../fileops/api";
import { createFileQueue } from "../fileops/queue";
import { worksOnFolders, type FileAction } from "./fileKeys";
import { isEditablePath } from "../lib/editable";
import { errorText, ANIMATED_MESSAGE, NO_CLIPBOARD_FILES, NOT_EDITABLE_MESSAGE } from "./messages";

/** Formats that can hold an animation (the content decides in Rust; these names are checked). */
const mayAnimate = (path: string) => /\.(gif|webp|png|apng|avif|jxl)$/i.test(path);
const blank = (): FileMeta => ({ stars: 0, rejected: false, tags: [] });

/**
 * Drops what the editor cannot open from the images about to open in it: formats it does not edit
 * (TIFF, camera raw) and animated images (GIF, WebP, APNG, AVIF, JXL), checked in one `editInfos`
 * call. `message` is set when any were dropped or a check failed (a failed check also drops that
 * image).
 */
export async function vetEditPaths(
  paths: string[],
  check: (paths: string[]) => Promise<EditInfoResult[]> = editInfos,
): Promise<{ paths: string[]; message: string | null }> {
  const editable = paths.filter(isEditablePath);
  const notEditable = editable.length < paths.length ? NOT_EDITABLE_MESSAGE : null;
  const candidates = editable.filter(mayAnimate);
  if (candidates.length === 0) return { paths: editable, message: notEditable };
  let answers: EditInfoResult[];
  try {
    answers = await check(candidates);
  } catch (err) {
    console.error("edit_infos failed", err);
    return { paths: editable.filter((p) => !mayAnimate(p)), message: errorText(err, "check the images") };
  }
  const byPath = new Map(answers.map((a) => [a.path, a]));
  const dropped = new Set<string>();
  let failure: unknown = null;
  for (const p of candidates) {
    const a = byPath.get(p);
    if (a?.info && !a.info.animated) continue;
    dropped.add(p);
    if (!a?.info && failure === null) failure = a?.error ?? new Error("no answer");
  }
  const message = failure !== null ? errorText(failure, "check the image") : dropped.size > 0 ? ANIMATED_MESSAGE : notEditable;
  return { paths: editable.filter((p) => !dropped.has(p)), message };
}

export interface TagPopoverState {
  targets: string[];
  /** The selected tile's box, or null to centre the popover (fullscreen). */
  anchor: DOMRect | null;
}

export interface MenuState {
  type: "context" | "move" | "copy";
  targets: string[];
  at: MenuAt;
}

export interface ConflictState {
  conflict: Conflict;
  remaining: number;
  target: string;
  /** The conflicting item is a folder (Replace merges). */
  folder: boolean;
  resolve(choice: ConflictChoice): void;
}

export interface RenameManyState {
  paths: string[];
  template: string;
}

export interface RecycleState {
  paths: string[];
  /** The files whose drive has no Recycle Bin (deleted permanently). */
  binless: string[];
  /** Shift+Delete: every file is deleted permanently. */
  permanent: boolean;
  /** Offer "Don't ask again" (a plain move to the Recycle Bin). */
  canSkip: boolean;
  /** Called with the results, or null when cancelled (the duplicate finder waits for it). */
  done?(results: FileResult[] | null): void;
}

/** "Move to new folder…": the name question before the move. */
export interface NewFolderState {
  paths: string[];
  parent: string;
}

const NO_FOLDER_HERE = "Open a folder to make a new folder in it.";
const baseName = (path: string) => path.slice(Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/")) + 1);
const stemOf = (name: string) => {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(0, dot) : name;
};
const failedOf = (results: FileResult[]) =>
  results.filter((r): r is Extract<FileResult, { status: "failed" }> => r.status === "failed");

/** A file's stem as a rename template: braces doubled, so "Trip {1}" stays literal. */
export function literalTemplate(name: string): string {
  return stemOf(name).replace(/[{}]/g, (b) => b + b);
}

/** Explorer's "Copy as path": each path in quotes, one per line. */
export const quotedPaths = (paths: string[]) => paths.map((p) => `"${p}"`).join("\r\n");

/**
 * The toast after a delete: "Moved 3 files to the Recycle Bin", "Deleted 2 folders permanently"
 * (`isFolder` tells folders from files).
 */
export function recycleText(
  results: FileResult[],
  permanentPaths: ReadonlySet<string>,
  isFolder: (path: string) => boolean = () => false,
): string {
  const toBin = { n: 0, folders: 0 };
  const gone = { n: 0, folders: 0 };
  for (const r of results) {
    if (r.status !== "recycled") continue;
    const c = permanentPaths.has(r.from) ? gone : toBin;
    c.n++;
    if (isFolder(r.from)) c.folders++;
  }
  const binText = `Moved ${itemsText(toBin.n, toBin.folders)} to the Recycle Bin`;
  if (gone.n === 0) return binText;
  const goneText = `${itemsText(gone.n, gone.folders)} permanently`;
  if (toBin.n === 0) return `Deleted ${goneText}`;
  return `${binText}, deleted ${goneText}`;
}

export interface QuickState {
  slots: (string | null)[];
  /** 1–9: the row to focus. */
  focus?: number;
}

interface Options {
  /**
   * The files an action applies to; `viewerPath` is the shown file in fullscreen, `contextPath` a
   * right-clicked tile.
   */
  targets(viewerPath?: string, contextPath?: string): string[];
  showMessage(text: string, error?: boolean): void;
  /** The open folder (the paste target), or null when there is none. */
  openFolder(): string | null;
  /** After a batch that may have moved, renamed or removed files (a search view re-runs its search). */
  onChanged?(): void;
  /** Whether `path` is a folder tile (folders take moves, renames and deletes, not ratings). */
  isFolder?(path: string): boolean;
  /** A folder was created by "New folder": the grid selects it (its tile then renames). */
  onCreatedFolder?(path: string): void;
  /** Files Lumen moved or renamed, as [from, to] (marks and the selection follow them). */
  onMoved?(pairs: [string, string][]): void;
  /** After a tag was added or removed (the folder's tag filter lists the tags again). */
  onTagsChanged?(): void;
}

const EMPTY_SLOTS: (string | null)[] = Array(9).fill(null);

/** Where a key-opened menu appears: under the selected tile in the grid, centred in fullscreen. */
function keyAnchor(viewerPath?: string): MenuAt {
  const tile = viewerPath === undefined ? document.querySelector(".grid-scroll .tile.selected") : null;
  if (!tile) return null;
  const r = tile.getBoundingClientRect();
  return { x: r.left + 8, y: r.bottom - 8 };
}

/**
 * Executes file actions on the target set: ratings, tags, menus, move/copy/paste, the clipboard,
 * rename, delete, new folders and undo. File batches run one at a time through a queue.
 */
export function useFileActions({ targets, showMessage, openFolder, onChanged, isFolder, onCreatedFolder, onMoved, onTagsChanged }: Options) {
  const [popover, setPopover] = useState<TagPopoverState | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [recent, setRecent] = useState<string[]>([]);
  const [quick, setQuick] = useState<QuickState | null>(null);
  /** The nine slots as last loaded or saved (the quick strip draws them). */
  const [quickList, setQuickList] = useState<(string | null)[]>(EMPTY_SLOTS);
  const [conflict, setConflict] = useState<ConflictState | null>(null);
  const [toast, setToast] = useState<ToastState | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [renameMany, setRenameMany] = useState<RenameManyState | null>(null);
  const [recycle, setRecycle] = useState<RecycleState | null>(null);
  const [newFolder, setNewFolder] = useState<NewFolderState | null>(null);
  /** Whether Delete asks first (the ⋯ menu shows and toggles it); null until read. */
  const [askBeforeRecycle, setAskBeforeRecycle] = useState<boolean | null>(null);
  const targetsRef = useRef(targets);
  targetsRef.current = targets;
  const openFolderRef = useRef(openFolder);
  openFolderRef.current = openFolder;
  const onChangedRef = useRef(onChanged);
  onChangedRef.current = onChanged;
  const changed = () => onChangedRef.current?.();
  const isFolderRef = useRef(isFolder);
  isFolderRef.current = isFolder;
  const onCreatedRef = useRef(onCreatedFolder);
  onCreatedRef.current = onCreatedFolder;
  const onMovedRef = useRef(onMoved);
  onMovedRef.current = onMoved;
  const onTagsChangedRef = useRef(onTagsChanged);
  onTagsChangedRef.current = onTagsChanged;
  /** Ratings, marks and the selection follow files Lumen moved or renamed. */
  const followMoves = (pairs: [string, string][]) => {
    metaStore.moved(pairs);
    if (pairs.length > 0) onMovedRef.current?.(pairs);
  };
  const quickSlots = useRef<(string | null)[] | null>(null);
  // One file batch (or undo) at a time; what is asked for meanwhile waits its turn.
  const queue = useRef(createFileQueue()).current;
  const waiting = useSyncExternalStore(queue.subscribe, queue.waiting);
  /** Whether Delete asks first (`files.confirm_recycle`); read once, on the first Delete. */
  const confirmSetting = useRef<boolean | null>(null);
  const toastId = useRef(0);

  /** Replaces the toast (one at a time). */
  const showToast = useCallback((text: string, failure: string | null = null, undo?: () => void) => {
    setToast({ id: ++toastId.current, text, failure, undo });
  }, []);
  const dismissToast = useCallback((id: number) => setToast((t) => (t?.id === id ? null : t)), []);

  /** Patches the store at once, runs `command`, and on failure restores every path's previous meta. */
  const optimistic = useCallback(
    async (paths: string[], next: (cur: FileMeta) => FileMeta, command: () => Promise<unknown>, what: string): Promise<boolean> => {
      const before = new Map(paths.map((p) => [p, metaStore.get(p)]));
      metaStore.patch(paths, (cur) => next(cur ?? blank()));
      try {
        await command();
        return true;
      } catch (err) {
        console.error(`${what} failed`, err);
        for (const [p, prev] of before) metaStore.patch([p], () => prev);
        showMessage(errorText(err, what), true);
        return false;
      }
    },
    [showMessage],
  );

  const rate = useCallback(
    (paths: string[], stars: number) =>
      optimistic(paths, (m) => ({ ...m, stars }), () => setRating(paths, stars), "set the rating"),
    [optimistic],
  );

  const toggleReject = useCallback(
    (paths: string[]) => {
      const rejected = !paths.every((p) => metaStore.get(p)?.rejected);
      return optimistic(paths, (m) => ({ ...m, rejected }), () => setRejected(paths, rejected), "mark as rejected");
    },
    [optimistic],
  );

  const add = useCallback(
    async (paths: string[], name: string) => {
      const before = new Map(paths.map((p) => [p, metaStore.get(p)]));
      metaStore.patch(paths, (cur) => {
        const m = cur ?? blank();
        return { ...m, tags: withTag(m.tags, name) };
      });
      try {
        const stored = await addTag(paths, name);
        // The library keeps the first spelling: show that one.
        metaStore.patch(paths, (cur) => (cur ? { ...cur, tags: withTag(cur.tags, stored, true) } : cur));
        onTagsChangedRef.current?.();
      } catch (err) {
        console.error("add_tag failed", err);
        for (const [p, prev] of before) metaStore.patch([p], () => prev);
        showMessage(errorText(err, "add the tag"), true);
      }
    },
    [showMessage],
  );

  const remove = useCallback(
    async (paths: string[], name: string) => {
      const done = await optimistic(paths, (m) => ({ ...m, tags: withoutTag(m.tags, name) }), () => removeTag(paths, name), "remove the tag");
      if (done) onTagsChangedRef.current?.();
    },
    [optimistic],
  );

  const closeTags = useCallback(() => setPopover(null), []);

  // --- undo / redo ---
  /** Undoes (or redoes) up to `times` journal batches; `label` names them in the report. */
  const undoRedo = useCallback(
    (which: "undo" | "redo", times = 1, label?: string) =>
      queue.run(async () => {
        try {
          const reports: UndoReport[] = [];
          for (let i = 0; i < times; i++) {
            const r = await (which === "undo" ? undoFileBatch() : redoFileBatch());
            if (!r) break;
            reports.push(r);
          }
          if (reports.length === 0) {
            showMessage(which === "undo" ? "Nothing to undo." : "Nothing to redo.");
            return;
          }
          const skipped = reports.flatMap((r) => r.skipped);
          if (skipped.length > 0) console.warn(`${which}: files left alone`, skipped);
          const name = label ?? reports.map((r) => r.label).join("; ");
          const done = reports.reduce((n, r) => n + r.done, 0);
          const t = undoToast(which === "undo" ? "Undid" : "Redid", name, skipped, done);
          showToast(t.text, t.failure);
          changed();
        } catch (err) {
          console.error(`${which}_file_batch failed`, err);
          showMessage(errorText(err, which), true);
        }
      }),
    [queue, showMessage, showToast],
  );

  // --- move / copy / paste ---
  const ask = useCallback(
    (target: string) => (c: Conflict, remaining: number, folder: boolean) =>
      new Promise<ConflictChoice>((resolve) =>
        setConflict({
          conflict: c,
          remaining,
          target,
          folder,
          resolve: (choice) => {
            // Keep the dialog up between questions so focus does not bounce back to the grid.
            if (remaining === 0 || choice.forAll) setConflict(null);
            resolve(choice);
          },
        }),
      ),
    [],
  );

  const transfer = useCallback(
    (kind: BatchKind, paths: string[], target: string) =>
      queue.run(async () => {
        try {
          const out = await runBatch(kind, paths, target, ask(target));
          if (kind === "paste" && out.results.length === 0) {
            // No files: a picture (a screenshot) is saved as a PNG instead.
            const saved = await clipboardPasteImage(target);
            if (saved === null) {
              showMessage(NO_CLIPBOARD_FILES);
              return;
            }
            changed();
            const head = `Pasted the picture as ${baseName(saved)}`;
            showToast(head, null, () => void undoRedo("undo", 1, head));
            return;
          }
          const failed = out.results.filter((r) => r.status === "failed");
          if (failed.length > 0) console.error(`${kind}: ${failed.length} of ${out.results.length} files failed`, failed);
          // Ratings follow at once; the folder watcher updates the listing (and the viewer re-anchors).
          if (kind === "move") followMoves(movedPairs(out.results));
          changed();
          const s = summarize(kind, out.results, target, out);
          // Rust says what it journaled (a merge stopped half way, or a Replace that only recycled
          // the old file, journals without a done result): Undo undoes exactly those batches,
          // named by the journal when nothing here was placed.
          const name = s.done > 0 || s.partial > 0 ? s.head : undefined;
          showToast(s.text, s.failure, out.batches > 0 ? () => void undoRedo("undo", out.batches, name) : undefined);
        } catch (err) {
          console.error(`${kind} failed`, target, err);
          showMessage(errorText(err, kind === "paste" ? "paste the files" : `${kind} the files`), true);
        } finally {
          setConflict(null);
        }
      }),
    [queue, ask, showMessage, showToast, undoRedo],
  );

  /** "Choose folder…": the folder picker, then the batch. */
  const choose = useCallback(
    async (kind: "move" | "copy", paths: string[]) => {
      let target: string | null;
      try {
        target = await pickFolder();
      } catch (err) {
        console.error("pick_folder failed", err);
        showMessage(errorText(err, "open the folder picker"), true);
        return;
      }
      if (target) await transfer(kind, paths, target);
    },
    [transfer, showMessage],
  );

  // --- quick folders ---
  const loadQuick = useCallback(async () => {
    if (quickSlots.current) return quickSlots.current;
    try {
      const slots = await getQuickFolders();
      quickSlots.current = slots;
      setQuickList(slots);
      return slots;
    } catch (err) {
      console.error("get_quick_folders failed", err);
      showMessage(errorText(err, "load the quick folders"), true);
      return null;
    }
  }, [showMessage]);

  const openQuick = useCallback(
    async (focus?: number) => {
      const slots = await loadQuick();
      if (slots) setQuick({ slots, focus });
    },
    [loadQuick],
  );

  const saveQuick = useCallback(
    async (next: (string | null)[]) => {
      const before = quickSlots.current;
      quickSlots.current = next;
      setQuickList(next);
      setQuick((q) => (q ? { ...q, slots: next } : q));
      try {
        await setQuickFolders(next);
      } catch (err) {
        console.error("set_quick_folders failed", err);
        quickSlots.current = before;
        setQuickList(before ?? EMPTY_SLOTS);
        setQuick((q) => (q ? { ...q, slots: before ?? EMPTY_SLOTS } : q));
        showMessage(errorText(err, "save the quick folders"), true);
      }
    },
    [showMessage],
  );

  const chooseQuick = useCallback(
    async (slot: number) => {
      let folder: string | null;
      try {
        folder = await pickFolder();
      } catch (err) {
        console.error("pick_folder failed", err);
        showMessage(errorText(err, "open the folder picker"), true);
        return;
      }
      if (!folder) return;
      const next = [...(quickSlots.current ?? EMPTY_SLOTS)];
      next[slot - 1] = folder;
      await saveQuick(next);
    },
    [saveQuick, showMessage],
  );

  const clearQuick = useCallback(
    (slot: number) => {
      const next = [...(quickSlots.current ?? EMPTY_SLOTS)];
      next[slot - 1] = null;
      void saveQuick(next);
    },
    [saveQuick],
  );

  /** `Shift+1`–`9`: moves to the slot's folder; an empty slot opens "Quick folders…" on that row. */
  const quickMove = useCallback(
    async (slot: number, paths: string[]) => {
      const slots = await loadQuick();
      if (!slots) return;
      const target = slots[slot - 1];
      if (target) await transfer("move", paths, target);
      else setQuick({ slots, focus: slot });
    },
    [loadQuick, transfer],
  );

  // --- menus ---
  const openMenu = useCallback((m: MenuState) => {
    setMenu(m);
    getRecentTargets().then(setRecent, (err) => console.error("get_recent_targets failed", err));
  }, []);
  const closeMenu = useCallback(() => setMenu(null), []);

  // --- clipboard and shell ---
  const toClipboard = useCallback(
    async (paths: string[], cut: boolean) => {
      try {
        await clipboardSet(paths, cut);
        const folders = paths.filter((p) => isFolderRef.current?.(p) ?? false).length;
        showMessage(`${cut ? "Cut" : "Copied"} ${itemsText(paths.length, folders)} to the clipboard.`);
      } catch (err) {
        console.error("clipboard_set failed", err);
        showMessage(errorText(err, cut ? "cut the files" : "copy the files"), true);
      }
    },
    [showMessage],
  );

  const reveal = useCallback(
    async (paths: string[]) => {
      try {
        await revealItemInDir(paths.length === 1 ? paths[0] : paths);
      } catch (err) {
        console.error("reveal_item_in_dir failed", err);
        showMessage(errorText(err, "show the file in Explorer"), true);
      }
    },
    [showMessage],
  );

  /** "Copy path" (plain, one per line) or, with `quoted`, Explorer's "Copy as path". */
  const copyPath = useCallback(
    async (paths: string[], quoted = false) => {
      try {
        await navigator.clipboard.writeText(quoted ? quotedPaths(paths) : paths.join("\n"));
        showMessage(paths.length === 1 ? "Copied the path." : `Copied ${paths.length} paths.`);
      } catch (err) {
        console.error("copying the path failed", err);
        showMessage(errorText(err, "copy the path"), true);
      }
    },
    [showMessage],
  );

  /** "Copy image": the picture as pixels (and the file) for Paint, Word or a chat. */
  const copyImage = useCallback(
    async (path: string) => {
      try {
        await clipboardCopyImage(path);
        showMessage("Copied the picture.");
      } catch (err) {
        console.error("clipboard_copy_image failed", err);
        showMessage(errorText(err, "copy the picture"), true);
      }
    },
    [showMessage],
  );

  /** Windows' Properties sheet; with no paths, the open folder's. */
  const properties = useCallback(
    async (paths: string[]) => {
      const list = paths.length > 0 ? paths : [openFolderRef.current()].filter((p): p is string => p !== null);
      if (list.length === 0) return;
      try {
        await showProperties(list);
      } catch (err) {
        console.error("show_properties failed", err);
        showMessage(errorText(err, "show the properties"), true);
      }
    },
    [showMessage],
  );

  const chooseApp = useCallback(
    async (path: string) => {
      try {
        await openWith(path);
      } catch (err) {
        console.error("open_with failed", err);
        showMessage(errorText(err, "open the app list"), true);
      }
    },
    [showMessage],
  );

  // --- rename ---
  /** Inline rename of one file; resolves to an error message, or null when done. */
  const commitRename = useCallback(
    (path: string, newName: string): Promise<string | null> =>
      queue.run(async () => {
        try {
          const r = await renameFile(path, newName);
          switch (r.status) {
            case "done":
              followMoves([[r.from, r.to]]);
              setRenaming(null);
              changed();
              showToast(`Renamed ${baseName(r.from)} to ${baseName(r.to)}`, null, () => void undoRedo("undo", 1));
              return null;
            case "conflict":
              return "A file with that name already exists.";
            case "failed":
              return errorText(r.error, "rename the file");
            default:
              setRenaming(null);
              return null;
          }
        } catch (err) {
          console.error("rename_file failed", err);
          return errorText(err, "rename the file");
        }
      }),
    [queue, showToast, undoRedo],
  );
  const cancelRename = useCallback(() => setRenaming(null), []);

  const applyMany = useCallback(
    (paths: string[], template: string, start: number) =>
      queue.run(async () => {
        try {
          const results = await applyRename(paths, template, start);
          const pairs = movedPairs(results);
          followMoves(pairs);
          changed();
          const failed = failedOf(results);
          const failure = failed.length > 0 ? `${failed.length} failed (${baseName(failed[0].from)}: ${errorText(failed[0].error, "rename")})` : null;
          const folder = isFolderRef.current ?? (() => false);
          const head = `Renamed ${itemsText(pairs.length, pairs.filter(([from]) => folder(from)).length)}`;
          showToast(head, failure, pairs.length > 0 ? () => void undoRedo("undo", 1, head) : undefined);
        } catch (err) {
          console.error("apply_rename failed", err);
          showMessage(errorText(err, "rename the files"), true);
          throw err;
        }
      }),
    [queue, showMessage, showToast, undoRedo],
  );
  const closeRenameMany = useCallback(() => setRenameMany(null), []);

  // --- new folder ---
  /** Creates a folder in `parent` ("New folder", or `name`); resolves to its path, or null on failure. */
  const makeFolder = useCallback(
    (parent: string, name?: string) =>
      queue.run(async () => {
        try {
          const path = await createFolder(parent, name);
          changed();
          return path;
        } catch (err) {
          console.error("create_folder failed", err);
          showMessage(errorText(err, "create the folder"), true);
          return null;
        }
      }),
    [queue, showMessage],
  );

  /** Ctrl+Shift+N: a new folder in the open folder, selected, with its name ready to type. */
  const newFolderHere = useCallback(async () => {
    const parent = openFolderRef.current();
    if (!parent) {
      showMessage(NO_FOLDER_HERE);
      return;
    }
    const path = await makeFolder(parent);
    if (path === null) return;
    onCreatedRef.current?.(path);
    setRenaming(path);
  }, [makeFolder, showMessage]);

  /** "Move to new folder…": asks for the name, then creates the folder in the open folder and moves. */
  const askNewFolder = useCallback(
    (paths: string[]) => {
      const parent = openFolderRef.current();
      if (parent) setNewFolder({ paths, parent });
      else showMessage(NO_FOLDER_HERE);
    },
    [showMessage],
  );
  const confirmNewFolder = useCallback(
    async (name: string) => {
      const q = newFolder;
      setNewFolder(null);
      if (!q) return;
      const path = await makeFolder(q.parent, name);
      if (path !== null) await transfer("move", q.paths, path);
    },
    [newFolder, makeFolder, transfer],
  );
  const cancelNewFolder = useCallback(() => setNewFolder(null), []);

  // --- Recycle Bin ---
  /** Deletes `r` (to the bin, or permanently where asked or binless); the toast offers Undo for the bin. */
  const runRecycle = useCallback(
    (r: Pick<RecycleState, "paths" | "binless" | "permanent">) =>
      queue.run(async (): Promise<FileResult[] | null> => {
        const forGood = new Set(r.permanent ? r.paths : r.binless);
        const toBin = r.paths.filter((p) => !forGood.has(p));
        const gone = r.paths.filter((p) => forGood.has(p));
        // Asked now: once they are gone the listing no longer knows which were folders.
        const folders = new Set(r.paths.filter((p) => isFolderRef.current?.(p) ?? false));
        try {
          const results = [
            ...(toBin.length > 0 ? await recycleFiles(toBin, false) : []),
            ...(gone.length > 0 ? await recycleFiles(gone, true) : []),
          ];
          changed();
          const failed = failedOf(results);
          if (failed.length > 0) console.error(`delete: ${failed.length} of ${results.length} files failed`, failed);
          const failure = failed.length > 0 ? `${failed.length} failed (${baseName(failed[0].from)}: ${errorText(failed[0].error, "remove it")})` : null;
          const head = recycleText(results, forGood, (p) => folders.has(p));
          // Only the Recycle Bin can be undone, and only when it is the newest batch (no permanent part after it).
          const undoable = gone.length === 0 && results.some((x) => x.status === "recycled");
          showToast(head, failure, undoable ? () => void undoRedo("undo", 1, head) : undefined);
          return results;
        } catch (err) {
          console.error("recycle_files failed", err);
          showMessage(errorText(err, "move the files to the Recycle Bin"), true);
          return null;
        }
      }),
    [queue, showMessage, showToast, undoRedo],
  );

  /**
   * Works out which targets are on drives without a Recycle Bin, then asks. A plain move to the
   * bin does not ask when the question is turned off, or with `skipAsk` (the caller asked).
   * `done` gets the results (null: cancelled or failed).
   */
  const askRecycle = useCallback(
    async (paths: string[], permanent = false, done?: (results: FileResult[] | null) => void, skipAsk = false) => {
      try {
        let binless: string[] = [];
        if (!permanent) {
          const roots = new Map<string, string>();
          for (const p of paths) {
            const root = driveRoot(p) ?? p;
            if (!roots.has(root)) roots.set(root, p);
          }
          const hasBin = new Map<string, boolean>();
          await Promise.all([...roots].map(async ([root, sample]) => hasBin.set(root, await driveHasRecycleBin(sample))));
          binless = paths.filter((p) => hasBin.get(driveRoot(p) ?? p) === false);
          if (binless.length === 0) {
            if (confirmSetting.current === null) confirmSetting.current = await getConfirmRecycle();
            if (skipAsk || !confirmSetting.current) {
              done?.(await runRecycle({ paths, binless, permanent }));
              return;
            }
          }
        }
        setRecycle({ paths, binless, permanent, canSkip: !permanent && binless.length === 0, done });
      } catch (err) {
        console.error("checking the Recycle Bin failed", err);
        showMessage(errorText(err, "check the Recycle Bin"), true);
        done?.(null);
      }
    },
    [runRecycle, showMessage],
  );

  /** The question's answer; `dontAsk` turns the question off for plain Recycle Bin moves. */
  const confirmRecycle = useCallback(
    async (dontAsk = false) => {
      const r = recycle;
      setRecycle(null);
      if (!r) return;
      if (dontAsk && r.canSkip) {
        confirmSetting.current = false;
        setAskBeforeRecycle(false);
        setConfirmRecycle(false).catch((err) => {
          console.error("set_confirm_recycle failed", err);
          showMessage(errorText(err, "save the setting"), true);
        });
      }
      const results = await runRecycle(r);
      r.done?.(results);
    },
    [recycle, runRecycle, showMessage],
  );
  const cancelRecycle = useCallback(() => {
    recycle?.done?.(null);
    setRecycle(null);
  }, [recycle]);

  /**
   * Removes files for another dialog (the duplicate finder): straight to the Recycle Bin, as its
   * own button is the question; permanent deletes on drives without a bin still ask.
   */
  const removeFiles = useCallback(
    (paths: string[]) => new Promise<FileResult[] | null>((resolve) => void askRecycle(paths, false, resolve, true)),
    [askRecycle],
  );

  const loadAskSetting = useCallback(() => {
    getConfirmRecycle().then(
      (v) => {
        confirmSetting.current = v;
        setAskBeforeRecycle(v);
      },
      (err) => console.error("get_confirm_recycle failed", err),
    );
  }, []);
  const toggleAskBeforeRecycle = useCallback(async () => {
    const next = !(confirmSetting.current ?? askBeforeRecycle ?? true);
    try {
      await setConfirmRecycle(next);
      confirmSetting.current = next;
      setAskBeforeRecycle(next);
      showMessage(next ? "Delete asks before moving files to the Recycle Bin." : "Delete moves files to the Recycle Bin without asking.");
    } catch (err) {
      console.error("set_confirm_recycle failed", err);
      showMessage(errorText(err, "save the setting"), true);
    }
  }, [askBeforeRecycle, showMessage]);

  /**
   * Applies `action` to `paths`. `viewerPath` is the shown file in fullscreen; `at` is set when the
   * action comes from a menu (a popover or menu it opens appears there).
   */
  const exec = useCallback(
    (action: FileAction, paths: string[], viewerPath?: string, at?: MenuAt) => {
      switch (action.type) {
        case "rate":
          void rate(paths, action.stars);
          break;
        case "reject":
          void toggleReject(paths);
          break;
        case "tags": {
          if (at !== undefined) {
            setPopover({ targets: paths, anchor: at ? new DOMRect(at.x, at.y, 0, 0) : null });
            break;
          }
          const tile = viewerPath === undefined ? document.querySelector(".grid-scroll .tile.selected") : null;
          setPopover({ targets: paths, anchor: tile ? tile.getBoundingClientRect() : null });
          break;
        }
        case "moveMenu":
        case "copyMenu":
          openMenu({ type: action.type === "moveMenu" ? "move" : "copy", targets: paths, at: at ?? keyAnchor(viewerPath) });
          break;
        case "menu":
          openMenu({ type: "context", targets: paths, at: at ?? keyAnchor(viewerPath) });
          break;
        case "quick":
          void quickMove(action.slot, paths);
          break;
        case "cut":
        case "copy":
          void toClipboard(paths, action.type === "cut");
          break;
        case "copyPath":
          void copyPath(paths);
          break;
        case "paste": {
          // Only into a real open folder.
          const folder = openFolderRef.current();
          if (folder) void transfer("paste", [], folder);
          break;
        }
        case "undo":
        case "redo":
          void undoRedo(action.type);
          break;
        case "rename":
          // One file or folder in the grid renames on the tile; fullscreen or several files use the dialog.
          if (viewerPath === undefined && paths.length === 1) setRenaming(paths[0]);
          else setRenameMany({ paths, template: paths.length === 1 ? literalTemplate(baseName(paths[0])) : "{name}" });
          break;
        case "renameMany":
          setRenameMany({ paths, template: paths.length === 1 ? literalTemplate(baseName(paths[0])) : "{name}" });
          break;
        case "recycle":
          void askRecycle(paths);
          break;
        case "delete":
          void askRecycle(paths, true);
          break;
        case "properties":
          void properties(paths);
          break;
        case "copyImage":
          if (paths.length === 1) void copyImage(paths[0]);
          else showMessage("Copy image works on one photo at a time.");
          break;
        case "newFolder":
          if (viewerPath === undefined) void newFolderHere();
          break;
      }
    },
    [rate, toggleReject, openMenu, quickMove, toClipboard, copyPath, transfer, undoRedo, askRecycle, properties, newFolderHere, copyImage, showMessage],
  );

  /** A file key; `viewerPath` is the file shown in fullscreen, if any. */
  const run = useCallback(
    (action: FileAction, viewerPath?: string) => {
      // These do not act on the target set.
      if (action.type === "paste" || action.type === "undo" || action.type === "redo" || action.type === "newFolder") {
        exec(action, [], viewerPath);
        return;
      }
      const all = targetsRef.current(viewerPath);
      const folder = isFolderRef.current ?? (() => false);
      const paths = worksOnFolders(action) ? all : all.filter((p) => !folder(p));
      if (paths.length > 0) exec(action, paths, viewerPath);
      else if (all.length > 0) showMessage("Ratings and tags are for files, not folders.");
    },
    [exec, showMessage],
  );

  /** Right-click at `at`: on a tile (`contextPath`) or in fullscreen (`viewerPath`). */
  const contextMenu = useCallback(
    (at: { x: number; y: number }, viewerPath?: string, contextPath?: string) => {
      const paths = targetsRef.current(viewerPath, contextPath);
      if (paths.length > 0) openMenu({ type: "context", targets: paths, at });
    },
    [openMenu],
  );

  const closeQuick = useCallback(() => setQuick(null), []);


  return {
    run,
    exec,
    contextMenu,
    undoRedo,
    waiting,
    properties,
    chooseApp,
    newFolderHere,
    newFolder,
    askNewFolder,
    confirmNewFolder,
    cancelNewFolder,
    removeFiles,
    askBeforeRecycle,
    loadAskSetting,
    toggleAskBeforeRecycle,
    popover,
    closeTags,
    addTag: add,
    removeTag: remove,
    menu,
    closeMenu,
    recent,
    transfer,
    choose,
    quick,
    quickList,
    loadQuick,
    openQuick,
    closeQuick,
    chooseQuick,
    clearQuick,
    conflict,
    toast,
    showToast,
    dismissToast,
    reveal,
    copyPath,
    renaming,
    commitRename,
    cancelRename,
    renameMany,
    applyMany,
    closeRenameMany,
    recycle,
    confirmRecycle,
    cancelRecycle,
  };
}

export type FileActions = ReturnType<typeof useFileActions>;
