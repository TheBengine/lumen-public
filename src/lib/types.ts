import type { Recipe } from "../editor/recipe";

export type { Recipe };

// TypeScript mirrors of the Rust serde types (src-tauri/src/{scan,db,watch,launch,error,commands}.rs).

export type MediaKind = "image" | "video" | "audio";

export interface Entry {
  path: string;
  name: string;
  kind: MediaKind;
  ext: string;
  size: number;
  modifiedMs: number;
  /** The thumbnail of this version was cached when the folder was listed. */
  thumb?: boolean;
  /** Only in the cloud: reading it would download it, so only opening it does (src-tauri/src/cloud.rs). */
  online?: boolean;
  /** Name order from Rust (name_order.rs): compare as plain strings. */
  sortKey: string;
}

export interface FolderEntry {
  path: string;
  name: string;
  modifiedMs: number;
  /** As the directory entry reports it (0 for folders on NTFS); part of the thumbnail URL. */
  size?: number;
  /** The folder's preview was cached when the folder was listed. */
  thumb?: boolean;
  sortKey: string;
}

export interface FolderListing {
  path: string;
  folders: FolderEntry[];
  files: Entry[];
}

export interface OpenResult {
  listing: FolderListing;
  fellBackFrom: string | null;
}

export type SortKey = "name" | "modified" | "size" | "type" | "rating" | "taken";
/** Date headings in folders sorted by a date (src-tauri/src/commands.rs `DateSplit`). */
export type DateSplit = "off" | "day" | "month";
export type Filter = "all" | "image" | "video" | "audio";
export type RatingFilter = "any" | "1" | "2" | "3" | "4" | "5" | "rejected" | "unrated";

export interface ViewState {
  folder: string;
  scrollOffset: number;
  selectedPath: string | null;
  sort: SortKey;
  sortDesc: boolean;
  filter: Filter;
  thumbSize: number;
  ratingFilter: RatingFilter;
  /** Only files with this tag (any case); null shows every file. */
  tagFilter: string | null;
}

export interface FolderChange {
  added: Entry[];
  removed: string[];
  modified: Entry[];
  foldersChanged: boolean;
  /** Changes may have been lost (watcher overflow or error): list the folder again. */
  rescan?: boolean;
}

export type LaunchTarget =
  | { type: "folder"; folder: string }
  | { type: "file"; folder: string; file: string; /** Where a video starts. */ startMs?: number };

export type MediaError =
  | { kind: "NotFound" | "AccessDenied" | "Unsupported" | "Decode" | "Io" | "InUse" | "OnlineOnly"; message: string }
  | { kind: "HeifExtensionMissing" | "RawExtensionMissing" | "DiskFull" };

export interface CacheStatus {
  memoryOnly: boolean;
}

export interface ThumbFailed {
  path: string;
  error: MediaError;
}

/** Thumbnails that finished since the last batch (`thumbs-ready`, src-tauri/src/thumbs.rs). */
export interface ThumbBatch {
  ready: string[];
  failed: ThumbFailed[];
}

/** What a media file contains (src-tauri/src/media_info.rs). */
export interface MediaInfo {
  path: string;
  /** As displayed (EXIF rotation applied). */
  width: number | null;
  height: number | null;
  /** The camera's wall-clock time written as UTC: format with `timeZone: "UTC"`. */
  takenMs: number | null;
  durationMs: number | null;
}

/** `webpLossless`: WebP with the lossless bitstream (screenshots, UI art). */
export type OutputFormat = "jpeg" | "png" | "webp" | "webpLossless" | "jxl" | "bmp";

/** Oriented (as displayed) source size plus the save defaults for its format. */
export interface EditInfo {
  width: number;
  height: number;
  animated: boolean;
  defaultFormat: OutputFormat;
  defaultQuality: number;
  sourceExt: string;
}

/** One answer of `editInfos`: exactly one of `info` / `error`. */
export interface EditInfoResult {
  path: string;
  info?: EditInfo;
  error?: MediaError;
}

/** `autoAdjust`: Auto light and white balance, in recipe units (`warmth` is Temperature). */
export interface AutoAdjust {
  exposure: number;
  contrast: number;
  highlights: number;
  shadows: number;
  whites: number;
  blacks: number;
  warmth: number;
  tint: number;
}

