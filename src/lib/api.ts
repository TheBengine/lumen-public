import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { AudioAnalysis, AudioEdit, AudioFormat, AudioInfo, AudioNormalizeInfo, AudioOutput, TagPatch } from "./types";
import type { VideoEdit } from "../editor/videoEdit";
import type { PictureText } from "../viewer/textSelect";
import type {
  AutoAdjust,
  CacheStatus,
  ConflictPolicy,
  DateSplit,
  EditInfo,
  EditInfoResult,
  EditSettings,
  EditsResult,
  ExportFinished,
  ExportItem,
  ExportProgress,
  FileMeta,
  FileResult,
  FolderChange,
  Histogram,
  Preset,
  LaunchTarget,
  LibraryChanged,
  OpenResult,
  Recipe,
  RenamePreview,
  SearchQuery,
  SearchResult,
  SortKey,
  TagCount,
  MediaInfo,
  ThumbBatch,
  TransferOutcome,
  UndoReport,
  ViewerPrefs,
  ViewState,
} from "./types";

// Every command rejects with a `MediaError` (see types.ts).
/**
 * Lists `path` in the folder view `view` (a pane; the id is the web layer's). Each view keeps its
 * own open folder, thumbnail work and watcher in Rust (src-tauri/src/views.rs).
 */
export const openFolder = (view: string, path: string) => invoke<OpenResult>("open_folder", { view, path });
/** The pane is gone (its tab or its split was closed): its folder closes with it. */
export const closeView = (view: string) => invoke<null>("close_view", { view });
/** The pane left the screen with its tab: no watcher or thumbnail work until `openFolder` lists it again. */
export const suspendView = (view: string) => invoke<null>("suspend_view", { view });
/** The pane is the active one: its thumbnails are made first. */
export const focusView = (view: string) => invoke<null>("focus_view", { view });
export const requestThumbs = (paths: string[]) => invoke<null>("request_thumbs", { paths });
/** Grid display choices from the ⋯ menu (src-tauri/src/commands.rs `GridPrefs`). */
export interface GridPrefs {
  /** Image tiles show their names all the time. */
  names: boolean;
  /** The places sidebar is open. */
  places: boolean;
  /** "Photos on map" is offered. Turning it off also deletes the kept map pictures. */
  map: boolean;
  /** Folders sorted by a date are split by day or month. */
  dates: DateSplit;
}
export const getGridPrefs = () => invoke<GridPrefs>("get_grid_prefs");
export const setGridPrefs = (prefs: GridPrefs) => invoke<null>("set_grid_prefs", { prefs });

/** Mirrors src-tauri/src/places.rs. */
export interface Drive {
  path: string;
  label: string;
  kind: "fixed" | "removable" | "network" | "optical" | "other";
  freeBytes: number | null;
  totalBytes: number | null;
}
export interface Place {
  path: string;
  label: string;
}
export interface Places {
  pinned: Place[];
  known: Place[];
  drives: Drive[];
}
export const places = () => invoke<Places>("places");
/** The drive letters in use, as a bit mask (bit 0 = A:). Changes when a drive comes or goes. */
export const driveLetters = () => invoke<number>("drive_letters");
/** Each resolves to the pinned folders after the change. */
export const pinFolder = (path: string) => invoke<Place[]>("pin_folder", { path });
export const unpinFolder = (path: string) => invoke<Place[]>("unpin_folder", { path });
export const movePin = (path: string, by: -1 | 1) => invoke<Place[]>("move_pin", { path, by });
/** Folders completing a typed address (at most 50). */
export const completeFolder = (prefix: string) => invoke<string[]>("complete_folder", { prefix });
/** A typed address as a folder, or a file to select in its folder; null when nothing is there. */
export const resolveLocation = (text: string) => invoke<LaunchTarget | null>("resolve_location", { text });
/** The on-screen tiles of the grid in `view` that still need a thumbnail; replaces that view's previous set. */
export const setVisibleThumbs = (view: string, paths: string[]) => invoke<null>("set_visible_thumbs", { view, paths });
/** Picture size, date taken and duration of grid files (read once per file version). */
export const mediaInfo = (items: { path: string; size: number; modifiedMs: number }[]) =>
  invoke<MediaInfo[]>("media_info", { items });
