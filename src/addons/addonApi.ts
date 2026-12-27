// Add-ons: large parts fetched when the user asks for them (src-tauri/src/addons.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface AddonStatus {
  installed: boolean;
  downloading: boolean;
  /** Bytes fetched so far, also of a download that was stopped; and in all. */
  done: number;
  total: number;
}
export interface AddonProgress {
  id: string;
  done: number;
  total: number;
}

export const addonStatus = (id: string) => invoke<AddonStatus>("addon_status", { id });
export const stopAddon = (id: string) => invoke<null>("addon_stop", { id });
export const onAddonProgress = (cb: (p: AddonProgress) => void): Promise<UnlistenFn> => listen<AddonProgress>("addon", (e) => cb(e.payload));

const listeners = new Set<(id: string) => void>();
/** An add-on was installed, removed, or its download stopped. */
export function onAddonChange(cb: (id: string) => void): () => void {
  listeners.add(cb);
  return () => void listeners.delete(cb);
}
const changed = (id: string) => listeners.forEach((cb) => cb(id));

/** True when it is installed, false when the download was stopped. */
export const installAddon = (id: string) => invoke<boolean>("addon_install", { id }).finally(() => changed(id));
export const removeAddon = (id: string) => invoke<null>("addon_remove", { id }).finally(() => changed(id));