/** An editor preset: light and colour only (the recipe's other fields are the defaults). */
export interface Preset {
  name: string;
  builtIn: boolean;
  recipe: Recipe;
}

/** `editHistogram`: 256 bins each for R, G, B and luma over the opaque pixels. */
export interface Histogram {
  r: number[];
  g: number[];
  b: number[];
  l: number[];
  total: number;
  /** Pixels with a channel at 255. */
  clippedHigh: number;
  /** Pixels black in every channel. */
  clippedLow: number;
}

export interface EditRecord {
  recipe: Recipe;
  updatedMs: number;
  savedPath: string | null;
  savedMs: number | null;
}

export interface EditsResult {
  records: Record<string, EditRecord>;
  /** Paths whose stored edit was dropped because the file changed on disk. */
  reset: string[];
}

export interface EditSettings {
  outputSubfolder: string;
  /** Saving replaces the original (it goes to the Recycle Bin) instead of making a copy. */
  replaceOriginal: boolean;
  /** Saved images are scaled down to this longer side; null keeps the size. */
  maxEdge: number | null;
  /** What of the source's metadata saved images keep. */
  metadata: MetadataMode;
}

/** "keep": everything; "noLocation": all but GPS (and maker notes); "none": only the colour profile. */
export type MetadataMode = "keep" | "noLocation" | "none";

export interface ExportItem {
  path: string;
  recipe: Recipe;
  /** Omitted: the source format's default. */
  format?: OutputFormat;
  quality?: number;
  /** Put the result in the original's place instead of the subfolder (HEIC/AVIF/GIF take the new extension). */
  replace?: boolean;
  /** Scale down to this longer side (never up). */
  maxEdge?: number;
  /** Omitted: keep all metadata. */
  metadata?: MetadataMode;
}

export interface ExportOutcome {
  output: string;
  lossless: boolean;
  /** Lossless was wanted but the size is not MCU-aligned: saved at quality 95. */
  reencoded: boolean;
  /** The result took the original's place (`output` may have a new extension). */
  replaced: boolean;
  /** A lossless crop's left or top edge moved out this far (px) to the JPEG's block grid. */
  edgeMoved?: number;
  /** The original has 16 bits per channel and the saved image 8. */
  depthReduced?: boolean;
}

/** Exactly one of `outcome` / `error` is present. */
export interface ExportProgress {
  job: number;
  path: string;
  done: number;
  total: number;
  outcome?: ExportOutcome;
  error?: MediaError;
}

export interface ExportFinished {
  job: number;
  cancelled: boolean;
}

// Library and file operations (src-tauri/src/{library,fileops,file_commands}.rs).

/** Present only for files with a rating, reject flag or tag. */
export interface FileMeta {
  stars: number;
  rejected: boolean;
  tags: string[];
}

export interface TagCount {
  name: string;
  count: number;
}

export interface SearchQuery {
  /** Words matched against tag prefixes, file names and folder names; all must match. */
  text: string;
  /** At least this many stars; null or 0 = any. */
  minStars?: number | null;
  rejected: boolean;
  unrated: boolean;
}

export interface SearchResult {
  /** Folders whose name matches (none when the search asks for stars, rejected or unrated). */
  folders: FolderEntry[];
  files: Entry[];
  /** More than 5 000 files matched; only the newest 5 000 are listed. */
  capped: boolean;
  /** There may be more folders: the look on disk ran out of time, or too many matched. */
  foldersCut: boolean;
}

export type ConflictPolicy = "ask" | "keepBoth" | "skip" | "replace" | "skipIdentical" | "replaceIfNewer" | "replaceIfLarger";

/** One file of a batch. `recycled` (sent to the Recycle Bin or deleted) comes only from `recycleFiles`. */
export type FileResult =
  | { status: "done"; from: string; to: string }
  | { status: "conflict"; from: string; existing: string }
  | { status: "skipped"; from: string; /** "cancelled", or why it was left alone. */ reason?: string }
  | { status: "failed"; from: string; error: MediaError }
  | { status: "recycled"; from: string };