/** "Date taken" sort keys, aligned with `items`: EXIF date taken, else the modified time (both local wall clock). */
export const datesTaken = (items: { path: string; size: number; modifiedMs: number }[]) => invoke<number[]>("dates_taken", { items });
export const pickFolder = () => invoke<string | null>("pick_folder");
export const lastFolder = () => invoke<string | null>("last_folder");
export const recentFolders = () => invoke<string[]>("recent_folders");
export const getViewState = (folder: string) => invoke<ViewState | null>("get_view_state", { folder });
export const saveViewState = (state: ViewState) => invoke<null>("save_view_state", { state });
/** Remembers what the user chose to sort `folder` by (kept when the rest of its view is forgotten). */
export const saveFolderSort = (folder: string, sort: SortKey, sortDesc: boolean) => invoke<null>("save_folder_sort", { folder, sort, sortDesc });
export const takeLaunchTarget = () => invoke<LaunchTarget | null>("take_launch_target");
export const cacheStatus = () => invoke<CacheStatus>("cache_status");

export const editInfo = (path: string) => invoke<EditInfo>("edit_info", { path });
/** `editInfo` for many images in one call (read in parallel in Rust), in the order of `paths`. */
export const editInfos = (paths: string[]) => invoke<EditInfoResult[]>("edit_infos", { paths });
export const autoAdjust = (path: string) => invoke<AutoAdjust>("auto_adjust", { path });
export const editHistogram = (path: string, recipe: Recipe) => invoke<Histogram>("edit_histogram", { path, recipe });
/** The straighten that levels the image (under the recipe's flips), or null when nothing stands out. */
export const autoStraighten = (path: string, recipe: Recipe) => invoke<number | null>("auto_straighten", { path, recipe });
export const listPresets = () => invoke<Preset[]>("list_presets");
export const savePreset = (name: string, recipe: Recipe) => invoke<Preset>("save_preset", { name, recipe });
export const deletePreset = (name: string) => invoke<null>("delete_preset", { name });
export const getEdits = (paths: string[]) => invoke<EditsResult>("get_edits", { paths });
export const saveEdit = (path: string, recipe: Recipe) => invoke<null>("save_edit", { path, recipe });
export const clearEdit = (path: string) => invoke<null>("clear_edit", { path });
export const getEditSettings = () => invoke<EditSettings>("get_edit_settings");
export const setEditSettings = (settings: EditSettings) => invoke<null>("set_edit_settings", { settings });
/** Changes only the given edit settings (the rest stay as stored). */
export const updateEditSettings = async (change: Partial<EditSettings>) =>
  setEditSettings({ ...(await getEditSettings()), ...change });
export const exportEdits = (items: ExportItem[]) => invoke<number>("export_edits", { items });
export const cancelExport = (job: number) => invoke<null>("cancel_export", { job });

/** Paths without a rating, reject flag or tag are left out. */
export const getMeta = (paths: string[]) => invoke<Record<string, FileMeta>>("get_meta", { paths });
export const setRating = (paths: string[], stars: number) => invoke<null>("set_rating", { paths, stars });
export const setRejected = (paths: string[], rejected: boolean) =>
  invoke<null>("set_rejected", { paths, rejected });
/** Resolves to the stored spelling of the tag. */
export const addTag = (paths: string[], name: string) => invoke<string>("add_tag", { paths, name });
export const removeTag = (paths: string[], name: string) => invoke<null>("remove_tag", { paths, name });
export const allTags = () => invoke<TagCount[]>("all_tags");
/** The tags used by the files of `folder` (for the grid's tag filter), most used first. */
export const folderTags = (folder: string) => invoke<TagCount[]>("folder_tags", { folder });
/** `folder`: the open folder; folders are looked for below it first. */
export const searchLibrary = (query: SearchQuery, folder: string | null) => invoke<SearchResult>("search_library", { query, folder });

export const moveFiles = (paths: string[], target: string, policy: ConflictPolicy) =>
  invoke<TransferOutcome>("move_files", { paths, target, policy });
export const copyFiles = (paths: string[], target: string, policy: ConflictPolicy) =>
  invoke<TransferOutcome>("copy_files", { paths, target, policy });
export const renameFile = (path: string, newName: string) => invoke<FileResult>("rename_file", { path, newName });
export const previewRename = (paths: string[], template: string, start: number) =>
  invoke<RenamePreview[]>("preview_rename", { paths, template, start });
