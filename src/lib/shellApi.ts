import { invoke } from "@tauri-apps/api/core";
import type { FileMeta, LaunchTarget, MediaError, OpenResult, ViewState } from "./types";

// Commands of the app shell (src-tauri/src/{commands,places,logfile,window_state,settings}.rs).
// Every command rejects with a `MediaError`.

/** One remembered tab (src-tauri/src/tab_session.rs). */
export interface SavedTab {
  /** The left (or only) pane's folder; null is the start screen. */
  left: string | null;
  right: string | null;
  split: boolean;
  /** The right pane is the active one. */
  rightActive: boolean;
  /** The left pane's share of the width. */
  ratio: number;
}
export interface TabSession {
  tabs: SavedTab[];
  /** Index of the active tab. */
  active: number;
}
/** Remembers the open tabs for the next start. */
export const saveTabs = (session: TabSession) => invoke<null>("save_tabs", { session });
/** The view start-up opens its folder in (`BOOT_VIEW` in views.rs): the pane that shows it takes this id. */
export const BOOT_VIEW = "v0";

/** Mirrors `StartupState` in commands.rs: the first screen in one call. */
export interface StartupState {
  launch: LaunchTarget | null;
  /** The tabs of the last session (null: none remembered, or Lumen starts on the start screen). */
  tabs: TabSession | null;
  /** The launch target's folder, else the active tab's folder, opened in `BOOT_VIEW`. */
  open: OpenResult | null;
  view: ViewState | null;
  /** Only files with a rating, reject or tag. */
  meta: Record<string, FileMeta>;
  openError: MediaError | null;
  failedFolder: string | null;
  /** A network folder to open now (not opened by Rust, so an offline share cannot hold the first screen). */
  pendingFolder: string | null;
  showHidden: boolean;
  privateWindow: boolean;
  cacheMemoryOnly: boolean;
  /** Windows' text size, 1 = 100 %. */
  textScale: number;
}
export const startupState = () => invoke<StartupState>("startup_state");

export interface RecentFolder {
  path: string;
  name: string;
  parent: string | null;
  /** null: not checked (network drive). */
  exists: boolean | null;
}
export const recentFoldersInfo = () => invoke<RecentFolder[]>("recent_folders_info");
export const forgetRecent = (path: string) => invoke<null>("forget_recent", { path });

/** A film or episode left partway (`ContinueItem` in movie.rs). */
export interface ContinueItem {
  path: string;
  /** The file name without its extension. */
  name: string;
  folder: string;
  /** Seconds. */
  position: number;
  duration: number;
}
/** Films left partway, the latest first; those that are gone are left out. */
export const continueWatching = () => invoke<ContinueItem[]>("continue_watching");
/** Forgets where a film was left. */
export const forgetPosition = (path: string) => invoke<null>("forget_position", { path });

export type PlaceKind = "pictures" | "camera" | "videos" | "music" | "downloads" | "desktop" | "drive" | "network";
export interface Place {
  label: string;
  path: string;
  kind: PlaceKind;
}
/** Windows' known folders (Pictures, Videos, ...) and the drives. */
export const startPlaces = () => invoke<Place[]>("start_places");

/** Writes one line to %LOCALAPPDATA%\Lumen\logs\lumen.log (at most 50 a second). */
export const logFrontend = (level: "error" | "warn" | "info", message: string) => invoke<null>("log_frontend", { level, message });
/** Shows the log file in Explorer. */
export const openLogFolder = () => invoke<null>("open_log_folder");
/** The first real screen has rendered: show the (hidden) window. */
export const appReady = () => invoke<null>("app_ready");

export type StartupMode = "lastFolder" | "startScreen";
export const getShellSettings = () => invoke<{ startup: StartupMode }>("get_shell_settings");
export const setStartupMode = (mode: StartupMode) => invoke<null>("set_startup_mode", { mode });

export type CacheKind = "thumbs" | "videos" | "sounds" | "soundTracks" | "videoPreviews" | "map";
/** Bytes per cache under %LOCALAPPDATA%\Lumen. */
export type CacheUsage = Record<CacheKind, number>;
export const cacheUsage = () => invoke<CacheUsage>("cache_usage");
/** Resolves to the bytes freed (files in use are kept). */
export const clearCache = (kind: CacheKind) => invoke<number>("clear_cache", { kind });

export interface AboutInfo {
  version: string;
  webview: string | null;
  windows: string | null;
  logPath: string | null;
  /** FFmpeg's version; null when it is not found. */
  ffmpeg: string | null;
  /** The film engine's version; null when it is not installed. */
  filmEngine: string | null;
}
export const aboutInfo = () => invoke<AboutInfo>("about_info");

/** What a path dropped on the start screen opens (a folder, or a file in its folder); null if nothing. */
export const resolveDropped = (path: string) => invoke<LaunchTarget | null>("resolve_dropped", { path });

/** A typed path (address bar, palette) with `%NAME%` variables expanded, in Rust. Only typed paths are expanded. */
export const expandPath = (typed: string) => invoke<string>("expand_path", { typed });


/** What closing the window now would cut off (a video, sound or photos being saved), said whole, or null. */
export const closeBlockers = () => invoke<string | null>("close_blockers");
/** Stops the running video or sound save and the queued photo saves; resolves when they are done (false: timed out). */
export const stopSaves = () => invoke<boolean>("stop_saves");
