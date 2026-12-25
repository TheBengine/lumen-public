import { useEffect, useRef } from "react";
import type { Note } from "../app/notifications";
import { CloseIcon } from "../topbar/icons";

/** How long a file-operation toast (with its Undo) stays. */
export const TOAST_MS = 6000;

/** A finished file operation, as useFileActions reports it; App turns it into a note. */
export interface ToastState {
  id: number;
  text: string;
  /** Shown after the text in `--danger`. */
  failure: string | null;
  /** Shows the Undo button. */
  undo?: () => void;
}

interface Props {
  notes: readonly Note[];
  onDismiss(id: number): void;
}

/**
 * Every notification, bottom centre above every screen (also the fullscreen viewer), newest at
 * the bottom. Timers pause while a toast is hovered or focused.
 */
export default function ToastStack({ notes, onDismiss }: Props) {
  // The live region stays mounted so screen readers announce each new toast.
  return (
    <div className="toast-region" role="status" aria-live="polite">
      {notes.map((n) => (
        <ToastItem key={n.id} note={n} onDismiss={onDismiss} />
      ))}
    </div>
  );
}

function ToastItem({ note, onDismiss }: { note: Note; onDismiss(id: number): void }) {
  const timer = useRef<number | undefined>(undefined);
  const start = () => {
    window.clearTimeout(timer.current);
    if (note.ms !== null) timer.current = window.setTimeout(() => onDismiss(note.id), note.ms);
  };
  const pause = () => window.clearTimeout(timer.current);
  useEffect(() => {
    start();
    return pause;
    // One timer per note.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note.id]);

  const error = note.kind === "error";
  return (
    <div
      className={error ? "toast error" : "toast"}
      role={error ? "alert" : undefined}
      onMouseEnter={pause}
      onMouseLeave={start}
      onFocus={pause}
      onBlur={start}
    >
      <span className="toast-text">
        {note.text}
        {note.detail && (
          <>
            {" · "}
            <span className="toast-failure">{note.detail}</span>
          </>
        )}
      </span>
      {note.action && (
        <button
          type="button"
          className="btn toast-action"
          // Keeps keyboard focus where it was (the grid) when clicked with the mouse.
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => {
            onDismiss(note.id);
            note.action!.run();
          }}
        >
          {note.action.label}
        </button>
      )}
      {(error || note.sticky) && (
        <button
          type="button"
          className="btn icon toast-close"
          aria-label="Dismiss"
          title="Dismiss"
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => onDismiss(note.id)}
        >
          <CloseIcon />
        </button>
      )}
    </div>
  );
}
