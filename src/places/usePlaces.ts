import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../app/messages";
import { samePath } from "../app/paths";
import { movePin, pinFolder, places as loadPlaces, recentFolders, unpinFolder, type Places, type Place } from "../lib/api";
import { forgetRecent as forgetRecentFolder } from "../lib/shellApi";
import { driveWatch } from "./driveWatch";
import { announcePlacesChange, onPlacesChange } from "./placesEvents";

/** Drives are asked again when the window gets focus, at most this often (a USB disk was plugged in). */
const DRIVES_REFRESH_MS = 5000;

const EMPTY: Places = { pinned: [], known: [], drives: [] };

/**
 * The sidebar's data: pinned folders (only those whose folder is there now), known folders, drives
 * (from the backend) and recent folders. Recent folders follow the open folder; pins and drives
 * refresh on window focus and when a drive comes or goes. Pins and recent folders changed
 * elsewhere (Settings, the start screen) are followed at once (placesEvents.ts).
 */
export function usePlaces(folder: string | null, showMessage: (text: string, error?: boolean) => void) {
  const [data, setData] = useState<Places>(EMPTY);
  const [recent, setRecent] = useState<string[]>([]);
  const lastLoad = useRef(0);
  const messageRef = useRef(showMessage);
  messageRef.current = showMessage;

  const refresh = useCallback(() => {
    lastLoad.current = Date.now();
    loadPlaces().then(setData, (e) => {
      console.error("places failed", e);
      messageRef.current(errorText(e, "list the drives"), true);
    });
  }, []);
  useEffect(() => {
    refresh();
    const onFocus = () => {
      if (Date.now() - lastLoad.current >= DRIVES_REFRESH_MS) refresh();
    };
    window.addEventListener("focus", onFocus);
    // A drive that comes or goes while Lumen is in front: its pinned folders appear or leave.
    const unwatch = driveWatch.subscribe(() => refresh());
    return () => {
      window.removeEventListener("focus", onFocus);
      unwatch();
    };
  }, [refresh]);

  useEffect(() => {
    let live = true;
    recentFolders().then(
      (r) => live && setRecent(r),
      (e) => console.error("recent_folders failed", e),
    );
    return () => {
      live = false;
    };
  }, [folder]);

  useEffect(
    () =>
      onPlacesChange((c) => {
        if (c.kind === "pins") setData((d) => ({ ...d, pinned: c.pinned }));
        else recentFolders().then(setRecent, (e) => console.error("recent_folders failed", e));
      }),
    [],
  );

  /** Takes `path` off the recent folders: its row leaves now, and the list is read again after. */
  const forgetRecent = useCallback((path: string) => {
    setRecent((r) => r.filter((p) => !samePath(p, path)));
    forgetRecentFolder(path)
      .catch((e) => {
        console.error("forget_recent failed", e);
        messageRef.current(errorText(e, "remove the folder from the list"), true);
      })
      // Also after a failure: the row comes back when the folder is still recent.
      .then(() => announcePlacesChange({ kind: "recent" }));
  }, []);

  const change = useCallback((what: string, run: () => Promise<Place[]>) => {
    run().then(
      // Said aloud, so every list of pins follows (this one too, in the listener above).
      (pinned) => announcePlacesChange({ kind: "pins", pinned }),
      (e) => {
        console.error(`${what} failed`, e);
        messageRef.current(errorText(e, what === "pin_folder" ? "pin the folder" : "change the pinned folders"), true);
      },
    );
  }, []);
  const pin = useCallback((path: string) => change("pin_folder", () => pinFolder(path)), [change]);
  const unpin = useCallback((path: string) => change("unpin_folder", () => unpinFolder(path)), [change]);
  const move = useCallback((path: string, by: -1 | 1) => change("move_pin", () => movePin(path, by)), [change]);

  return { data, recent, pin, unpin, move, forgetRecent, refresh };
}
