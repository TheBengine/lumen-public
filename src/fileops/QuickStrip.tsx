import { useState } from "react";
import { folderName } from "./batch";
import "./fileops.css";

const HIDDEN_KEY = "lumen.quickStrip.hidden";

function readHidden(): boolean {
  try {
    return window.localStorage.getItem(HIDDEN_KEY) === "1";
  } catch (e) {
    console.error("reading the quick strip setting failed", e);
    return false;
  }
}

function writeHidden(hidden: boolean) {
  try {
    window.localStorage.setItem(HIDDEN_KEY, hidden ? "1" : "0");
  } catch (e) {
    console.error("saving the quick strip setting failed", e);
  }
}

interface Props {
  /** The nine quick-folder slots (Shift+1–9). */
  slots: (string | null)[];
  /** A click opens the folder. */
  onOpen(folder: string): void;
  /** "Quick folders…". */
  onEdit(): void;
}

/**
 * The quick folders as drop targets above the grid: drag tiles (or files from Explorer) onto a
 * slot to move them there, click to open it. Shown once a slot is set; it folds to one button.
 */
export default function QuickStrip({ slots, onOpen, onEdit }: Props) {
  const [hidden, setHidden] = useState(readHidden);
  const set = slots.flatMap((folder, i) => (folder ? [{ folder, n: i + 1 }] : []));
  if (set.length === 0) return null;
  const toggle = () => {
    setHidden(!hidden);
    writeHidden(!hidden);
  };
  return (
    <nav className={hidden ? "quick-strip folded" : "quick-strip"} aria-label="Quick folders">
      <button
        type="button"
        className="btn icon quick-strip-toggle"
        aria-expanded={!hidden}
        aria-label={hidden ? "Show quick folders" : "Hide quick folders"}
        title={hidden ? "Show quick folders" : "Hide quick folders"}
        onClick={toggle}
      >
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <path d={hidden ? "M6 4l4 4-4 4" : "M4 6l4 4 4-4"} strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      </button>
      {hidden ? (
        <span className="quick-strip-label">Quick folders</span>
      ) : (
        <>
          <ol className="quick-slots">
            {set.map(({ folder, n }) => (
              <li key={n}>
                <button
                  type="button"
                  className="quick-slot"
                  data-drop-path={folder}
                  title={`${folder}\nDrop files here or press Shift+${n} to move them.`}
                  aria-label={`Quick folder ${n}: ${folderName(folder)}. Drop files here to move them.`}
                  onClick={() => onOpen(folder)}
                >
                  <span className="quick-slot-key" aria-hidden="true">
                    {n}
                  </span>
                  <span className="quick-slot-name">{folderName(folder)}</span>
                </button>
              </li>
            ))}
          </ol>
          <button type="button" className="btn icon" aria-label="Edit quick folders" title="Quick folders…" onClick={onEdit}>
            <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
              <path d="M10.5 3.5l2 2L6 12H4v-2l6.5-6.5z" strokeLinejoin="round" />
            </svg>
          </button>
        </>
      )}
    </nav>
  );
}
