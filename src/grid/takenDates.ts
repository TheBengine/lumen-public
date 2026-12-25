import { useEffect, useRef, useState } from "react";
import { errorText } from "../app/messages";
import { datesTaken } from "../lib/api";
import type { Entry, FolderListing } from "../lib/types";

interface Known {
  size: number;
  modifiedMs: number;
  /** Answered without the file's contents: asked again once it is downloaded. */
  online: boolean;
  ms: number;
}

/**
 * "Date taken" sort keys of one listing's files, per file version (Rust reads them; this only
 * remembers the answers). Switching folders forgets the previous folder's dates.
 */
export class TakenDates {
  private known = new Map<string, Known>();
  private folder: string | null = null;

  /** The files of `folder` whose date is not known for their current version. */
  missing(folder: string, files: Entry[]): Entry[] {
    if (folder !== this.folder) {
      this.folder = folder;
      this.known.clear();
    }
    const out: Entry[] = [];
    for (const f of files) {
      const k = this.known.get(f.path);
      if (!k || k.size !== f.size || k.modifiedMs !== f.modifiedMs || k.online !== !!f.online) out.push(f);
    }
    return out;
  }

  /** Answers for `files` of `folder` (dropped when another folder is open by now). */
  set(folder: string, files: Entry[], dates: number[]) {
    if (folder !== this.folder) return;
    files.forEach((f, i) => {
      const ms = dates[i];
      if (ms !== undefined) this.known.set(f.path, { size: f.size, modifiedMs: f.modifiedMs, online: !!f.online, ms });
    });
  }

  get = (path: string): number | undefined => this.known.get(path)?.ms;
}

/**
 * Asks Rust for the dates taken of the listing's files while `active` (sorting by date taken),
 * only for files it does not know yet. `version` changes when new dates arrived (re-sort then).
 */
export function useDatesTaken(listing: FolderListing | null, active: boolean, onMessage: (text: string, error?: boolean) => void) {
  const store = useRef(new TakenDates()).current;
  const asking = useRef(new Set<string>());
  const [version, setVersion] = useState(0);
  const messageRef = useRef(onMessage);
  messageRef.current = onMessage;

  useEffect(() => {
    if (!active || !listing) return;
    const folder = listing.path;
    const todo = store.missing(folder, listing.files).filter((f) => !asking.current.has(f.path));
    if (todo.length === 0) return;
    for (const f of todo) asking.current.add(f.path);
    datesTaken(todo.map((f) => ({ path: f.path, size: f.size, modifiedMs: f.modifiedMs })))
      .then(
        (dates) => {
          store.set(folder, todo, dates);
          setVersion((v) => v + 1);
        },
        (e) => {
          console.error("dates_taken failed", e);
          messageRef.current(errorText(e, "read the dates taken"), true);
        },
      )
      .finally(() => {
        for (const f of todo) asking.current.delete(f.path);
      });
  }, [listing, active, store]);

  return { get: store.get, version };
}
