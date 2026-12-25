import { invoke } from "@tauri-apps/api/core";

// Commands of src-tauri/src/places.rs for Settings (the sidebar's own are in lib/api.ts).
// Every command rejects with a `MediaError`.

/** A pinned folder and whether its folder is there now. */
export interface PinStatus {
  path: string;
  label: string;
  available: boolean;
}
/** Every pinned folder, in the user's order: also the ones the sidebar hides. */
export const pinnedStatus = () => invoke<PinStatus[]>("pinned_status");
/** Empties the recent folders and the taskbar jump list; resolves to how many there were. */
export const clearRecentFolders = () => invoke<number>("clear_recent_folders");
