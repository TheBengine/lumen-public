import { useRef } from "react";
import { folderName } from "./batch";
import Dialog from "./Dialog";

interface Props {
  /** Always nine slots. */
  slots: (string | null)[];
  /** 1–9: the row whose "Choose folder…" takes focus. */
  focusSlot?: number;
  /** Opens the folder picker for a slot. */
  onChoose(slot: number): void;
  onClear(slot: number): void;
  onClose(): void;
}

/** Nine quick-folder rows (`Shift+1`–`Shift+9`), each with "Choose folder…" and "Clear". */
export default function QuickFolders({ slots, focusSlot, onChoose, onClear, onClose }: Props) {
  const focusRef = useRef<HTMLButtonElement>(null);
  return (
    <Dialog title="Quick folders" className="quick-dialog" initialFocus={focusSlot ? focusRef : undefined} onEscape={onClose}>
      <p className="dialog-text">Shift and a number moves the files to that folder.</p>
      <ol className="quick-rows">
        {slots.map((folder, i) => {
          const slot = i + 1;
          return (
            <li key={slot} className="quick-row">
              <span className="quick-key">Shift+{slot}</span>
              <span className={folder ? "quick-folder" : "quick-folder empty"} title={folder ?? undefined}>
                {folder ? (
                  <>
                    <span className="quick-name">{folderName(folder)}</span>
                    <span className="quick-path">{folder}</span>
                  </>
                ) : (
                  "Not set"
                )}
              </span>
              <button
                ref={slot === focusSlot ? focusRef : undefined}
                type="button"
                className="btn"
                aria-label={`Choose folder for Shift+${slot}`}
                onClick={() => onChoose(slot)}
              >
                {"Choose folder…"}
              </button>
              <button
                type="button"
                className="btn"
                aria-label={`Clear Shift+${slot}`}
                disabled={!folder}
                onClick={(e) => {
                  // The button is about to be disabled: keep focus in the row.
                  (e.currentTarget.previousElementSibling as HTMLElement | null)?.focus();
                  onClear(slot);
                }}
              >
                Clear
              </button>
            </li>
          );
        })}
      </ol>
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={onClose}>
          Done
        </button>
      </div>
    </Dialog>
  );
}
