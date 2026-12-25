import type { MediaError } from "../lib/types";

export const CACHE_WARNING = "Thumbnail cache unavailable \u2014 thumbnails won't be saved";

export function isMediaError(e: unknown): e is MediaError {
  return typeof e === "object" && e !== null && typeof (e as { kind?: unknown }).kind === "string";
}

/**
 * Human text for a failed command. `what` completes "Couldn't ...". `folder` says the command was
 * about a folder (opening one), so "not found" and "access denied" name the folder.
 */
export function errorText(e: unknown, what: string, opts: { folder?: boolean } = {}): string {
  if (!isMediaError(e)) return `Couldn't ${what}: ${String(e)}`;
  switch (e.kind) {
    case "NotFound":
      return opts.folder ? "Folder not found." : `Couldn't ${what}: the file was not found.`;
    case "AccessDenied":
      return opts.folder ? "Access to this folder was denied." : `Couldn't ${what}: access was denied.`;
    case "HeifExtensionMissing":
      return "HEIF Image Extensions are not installed.";
    case "RawExtensionMissing":
      return "Raw Image Extension is not installed.";
    case "DiskFull":
      return "The disk is full.";
    case "InUse":
      return `Couldn't ${what}: the file is in use by another program.`;
    case "OnlineOnly":
      return `Couldn't ${what}: the file is only online.`;
    default:
      return `Couldn't ${what}: ${e.message}`;
  }
}

export const HEIF_STORE_URL = "ms-windows-store://pdp/?ProductId=9PMMSR1CGPWG";
/** Windows' camera raw codec (CR2, NEF, ARW, DNG, ...). */
export const RAW_STORE_URL = "ms-windows-store://pdp/?ProductId=9NCTDW2W1BH8";

/** Short text for a tile whose thumbnail could not be made; `storeUrl` adds the Microsoft Store button. */
export function thumbFailureText(e: MediaError): { text: string; storeUrl: string | null } {
  switch (e.kind) {
    case "HeifExtensionMissing":
      return { text: "Needs HEIF Image Extensions", storeUrl: HEIF_STORE_URL };
    case "RawExtensionMissing":
      return { text: "Needs Raw Image Extension", storeUrl: RAW_STORE_URL };
    case "Unsupported":
      return { text: "Format not supported", storeUrl: null };
    case "NotFound":
      return { text: "File not found", storeUrl: null };
    case "AccessDenied":
      return { text: "Access denied", storeUrl: null };
    case "InUse":
      return { text: "In use by another program", storeUrl: null };
    case "OnlineOnly":
      return { text: "Only online", storeUrl: null };
    case "Decode":
    case "Io":
    default:
      // Unknown kinds (a newer backend) must not throw during render.
      return { text: "Can't read this file", storeUrl: null };
  }
}

export const ANIMATED_MESSAGE = "Animated images can't be edited yet";

export const NOT_EDITABLE_MESSAGE = "TIFF and raw files can't be edited";

export const NO_CLIPBOARD_FILES = "The clipboard has no files.";
