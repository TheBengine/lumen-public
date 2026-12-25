import { useCallback, useEffect, useRef, useState } from "react";
import { isSavedRecord, resetMessage } from "../editor/session";
import { getEdits } from "../lib/api";
import type { FolderListing } from "../lib/types";
import { errorText } from "./messages";

/**
 * The folder's images with a stored recipe not saved since its last change (the grid's "edited"
 * dots). Reloaded when the folder changes, whenever the grid is shown again (the editor stores
 * recipes before it closes) and on `refreshEdited` (after a save).
 */
export function useEditedPaths(
  listing: FolderListing | null,
  onGrid: boolean,
  showMessage: (text: string, error?: boolean) => void,
) {
  const [editedPaths, setEditedPaths] = useState<ReadonlySet<string>>(() => new Set());
  const listingRef = useRef(listing);
  listingRef.current = listing;
  const seq = useRef(0);
  const refreshEdited = useCallback(() => {
    const l = listingRef.current;
    if (!l) return;
    const mine = ++seq.current;
    const images = l.files.filter((f) => f.kind === "image").map((f) => f.path);
    getEdits(images).then(
      (res) => {
        if (mine !== seq.current) return;
        setEditedPaths(new Set(Object.keys(res.records).filter((p) => !isSavedRecord(res.records[p]))));
        if (res.reset.length > 0) showMessage(resetMessage(res.reset.length));
      },
      (e) => {
        if (mine !== seq.current) return;
        console.error("get_edits failed", e);
        showMessage(errorText(e, "load the stored edits"), true);
      },
    );
  }, [showMessage]);
  const folder = listing?.path;
  useEffect(() => {
    if (onGrid && folder) refreshEdited();
  }, [onGrid, folder, refreshEdited]);
  return { editedPaths, refreshEdited };
}
