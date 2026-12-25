import { samePath } from "./paths";

/** A rescan (subfolder list changed) must never compete with a user navigation. */
export const shouldStartRefresh = (navInFlight: boolean) => !navInFlight;

/** Apply a refresh result only if no navigation started since, and we are still in that folder. */
export function shouldApplyRefresh(o: {
  startSeq: number;
  currentSeq: number;
  currentPath: string | null;
  refreshedPath: string;
}): boolean {
  return o.startSeq === o.currentSeq && o.currentPath !== null && samePath(o.currentPath, o.refreshedPath);
}