export const applyRename = (paths: string[], template: string, start: number) =>
  invoke<FileResult[]>("apply_rename", { paths, template, start });
/** `permanent` is only honoured on drives without a Recycle Bin. */
export const recycleFiles = (paths: string[], permanent: boolean) =>
  invoke<FileResult[]>("recycle_files", { paths, permanent });
export const driveHasRecycleBin = (path: string) => invoke<boolean>("drive_has_recycle_bin", { path });
export const undoFileBatch = () => invoke<UndoReport | null>("undo_file_batch");
export const redoFileBatch = () => invoke<UndoReport | null>("redo_file_batch");
export const clipboardSet = (paths: string[], cut: boolean) => invoke<null>("clipboard_set", { paths, cut });
/** Pastes into the open folder; an empty result means the clipboard held no files. `only` limits it to those clipboard files. */
export const clipboardPaste = (target: string, policy: ConflictPolicy, only?: string[]) =>
  invoke<TransferOutcome>("clipboard_paste", { target, policy, only: only ?? null });

/** Always nine slots. */
export const getQuickFolders = () => invoke<(string | null)[]>("get_quick_folders");
export const setQuickFolders = (folders: (string | null)[]) => invoke<null>("set_quick_folders", { folders });
export const getRecentTargets = () => invoke<string[]>("get_recent_targets");
export const getViewerPrefs = () => invoke<ViewerPrefs>("get_viewer_prefs");
export const setViewerPrefs = (prefs: ViewerPrefs) => invoke<null>("set_viewer_prefs", { prefs });
/** Saves 16 frames of a video with their times as one picture in the Screenshots subfolder; its path. */
export const saveContactSheet = (path: string) => invoke<string>("save_contact_sheet", { path });
/** Saves a PNG next to `path` in its Screenshots subfolder; resolves to the new file's path. */
export const saveScreenshot = (path: string, png: Uint8Array, label: string) =>
  invoke<string>("save_screenshot", png, { headers: { "x-path": encodeURIComponent(path), "x-label": label } });

export const audioInfo = (path: string) => invoke<AudioInfo>("audio_info", { path });
/** Decodes the whole sound once (remembered): waveform, loudness, peak. */
export const analyzeAudio = (path: string) => invoke<AudioAnalysis>("analyze_audio", { path });
/** The gain (dB) that plays a sound as loud as others; null when a newer question of the same kind took over. */
export const soundGain = (path: string, order: string[], what: "now" | "next") => invoke<number | null>("sound_gain", { path, order, what });
/** Makes a lossless FLAC copy of a sound the webview can't play; resolves when `audioUrl(path)` plays. */
export const prepareAudio = (path: string) => invoke<null>("prepare_audio", { path });
export const cancelAudio = (path: string) => invoke<null>("cancel_audio", { path });
export const onAudioProgress = (cb: (e: { path: string; percent: number }) => void): Promise<UnlistenFn> =>
  listen<{ path: string; percent: number }>("audio-progress", (ev) => cb(ev.payload));
/** Saves the sound at `path` with `edit` applied as `format` (null: same as the source). */
export const exportAudio = (path: string, edit: AudioEdit, format: AudioFormat | null, replace: boolean, output: AudioOutput | null = null) =>
  invoke<{ output: string; replaced: boolean }>("export_audio", { path, edit, format, replace, output });
/** The view of `path` closed: its analysis stops unless another view asks for it within a moment. */
export const cancelAnalysis = (path: string) => invoke<null>("cancel_analysis", { path });
/** Waveform so far while a sound is analysed. */
export const onAudioAnalysisProgress = (
  cb: (e: { path: string; percent: number; peaks: [number, number][] | null }) => void,
): Promise<UnlistenFn> =>
  listen<{ path: string; percent: number; peaks: [number, number][] | null }>("audio-analysis-progress", (ev) => cb(ev.payload));
/** Loudness of the parts `edit` keeps and the gain Normalize gives them (from the analysis). */
export const audioNormalizeGain = (path: string, edit: AudioEdit) => invoke<AudioNormalizeInfo>("audio_normalize_gain", { path, edit });
/** Exactly `columns` [low, high] pairs over [start, end) seconds (zoomed waveform). */
export const audioPeaks = (path: string, start: number, end: number, columns: number) =>
  invoke<[number, number][]>("audio_peaks", { path, start, end, columns });
