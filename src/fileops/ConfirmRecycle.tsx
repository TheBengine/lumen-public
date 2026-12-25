import { useRef, useState } from "react";
import Dialog from "./Dialog";
import { recycleQuestion } from "./renameModel";

interface Props {
  count: number;
  /** Files on drives without a Recycle Bin (deleted permanently). */
  binless: number;
  /** Shift+Delete: everything is deleted permanently. */
  permanent?: boolean;
  /** How many of the targets are folders (the question names them). */
  folders?: number;
  /** Offers "Don't ask again" (plain moves to the Recycle Bin only). */
  canSkip?: boolean;
  onConfirm(dontAsk: boolean): void;
  onCancel(): void;
}

/**
 * `Delete`: "Move N files to the Recycle Bin?", with "Don't ask again". A permanent delete
 * (`Shift+Delete`, or a drive without a bin) always asks and starts on Cancel, so one Enter
 * never destroys files.
 */
export default function ConfirmRecycle({ count, binless, permanent = false, folders = 0, canSkip = false, onConfirm, onCancel }: Props) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const [dontAsk, setDontAsk] = useState(false);
  const q = recycleQuestion(count, binless, permanent, folders);
  return (
    <Dialog title={q.title} className="recycle-dialog" initialFocus={q.permanent ? cancelRef : confirmRef} onEscape={onCancel}>
      {q.permanent && <p className="dialog-text">Files deleted permanently cannot be restored.</p>}
      {canSkip && !q.permanent && (
        <label className="dialog-check">
          <input type="checkbox" checked={dontAsk} onChange={(e) => setDontAsk(e.target.checked)} />
          Don't ask again (Ctrl+Z still brings files back)
        </label>
      )}
      <div className="dialog-actions">
        <button ref={cancelRef} type="button" className="btn" onClick={onCancel}>
          Cancel
        </button>
        <button ref={confirmRef} type="button" className={q.permanent ? "btn danger" : "btn"} onClick={() => onConfirm(dontAsk)}>
          {q.confirm}
        </button>
      </div>
    </Dialog>
  );
}
