import { openUrl } from "@tauri-apps/plugin-opener";
import { memo, useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { thumbFailureText } from "../app/messages";
import { sharpThumbUrl, thumbUrl } from "../lib/mediaUrl";
import type { Entry, FolderEntry, MediaError, MediaInfo } from "../lib/types";
import { AudioIcon, BrokenImageIcon, CheckIcon, CloudIcon, FolderIcon, PlayIcon } from "../topbar/icons";
import { formatDuration } from "./duration";
import HoverScrub from "./HoverScrub";
import { infoStore } from "./infoStore";
import { metaStore } from "../library/metaStore";
import { thumbOf, thumbStore, type ThumbState } from "./thumbStore";
import { fileTooltip, folderTooltip } from "./tileInfo";
import RenameInline from "../fileops/RenameInline";
import { cutStore } from "../fileops/cutStore";

export type TileItem =
  | { type: "folder"; entry: FolderEntry }
  | { type: "file"; entry: Entry };

interface TileProps {
  id: string;
  index: number;
  entry: Entry | FolderEntry;
  isFolder: boolean;
  selected: boolean;
  marked: boolean;
  /** A stored edit not saved since its last change. */
  edited: boolean;
  onActivate(index: number, mods: { shift: boolean; ctrl: boolean }): void;
  /** Right-click on the tile at window point (x, y). */
  onContext(index: number, x: number, y: number): void;
  /** A press that may become a drag (file tiles only). */
  onPress(index: number, e: React.PointerEvent): void;
  /** The name is being edited (`F2`). */
  renaming: boolean;
  /** Resolves to an error message, or null when the rename went through. */
  onRename(path: string, newName: string): Promise<string | null>;
  onRenameCancel(): void;
  onMessage(text: string, error?: boolean): void;
  /** The tile shows more device pixels than a normal thumbnail has: images load a sharp one too. */
  sharp?: boolean;
}

/** This tile's thumbnail state; only events for its own path re-render it. */
function useThumbState(entry: { path: string; thumb?: boolean }): ThumbState {
  const path = entry.path;
  const subscribe = useCallback((l: () => void) => thumbStore.subscribe(l, path), [path]);
  return useSyncExternalStore(subscribe, () => thumbOf(entry));
}

const noUnsubscribe = () => {};

const useFileMeta = (path: string, enabled: boolean) => {
  const subscribe = useCallback(
    (l: () => void) => (enabled ? metaStore.subscribe(l, path) : noUnsubscribe),
    [path, enabled],
  );
  return useSyncExternalStore(subscribe, () => (enabled ? metaStore.get(path) : undefined));
};

const useInfo = (path: string, enabled: boolean): MediaInfo | undefined => {
  const subscribe = useCallback((l: () => void) => (enabled ? infoStore.subscribe(l, path) : noUnsubscribe), [path, enabled]);
  return useSyncExternalStore(subscribe, () => (enabled ? infoStore.get(path) : undefined));
};

/** Whether the file or folder is cut (waiting for a paste); only its own tile hears a change. */
const useCut = (path: string): boolean => {
  const subscribe = useCallback((l: () => void) => cutStore.subscribe(l, path), [path]);
  return useSyncExternalStore(subscribe, () => cutStore.has(path));
};

/** How long a large tile stays on screen before it asks for its sharp thumbnail. */
const SHARP_DELAY_MS = 250;

/** The entry's thumbnail URL, naming its exact version (served from cache without a stat). */
const urlOf = (entry: Entry | FolderEntry) => thumbUrl(entry.path, entry.modifiedMs, entry.size ?? 0);

function Tile({ id, index, entry, isFolder, selected, marked, edited, onActivate, onContext, onPress, renaming, onRename, onRenameCancel, onMessage, sharp }: TileProps) {
  const name = entry.name;
  const meta = useFileMeta(entry.path, !isFolder);
  const info = useInfo(entry.path, !isFolder);
  const stars = meta?.stars ?? 0;
  const rejected = meta?.rejected ?? false;
  const cut = useCut(entry.path);
  const label = (
    isFolder
      ? [`Folder ${name}`, cut && "cut"]
      : [name, (entry as Entry).kind === "video" && "video", edited && "edited, not saved", stars > 0 && `${stars} ${stars === 1 ? "star" : "stars"}`, rejected && "rejected", cut && "cut"]
  )
    .filter(Boolean)
    .join(", ");
  const title = isFolder ? folderTooltip(entry as FolderEntry) : fileTooltip(entry as Entry, info);
  return (
    <div
      id={id}
      role="option"
      aria-selected={selected}
      aria-checked={marked || undefined}
      aria-label={label}
      title={renaming ? undefined : title}
      className={`tile ${isFolder ? "folder" : `file ${(entry as Entry).kind}`}${rejected ? " rejected" : ""}${cut ? " cut" : ""}${selected ? " selected" : ""}${marked ? " marked" : ""}`}
      onClick={(e) => onActivate(index, { shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey })}
      onContextMenu={(e) => {
        e.preventDefault();
        onContext(index, e.clientX, e.clientY);
      }}
      onPointerDown={(e) => onPress(index, e)}
      data-drop-path={isFolder ? entry.path : undefined}
    >
      {isFolder ? (
        <FolderArt entry={entry as FolderEntry} />
      ) : (
        <FileArt entry={entry as Entry} info={info} sharp={sharp} onMessage={onMessage} />
      )}
      {(stars > 0 || rejected) && (
        <span className="tile-rating" aria-hidden="true">
          {rejected && <span className="tile-reject">{"✕"}</span>}
          {stars > 0 && "★".repeat(stars)}
        </span>
      )}
      {edited && <span className="tile-edited" aria-hidden="true" title="Edited, not saved" />}
      {marked && (
        <span className="tile-check" aria-hidden="true">
          <CheckIcon />
        </span>
      )}
      {renaming ? (
        <RenameInline name={name} wholeName={isFolder} onCommit={(next) => onRename(entry.path, next)} onCancel={onRenameCancel} />
      ) : (
        <span className="tile-name">{name}</span>
      )}
    </div>
  );
}

function FileArt({ entry, info, sharp, onMessage }: { entry: Entry; info: MediaInfo | undefined; sharp?: boolean; onMessage: TileProps["onMessage"] }) {
  if (entry.kind === "image") return <ImageArt entry={entry} sharp={sharp} onMessage={onMessage} />;
  const ms = info?.durationMs ?? null;
  const text = ms === null ? "" : formatDuration(ms / 1000);
  const badge = text && <span className="tile-badge">{text}</span>;
  if (entry.kind === "audio") return <ShellArt entry={entry} icon={<AudioIcon />}>{badge}</ShellArt>;
  return (
    <ShellArt entry={entry} mark={<PlayIcon />} scrub={<HoverScrub entry={entry} durationMs={ms} />}>
      {badge}
    </ShellArt>
  );
}

/**
 * Video and audio: Windows' own thumbnail (a frame or an album cover) once it is ready. Files
 * without one keep the plain icon — a missing cover is normal, not an error. A video has its play
 * mark either way, so it never looks like a photo.
 */
function ShellArt({
  entry,
  icon,
  mark,
  scrub,
  children,
}: {
  entry: Entry;
  /** Stands in for the picture while there is none. */
  icon?: React.ReactNode;
  /** The play mark of a video, over the picture and also without one. */
  mark?: React.ReactNode;
  /** A layer between the picture (or icon) and the marks: a video's hover preview. */
  scrub?: React.ReactNode;
  children?: React.ReactNode;
}) {
  const { ready } = useThumbState(entry);
  // The ready version whose image failed to load; a newer thumbnail event retries.
  const [failed, setFailed] = useState(0);
  const picture = ready > 0 && failed !== ready;
  return (
    <div className={picture ? "tile-art" : "tile-art tile-icon"}>
      {picture ? (
        <img
          src={urlOf(entry)}
          alt=""
          loading="lazy"
          decoding="async"
          draggable={false}
          onError={() => {
            console.error("thumbnail failed to load", entry.path);
            setFailed(ready);
          }}
        />
      ) : (
        icon
      )}
      {scrub}
      {mark && (
        <span className="tile-play" aria-hidden="true">
          {mark}
        </span>
      )}
      {children}
    </div>
  );
}

/**
 * A folder: drawn as a folder (a back with a tab, and a front that carries the name) with a small
 * picture of what is in it, so it never looks like a photo or video tile. The picture is a mosaic
 * of its first pictures (made by the backend); without one the plain folder icon stands there.
 */
function FolderArt({ entry }: { entry: FolderEntry }) {
  const { ready } = useThumbState(entry);
  const [failed, setFailed] = useState(0);
  const picture = ready > 0 && failed !== ready;
  return (
    <div className="tile-art folder-art">
      <div className="folder-front">
        {picture ? (
          <img
            src={urlOf(entry)}
            alt=""
            loading="lazy"
            decoding="async"
            draggable={false}
            onError={() => {
              console.error("folder preview failed to load", entry.path);
              setFailed(ready);
            }}
          />
        ) : (
          <FolderIcon />
        )}
      </div>
    </div>
  );
}

function ImageArt({ entry, sharp, onMessage }: { entry: Entry; sharp?: boolean; onMessage: TileProps["onMessage"] }) {
  const { ready, error } = useThumbState(entry);
  // The last picture this tile showed: while a changed file's new thumbnail is being made, the
  // old one stays up instead of a blank tile.
  const [shown, setShown] = useState<string | null>(null);
  if (error?.kind === "OnlineOnly") return <OnlineArt error={error} />;
  if (error) return <BrokenArt error={error} onMessage={onMessage} />;
  if (!ready) {
    return (
      <div className="tile-art">
        {shown && <img src={shown} alt="" decoding="async" draggable={false} />}
      </div>
    );
  }
  // Remounting on every ready event (including a re-made thumb of a modified file) restarts loading and clears img errors.
  const sharpUrl = sharp && !entry.online ? sharpThumbUrl(entry.path, entry.modifiedMs, entry.size) : null;
  return <ThumbImage key={ready} url={urlOf(entry)} sharpUrl={sharpUrl} path={entry.path} onShown={setShown} onMessage={onMessage} />;
}

/**
 * The thumbnail; with `sharpUrl`, the sharp one replaces it once it has loaded (made on request
 * in Rust), so a large tile never goes blank or soft while it waits.
 */
function ThumbImage({ url, sharpUrl, path, onShown, onMessage }: { url: string; sharpUrl: string | null; path: string; onShown(url: string): void; onMessage: TileProps["onMessage"] }) {
  const [failed, setFailed] = useState(false);
  const [sharpLoaded, setSharpLoaded] = useState<string | null>(null);
  useEffect(() => {
    if (!sharpUrl || sharpLoaded === sharpUrl) return;
    const img = new Image();
    img.decoding = "async";
    img.onload = () => setSharpLoaded(sharpUrl);
    img.onerror = () => console.error("sharp thumbnail failed to load", path);
    // Only tiles that stay a moment ask: a fast scroll past them makes Rust render nothing.
    const timer = window.setTimeout(() => (img.src = sharpUrl), SHARP_DELAY_MS);
    return () => {
      window.clearTimeout(timer);
      img.onload = null;
      img.onerror = null;
      // Stops a load still running (the tile left the screen).
      img.removeAttribute("src");
    };
  }, [sharpUrl, sharpLoaded, path]);
  if (failed) return <BrokenArt error={{ kind: "Io", message: "thumbnail did not load" }} onMessage={onMessage} />;
  const src = sharpUrl && sharpLoaded === sharpUrl ? sharpUrl : url;
  return (
    <div className="tile-art">
      <img
        src={src}
        alt=""
        loading="lazy"
        decoding="async"
        draggable={false}
        onLoad={() => onShown(url)}
        onError={() => {
          console.error("thumbnail failed to load", path);
          setFailed(true);
        }}
      />
    </div>
  );
}

/** A photo that is only in the cloud: nothing is wrong with it, and opening it downloads it. */
function OnlineArt({ error }: { error: MediaError }) {
  return (
    <div className="tile-art tile-icon tile-broken">
      <CloudIcon />
      <span className="tile-reason">{thumbFailureText(error).text}</span>
    </div>
  );
}

function BrokenArt({ error, onMessage }: { error: MediaError; onMessage: TileProps["onMessage"] }) {
  const { text, storeUrl } = thumbFailureText(error);
  return (
    <div className="tile-art tile-icon tile-broken">
      <BrokenImageIcon />
      <span className="tile-reason">{text}</span>
      {storeUrl && (
        <button
          type="button"
          className="link"
          onClick={(e) => {
            e.stopPropagation();
            openUrl(storeUrl).catch((err) => {
              console.error("open Store link failed", err);
              onMessage(`Couldn't open the Microsoft Store: ${String(err)}`, true);
            });
          }}
        >
          Get it in the Store
        </button>
      )}
    </div>
  );
}

export default memo(Tile);