/** Where sound starts and ends without the silence around it; null when all silent. */
export const audioSilenceBounds = (path: string, thresholdDb: number | null = null, pad: number | null = null) =>
  invoke<{ start: number; end: number } | null>("audio_silence_bounds", { path, thresholdDb, pad });
/** Changes the named tags of each file; each result has the patch that puts that file back and the file's new `modifiedMs`. */
export const writeAudioTags = (paths: string[], patch: TagPatch) =>
  invoke<{ path: string; error: string | null; undo: TagPatch | null; modifiedMs: number | null }[]>("write_audio_tags", { paths, patch });
/** The highest frequency in a sound and the range its spectrogram (`spectrumUrl`) shows. */
export const audioSpectrum = (path: string) => invoke<{ cutoffHz: number | null; topHz: number; bottomHz: number }>("audio_spectrum", { path });
/** Play order of a folder's sounds: album by album by disc/track tags (else as given), or shuffled by `seed` starting with `first`. */
export const audioQueueOrder = (paths: string[], mode: "folder" | "shuffle", seed: number, first: string | null) =>
  invoke<string[]>("audio_queue_order", { paths, mode, seed, first });
export const onAudioExportProgress = (cb: (e: { path: string; percent: number }) => void): Promise<UnlistenFn> =>
  listen<{ path: string; percent: number }>("audio-export-progress", (ev) => cb(ev.payload));

/** Mirrors `VideoExportOutcome` in src-tauri/src/video_commands.rs. */
export interface VideoExportOutcome {
  output: string;
  replaced: boolean;
  /** Windows could not convert the sound, so the saved video is silent. */
  soundLeftOut: boolean;
  /** Asked for without re-encoding, but re-encoded: a cut-out piece had no key frame in it. */
  reencoded: boolean;
}
/** Mirrors `VideoExportProgress`: `etaS` is the seconds left, once that can be told. */
export interface VideoExportProgress {
  path: string;
  percent: number;
  etaS: number | null;
}
/** Saves the video at `path` with `edit` applied; resolves when the MP4 is written. */
export const exportVideo = (path: string, edit: VideoEdit, replace: boolean) =>
  invoke<VideoExportOutcome>("export_video", { path, edit, replace });
export const cancelVideoExport = () => invoke<null>("cancel_video_export");
export const onVideoExportProgress = (cb: (e: VideoExportProgress) => void): Promise<UnlistenFn> =>
  listen<VideoExportProgress>("video-export-progress", (ev) => cb(ev.payload));
/** Mirrors `EditProbe` in src-tauri/src/video_edit.rs: what the video editor can do with a video. */
export interface VideoEditProbe {
  fps: number | null;
  /** "HDR10" or "HLG": the saved copy is SDR (unless cut losslessly). */
  hdr: string | null;
  sound: "none" | "ok" | "unsupported";
  /** The picture can be copied without re-encoding (H.264/HEVC in MP4/MOV). */
  losslessVideo: boolean;
  /** The sound can be copied as it is (AAC, or none); otherwise a lossless cut must remove it. */
  losslessSound: boolean;
}
export const videoEditProbe = (path: string) => invoke<VideoEditProbe>("video_edit_probe", { path });
/** A key frame near `seconds`: dir -1 the one before, 0 at or before, 1 after; null when none. */
export const videoKeyframe = (path: string, seconds: number, dir: -1 | 0 | 1) =>
  invoke<number | null>("video_keyframe", { path, seconds, dir });
/** The video editor's timeline thumbnails: `count` tiles of `tileW` x `tileH` side by side, as JPEG bytes. */
export const videoStrip = (path: string, count: number, tileW: number, tileH: number) =>
  invoke<ArrayBuffer>("video_strip", { path, count, tileW, tileH });
/** Saves the frame shown at `seconds`, with `recipe` applied at full size, to the Screenshots subfolder. */
export const saveVideoFrame = (path: string, seconds: number, recipe: Recipe, label: string) =>
  invoke<string>("save_video_frame", { path, seconds, recipe, label });

export interface DragResult {
  /** What the program the files were dropped on did with them. */
  outcome: "none" | "copied" | "moved";
  /** Ctrl was held when the drag ended. */
  ctrl: boolean;
  /** Shift was held when the drag ended. */
  shift: boolean;
}
/** Runs a Windows drag of `paths` (the mouse button is down); resolves when it ended. */
export const dragOut = (paths: string[]) => invoke<DragResult>("drag_out", { paths });

