// Commands and events of the file operations added in round 2 (kept here so the shared
// src/lib/api.ts stays small).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { LaunchTarget } from "../lib/types";

/** Progress of a running file operation (Rust `JobEvent`). */
export interface FileJob {
  id: number;
  /** "Copying to Ferie", "Moving to the Recycle Bin", "Undoing". */
  label: string;
  itemsDone: number;
  itemsTotal: number;
  bytesDone: number;
  bytesTotal: number;
  /** File name being worked on. */
  current: string;
  bytesPerSec: number;
  etaSec: number | null;
  state: "running" | "done" | "cancelled";
}

/** Files dropped from another program, with the keys held at the drop (physical pixels). */
export interface FileDrop {
  paths: string[];
  x: number;
  y: number;
  shift: boolean;
  ctrl: boolean;
  /** Where nothing can be moved or copied (the viewer, the start screen): what the drop opens. */
  open: LaunchTarget | null;
}

export interface DragKeys {
  shift: boolean;
  ctrl: boolean;
}

export const onFileJob = (f: (job: FileJob) => void): Promise<UnlistenFn> => listen<FileJob>("file-job", (e) => f(e.payload));
export const onFileDrop = (f: (drop: FileDrop) => void): Promise<UnlistenFn> =>
  listen<FileDrop>("file-drop", (e) => f(e.payload));
export const onDragKeys = (f: (keys: DragKeys) => void): Promise<UnlistenFn> =>
  listen<DragKeys>("file-drag-keys", (e) => f(e.payload));

/** Stops a running file job; false when it already ended. */
export const cancelFileJob = (id: number) => invoke<boolean>("cancel_file_job", { id });
/** A new folder in `parent` ("New folder", "New folder (2)", …); resolves to its path. */
export const createFolder = (parent: string, name?: string) => invoke<string>("create_folder", { parent, name: name ?? null });
/** What Ctrl+Z would undo now, or null. */
export const nextUndo = () => invoke<string | null>("next_undo");
export const getConfirmRecycle = () => invoke<boolean>("get_confirm_recycle");
export const setConfirmRecycle = (confirm: boolean) => invoke<null>("set_confirm_recycle", { confirm });
/** Windows' Properties sheet of the files. */
export const showProperties = (paths: string[]) => invoke<null>("show_properties", { paths });
/** Windows' "Open with" for one file. */
export const openWith = (path: string) => invoke<null>("open_with", { path });
/** Saves the clipboard's picture (a screenshot) as a PNG in `target`; null when it holds none. */
export const clipboardPasteImage = (target: string) => invoke<string | null>("clipboard_paste_image", { target });
/** "Copy image": the picture as pixels plus the file, for Paint, Word and chat apps. */
export const clipboardCopyImage = (path: string) => invoke<null>("clipboard_copy_image", { path });

/** The paths that are cut now: the Windows clipboard's file list when it carries the move effect. */
export const cutFiles = () => invoke<string[]>("cut_files");
/** The cut list changed (a cut, a copy, a paste, or anything else replacing the clipboard, in any program). */
export const onCutFiles = (f: (paths: string[]) => void): Promise<UnlistenFn> => listen<string[]>("cut-files", (e) => f(e.payload));

/** One row of the file history (Rust `HistoryEntry`), newest first. */
export interface HistoryEntry {
  label: string;
  atMs: number;
  items: number;
  /** Undone: Ctrl+Y repeats it. */
  undone: boolean;
}
export const fileHistory = () => invoke<HistoryEntry[]>("file_history");