/** What a move, copy or paste did (Rust `TransferOutcome`). */
export interface TransferOutcome {
  /** One per item, in order. */
  results: FileResult[];
  /** `from` of the items that are folders. */
  folders: string[];
  /** `from` of items moved or copied in part although not done (a merge that stopped half way). */
  partial: string[];
  /** The batch was journaled: one Undo (Ctrl+Z) reverses it. */
  journaled: boolean;
}

export interface RenamePreview {
  from: string;
  /** Empty when the new name could not be built. */
  to: string;
  /** Why this file blocks Apply, or null. */
  error: string | null;
}

export interface UndoReport {
  /** The batch's toast text, e.g. "Moved 12 files to Ferie". */
  label: string;
  done: number;
  /** Files left alone, with the reason. */
  skipped: { path: string; reason: string }[];
}

export interface ViewerPrefs {
  nextAfterRating: boolean;
}

/** Library rows that followed files moved or renamed outside Lumen, as [old, new]. */
export interface LibraryChanged {
  moved: [string, string][];
}

/** What a sound is (mirrors `AudioInfo` in src-tauri/src/audio/decode.rs). */
export interface AudioInfo {
  sampleRate: number;
  channels: number;
  /** Stored bit depth (PCM, FLAC, ALAC); null for lossy codecs. */
  bits: number | null;
  lossless: boolean;
  codec: string;
  frames: number | null;
  /** `frames` is exact (PCM, FLAC), not the container's estimate. */
  framesExact?: boolean;
  /** WAVEFORMATEXTENSIBLE speaker mask; 0 when unknown. */
  layout?: number;
  /** Average bitrate, kbit/s. */
  bitrateKbps?: number | null;
  title: string | null;
  artist: string | null;
  album: string | null;
  /** All tags; only `audioInfo` fills this in. */
  tags?: AudioTags | null;
}

/** Mirrors `AudioTags` in src-tauri/src/audio/tags.rs. */
export interface AudioTags {
  title: string | null;
  artist: string | null;
  albumArtist: string | null;
  album: string | null;
  track: number | null;
  trackTotal: number | null;
  disc: number | null;
  discTotal: number | null;
  year: number | null;
  genre: string | null;
  composer: string | null;
  comment: string | null;
  lyrics: string | null;
  replayGain: { trackGainDb: number | null; trackPeak: number | null; albumGainDb: number | null; albumPeak: number | null };
  encoder: string | null;
  pictures: number;
}

/** A decoded sound: waveform, loudness and peaks. */
export interface AudioAnalysis {
  info: AudioInfo;
  duration: number;
  /** Decoded frames (exact). */
  frames?: number;
  /** Per bucket: [lowest, highest] sample. */
  peaks: [number, number][];
  /** Integrated loudness, LUFS; null for silence. */
  loudness: number | null;
  /** Highest sample, dBFS; null for digital silence. */
  peakDb: number | null;
  /** Highest true (inter-sample) peak, dBFS. */
  truePeakDb?: number | null;
}

/** Mirrors `TagPatch` in src-tauri/src/audio/tags.rs: a field left out stays; "" or 0 removes it. */
export interface TagPatch {
  title?: string;
  artist?: string;
  albumArtist?: string;
  album?: string;
  track?: number;
  trackTotal?: number;
  disc?: number;
  discTotal?: number;
  year?: number;
  genre?: string;
  composer?: string;
  comment?: string;
}

/** Loudness of the kept part and what Normalize adds (`audio_normalize_gain`). */
export interface AudioNormalizeInfo {
  gainDb: number;
  loudness: number | null;
  peakDb: number | null;
  truePeakDb: number | null;
}

/** Mirrors `AudioOutput` in src-tauri/src/audio/mod.rs; a field left out keeps the default. */
export interface AudioOutput {
  bitrateKbps?: number;
  bits?: number;
  sampleRate?: number;
  channels?: number;
}

export type AudioFormat = "wav" | "flac" | "mp3" | "aac" | "opus";

/** Mirrors `AudioEdit` in src-tauri/src/audio/mod.rs. */
export interface AudioEdit {
  start: number;
  end: number | null;
  /** Removed parts inside the kept part, [from, to) in source seconds, sorted and apart. */
  cuts?: [number, number][];
  gainDb: number;
  normalize: boolean;
  fadeIn: number;
  fadeOut: number;
  speed: number;
  /** Limit peaks to -1 dBFS instead of letting them clip. */
  limit?: boolean;
}