export interface DupFile {
  path: string;
  name: string;
  folder: string;
  bytes: number;
  width: number;
  height: number;
  modifiedMs: number;
  /** Byte for byte the same as the group's best file. */
  identical: boolean;
}
export interface DupGroup {
  /** Byte-for-byte the same files. */
  exact: boolean;
  /** Best first. */
  files: DupFile[];
}
export interface DupReport {
  groups: DupGroup[];
  scanned: number;
  capped: boolean;
  /** Photos left out because they are only in the cloud. */
  online: number;
}
/** Duplicate photos in the open folder (and its subfolders). */
export const findDuplicates = (folder: string, recursive: boolean) => invoke<DupReport>("find_duplicates", { folder, recursive });
export const cancelDuplicates = () => invoke<null>("cancel_duplicates");

/** Mirrors `PhotoInfo` in src-tauri/src/photo_info.rs. */
export interface PhotoInfo {
  width: number | null;
  height: number | null;
  bytes: number;
  taken: string | null;
  camera: string | null;
  lens: string | null;
  focalMm: number | null;
  focal35mm: number | null;
  aperture: number | null;
  exposure: number | null;
  iso: number | null;
  flash: boolean | null;
  latitude: number | null;
  longitude: number | null;
  altitudeM: number | null;
  software: string | null;
  /** "JPEG", "HEIC", "Camera RAW", ... (the content, not the name). */
  format: string | null;
  colorProfile: string | null;
  /** Exposure compensation in EV. */
  exposureBias: number | null;
  exposureProgram: string | null;
  metering: string | null;
  whiteBalance: string | null;
  artist: string | null;
  copyright: string | null;
  description: string | null;
  /** Every EXIF tag of the image, as the camera wrote it ("All details"). */
  details: { label: string; value: string }[];
}
/** Date, size, camera, lens, exposure and place of a photo. */
export const photoInfo = (path: string) => invoke<PhotoInfo>("photo_info", { path });
/** Mirrors `Histogram` in src-tauri/src/histogram.rs: closed SVG paths in a 256 x 64 box. */
export interface ImageHistogram {
  red: string;
  green: string;
  blue: string;
  luma: string;
  /** Tenths of a percent of pixels at pure black / at 255 in some channel. */
  shadowsClipped: number;
  highlightsClipped: number;
}
export const imageHistogram = (path: string) => invoke<ImageHistogram>("image_histogram", { path });

/** Mirrors `ImageHeader` in src-tauri/src/image_header.rs. */
export interface ImageHeader {
  /** As shown (orientation applied). */
  width: number;
  height: number;
  /** What the content is ("jpg", "png", "heic", ...), whatever the file is called. */
  format: string;
  /** May have transparent pixels. */
  alpha: boolean;
  animated: boolean;
  /** Pages of a multi-page TIFF (1 otherwise). */
  pages: number;
}
/** Size, format, transparency, animation and pages of an image (of page `page`), from its header. */
export const imageHeader = (path: string, page = 0) => invoke<ImageHeader>("image_header", { path, page });
/** A part of the picture as shown (after `quarter` quarter turns of the view), in image pixels. */
export interface ImageRegion {
  x: number;
  y: number;
  w: number;
  h: number;
}
/**
 * Saves the region of the original image as a PNG in the Screenshots subfolder; returns the path.
 * `frame`: the animation frame on screen (null for a still image).
 */
export const saveImageRegion = (path: string, page: number, region: ImageRegion, quarter: number, frame: number | null = null) =>
  invoke<string>("save_image_region", { path, page, frame, region, quarter });
/** Puts the region of the original image (of `frame` for an animation) on the clipboard as a picture (PNG and bitmap). */
export const copyImageRegion = (path: string, page: number, region: ImageRegion | null, quarter: number, frame: number | null = null) =>
  invoke<null>("copy_image", { path, page, frame, region, quarter });
/** The words in the picture as shown and where they are, read by Windows on this computer; no lines without text. */
export const imageText = (path: string, page: number, quarter: number, frame: number | null = null) =>
  invoke<PictureText>("image_text", { path, page, frame, quarter });
