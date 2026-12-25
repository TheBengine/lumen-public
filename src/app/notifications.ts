import { useCallback, useRef, useState } from "react";

/** One notification surface for the whole app: a bottom-centre stack above every screen. */

export type NoteKind = "info" | "error";

export interface NoteAction {
  label: string;
  run(): void;
}

export interface NoteInput {
  text: string;
  kind?: NoteKind;
  /** Shown after the text in `--danger` (e.g. "2 files were skipped"). */
  detail?: string | null;
  action?: NoteAction;
  /** Stays until dismissed. */
  sticky?: boolean;
  /** A note with the same key replaces the earlier one (e.g. the file-operation toast). */
  key?: string;
  /** Overrides the kind's default duration. */
  ms?: number;
}

export interface Note extends Required<Pick<NoteInput, "text" | "kind">> {
  id: number;
  detail: string | null;
  action?: NoteAction;
  sticky: boolean;
  key?: string;
  /** null: no timer. */
  ms: number | null;
}

export const INFO_MS = 4000;
export const ERROR_MS = 10000;
export const MAX_NOTES = 3;

export function makeNote(id: number, n: NoteInput): Note {
  const kind = n.kind ?? "info";
  const sticky = !!n.sticky;
  return {
    id,
    text: n.text,
    kind,
    detail: n.detail ?? null,
    action: n.action,
    sticky,
    key: n.key,
    ms: sticky ? null : (n.ms ?? (kind === "error" ? ERROR_MS : INFO_MS)),
  };
}

/**
 * Adds `note` to the stack (newest last). A note with the same key, or the same text and kind,
 * replaces the old one instead of stacking a copy. Over `MAX_NOTES`, the oldest timed note goes
 * first (sticky ones only when nothing else is left).
 */
export function pushNote(list: readonly Note[], note: Note, max = MAX_NOTES): Note[] {
  const same = (n: Note) => (note.key !== undefined ? n.key === note.key : n.text === note.text && n.kind === note.kind);
  const next = [...list.filter((n) => !same(n)), note];
  while (next.length > max) {
    const i = next.findIndex((n) => !n.sticky);
    next.splice(i >= 0 && i < next.length - 1 ? i : 0, 1);
  }
  return next;
}

export type Notify = (n: NoteInput) => number;

export function useNotifications() {
  const [notes, setNotes] = useState<Note[]>([]);
  const nextId = useRef(0);
  const notify = useCallback<Notify>((n) => {
    const note = makeNote(++nextId.current, n);
    setNotes((list) => pushNote(list, note));
    return note.id;
  }, []);
  const dismiss = useCallback((id: number) => setNotes((list) => list.filter((n) => n.id !== id)), []);
  /** The old `(text, error)` signature many components use. */
  const showMessage = useCallback((text: string, error = false) => void notify({ text, kind: error ? "error" : "info" }), [notify]);
  return { notes, notify, dismiss, showMessage };
}
