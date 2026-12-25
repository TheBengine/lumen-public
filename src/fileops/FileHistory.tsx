import { useCallback, useEffect, useState } from "react";
import { fileHistory, type HistoryEntry } from "./api";
import Dialog from "./Dialog";
import "./fileops.css";

interface Props {
  /** Ctrl+Z / Ctrl+Y through the app (the queue, the toast); resolves when done. */
  onUndoRedo(which: "undo" | "redo"): Promise<void>;
  onClose(): void;
}

/** "Today 14:05", "12 Nov 09:30". */
export function historyTime(ms: number, now = Date.now()): string {
  const d = new Date(ms);
  const time = d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  const today = new Date(now);
  if (d.toDateString() === today.toDateString()) return `Today ${time}`;
  return `${d.toLocaleDateString(undefined, { day: "numeric", month: "short" })} ${time}`;
}

/** Which rows get the Undo and Redo buttons: what Ctrl+Z and Ctrl+Y would do now. */
export function historyActions(rows: HistoryEntry[]): { undo: number; redo: number } {
  const undo = rows.findIndex((r) => !r.undone);
  const redo = undo < 0 ? rows.length - 1 : undo - 1;
  return { undo, redo: redo >= 0 && rows[redo]?.undone ? redo : -1 };
}

/**
 * ⋯ → File history: the moves, copies, renames and deletes of the last 30 days (kept across
 * restarts), newest first; the newest can be undone, the last undone one redone.
 */
export default function FileHistory({ onUndoRedo, onClose }: Props) {
  const [rows, setRows] = useState<HistoryEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => {
    fileHistory().then(
      (r) => {
        setRows(r);
        setError(null);
      },
      (e) => {
        console.error("file_history failed", e);
        setError("Couldn't read the file history.");
      },
    );
  }, []);
  useEffect(load, [load]);

  const act = async (which: "undo" | "redo") => {
    setBusy(true);
    try {
      await onUndoRedo(which);
    } finally {
      setBusy(false);
      load();
    }
  };

  const { undo, redo } = rows ? historyActions(rows) : { undo: -1, redo: -1 };
  return (
    <Dialog title="File history" className="history-dialog" onEscape={onClose}>
      {error && (
        <p className="dialog-text dialog-error" role="alert">
          {error}
        </p>
      )}
      {rows && rows.length === 0 && <p className="dialog-text">Nothing yet. Moves, copies, renames and deletes show up here.</p>}
      {rows && rows.length > 0 && (
        <ol className="history-list" aria-label="File operations, newest first">
          {rows.map((r, i) => (
            <li key={`${r.atMs}-${i}`} className={r.undone ? "history-row undone" : "history-row"}>
              <span className="history-label">{r.label}</span>
              <span className="history-time">{r.undone ? `Undone · ${historyTime(r.atMs)}` : historyTime(r.atMs)}</span>
              {i === undo && (
                <button type="button" className="btn" disabled={busy} onClick={() => void act("undo")} title="Ctrl+Z">
                  Undo
                </button>
              )}
              {i === redo && (
                <button type="button" className="btn" disabled={busy} onClick={() => void act("redo")} title="Ctrl+Y">
                  Redo
                </button>
              )}
            </li>
          ))}
        </ol>
      )}
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={onClose}>
          Close
        </button>
      </div>
    </Dialog>
  );
}