/** Keeps the display from sleeping (slideshow) until called with false. */
export const keepDisplayAwake = (on: boolean) => invoke<null>("keep_display_awake", { on });
/** Sets the image as the desktop background (converted upright in Rust when Windows can't show it). */
export const setWallpaper = (path: string) => invoke<null>("set_wallpaper", { path });
/** An animated GIF, WebP or APNG: its frames and their delays as stored. */
export interface AnimationInfo {
  frames: number;
  delaysMs: number[];
}
export const animationInfo = (path: string) => invoke<AnimationInfo>("animation_info", { path });

export interface Subtitle {
  path: string;
  label: string;
  lang: string | null;
}
/** Where a video was left; null when it was not (or the file changed). */
export const getPosition = (path: string) => invoke<number | null>("get_position", { path });
export const setPosition = (path: string, position: number, duration: number) =>
  invoke<null>("set_position", { path, position, duration });
/** A video's subtitle files (SRT, ASS, WebVTT), next to it or in its Subs folder. */
export const findSubtitles = (path: string) => invoke<Subtitle[]>("find_subtitles", { path });
/** A subtitle file as WebVTT text. */
export const readSubtitles = (path: string) => invoke<string>("read_subtitles", { path });

/** Opens Windows' Default apps page on Lumen. */
export const openDefaultApps = () => invoke<null>("open_default_apps");
export const getShowHidden = () => invoke<boolean>("get_show_hidden");
export const setShowHidden = (show: boolean) => invoke<null>("set_show_hidden", { show });

/** Private mode: screenshots, recordings and screen sharing show the window black. */
export const getPrivateWindow = () => invoke<boolean>("get_private_window");
export const setPrivateWindow = (enabled: boolean) => invoke<null>("set_private_window", { enabled });

/** Converts a video the webview cannot play; resolves when `videoUrl(path)` can be played. */
export const prepareVideo = (path: string) => invoke<null>("prepare_video", { path });
export const cancelVideo = (path: string) => invoke<null>("cancel_video", { path });
export const onVideoProgress = (cb: (e: { path: string; percent: number }) => void): Promise<UnlistenFn> =>
  listen<{ path: string; percent: number }>("video-progress", (ev) => cb(ev.payload));

export const onThumbs = (cb: (e: ThumbBatch) => void): Promise<UnlistenFn> =>
  listen<ThumbBatch>("thumbs-ready", (ev) => cb(ev.payload));
export const onWatchFailed = (cb: (e: { view: string; folder: string; message: string }) => void): Promise<UnlistenFn> =>
  listen<{ view: string; folder: string; message: string }>("folder-watch-failed", (ev) => cb(ev.payload));
/** A change in the folder the view `view` shows (`folder`). */
export type ViewChange = FolderChange & { view: string; folder: string };
export const onFolderChanged = (cb: (c: ViewChange) => void): Promise<UnlistenFn> =>
  listen<ViewChange>("folder-changed", (ev) => cb(ev.payload));
export const onLaunchTarget = (cb: (t: LaunchTarget) => void): Promise<UnlistenFn> =>
  listen<LaunchTarget>("launch-target", (ev) => cb(ev.payload));
export const onExportProgress = (cb: (e: ExportProgress) => void): Promise<UnlistenFn> =>
  listen<ExportProgress>("export-progress", (ev) => cb(ev.payload));
export const onExportFinished = (cb: (e: ExportFinished) => void): Promise<UnlistenFn> =>
  listen<ExportFinished>("export-finished", (ev) => cb(ev.payload));
export const onLibraryChanged = (cb: (e: LibraryChanged) => void): Promise<UnlistenFn> =>
  listen<LibraryChanged>("library-changed", (ev) => cb(ev.payload));

// --- FFmpeg-backed media details, sound tracks and embedded subtitles (src-tauri/src/ffmpeg.rs) ---

export interface FfmpegStatus {
  available: boolean;
  path: string | null;
  version: string | null;
}
export type HdrKind = "HDR10" | "HDR10+" | "HLG" | "Dolby Vision";
export interface ProbeVideo {
  /** "HEVC", "H.264", "AV1", … */
  codec: string;
  /** "Main 10", … */
  profile: string | null;
  width: number;
  height: number;
  /** Display aspect ratio (anamorphic video differs from width / height). */
  displayAspect: number | null;
  fps: number | null;
  bitDepth: number | null;
  /** Bits per second. */
  bitrate: number | null;
  hdr: HdrKind | null;
  dolbyVisionProfile: number | null;
  webPlayable: boolean;
}
export interface ProbeAudio {
  /** Absolute ffprobe stream index (what `prepareSound` and `soundUrl` take). */
  index: number;
  /** 0-based order among the audio streams. */
  order: number;
  /** "E-AC-3", "AC-3", "TrueHD", "DTS", "AAC", … */
  codec: string;
  /** "Dolby Digital Plus + Dolby Atmos", "DTS-HD MA", … */
  profile: string | null;
  channels: number;
  /** "5.1(side)", "7.1", … */
  layout: string | null;
  sampleRate: number | null;
  bitrate: number | null;
  /** ISO 639 code. */
  language: string | null;
  title: string | null;
  isDefault: boolean;
  atmos: boolean;
  webPlayable: boolean;
}
export interface ProbeSubtitle {
  index: number;
  order: number;
  codec: string;
  language: string | null;
  title: string | null;
  isDefault: boolean;
  forced: boolean;
  /** Text subtitles (SRT, ASS, WebVTT, mov_text); false for picture subtitles (PGS, DVD). */
  text: boolean;
}
export interface ProbeChapter {
  /** Seconds. */
  start: number;
  end: number;
  title: string | null;
}
/** Mirrors `MediaProbe` in src-tauri/src/ffmpeg.rs. */
export interface MediaProbe {
  duration: number | null;
  /** Whole-file bits per second. */
  bitrate: number | null;
  container: string;
  video: ProbeVideo | null;
  audio: ProbeAudio[];
  subtitles: ProbeSubtitle[];
  chapters: ProbeChapter[];
}
export interface SoundProgress {
  path: string;
  stream: number;
  percent: number;
}
/** Mirrors `VideoInfo` in src-tauri/src/video_info.rs (Media Foundation, used without FFmpeg). */
export interface VideoInfo {
  duration: number | null;
  bytes: number;
  bitrate: number | null;
  videoCodec: string | null;
  width: number | null;
  height: number | null;
  fps: number | null;
  videoBitrate: number | null;
  rotation: number | null;
  hdr: string | null;
  audioCodec: string | null;
  sampleRate: number | null;
  channels: number | null;
  audioBitrate: number | null;
}

/** Where FFmpeg was found (bundled next to Lumen, PATH or WinGet). */
export const ffmpegStatus = () => invoke<FfmpegStatus>("ffmpeg_status");
/** Every stream and chapter of a media file; rejects with Unsupported "ffmpeg_missing" without FFmpeg. */
export const mediaProbe = (path: string) => invoke<MediaProbe>("media_probe", { path });
/** Mirrors `SoundReady` in src-tauri/src/ffmpeg_commands.rs. */
export interface SoundReady {
  /** The track plays as a WAV Rust makes on request (lossless tracks): pass it on to `soundUrl`. */
  streamed: boolean;
}
/**
 * Makes audio stream `stream` (absolute index) playable with all its channels; resolves when
 * `soundUrl` plays. A lossy track is decoded into a cached copy first (`sound-progress`); a
 * lossless one resolves at once and is decoded while it plays.
 */
export const prepareSound = (path: string, stream: number) => invoke<SoundReady>("prepare_sound", { path, stream });
export const cancelSound = (path: string) => invoke<null>("cancel_sound", { path });
export const onSoundProgress = (cb: (e: SoundProgress) => void): Promise<UnlistenFn> =>
  listen<SoundProgress>("sound-progress", (ev) => cb(ev.payload));
/**
 * A text subtitle stream inside the file as WebVTT text. The first one of a file reads the whole
 * file (every text stream at once, sending `subtitles-progress`); the others then come from memory.
 */
export const embeddedSubtitles = (path: string, stream: number) => invoke<string>("embedded_subtitles", { path, stream });
/** Stops reading the subtitles of `path`; a waiting `embeddedSubtitles` rejects with Io "cancelled". */
export const cancelSubtitles = (path: string) => invoke<null>("cancel_subtitles", { path });
export interface SubtitlesProgress {
  path: string;
  percent: number;
}
export const onSubtitlesProgress = (cb: (e: SubtitlesProgress) => void): Promise<UnlistenFn> =>
  listen<SubtitlesProgress>("subtitles-progress", (ev) => cb(ev.payload));
/** Codecs, size, frame rate and bit rates read by Windows (the fallback without FFmpeg). */
export const videoInfo = (path: string) => invoke<VideoInfo>("video_info", { path });
