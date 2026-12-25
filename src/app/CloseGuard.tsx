import { useRef, useState } from "react";
import Dialog from "../fileops/Dialog";

interface Props {
  /** What would be cut off and what closing does, from Rust (close_blockers). */
  reason: string;
  onStopAndClose(): Promise<void>;
  onKeepWorking(): void;
}

/** Asked when the window is closed while a save is running. "Keep working" is the safe default. */
export default function CloseGuard({ reason, onStopAndClose, onKeepWorking }: Props) {
  const keep = useRef<HTMLButtonElement>(null);
  const [stopping, setStopping] = useState(false);
  return (
    <Dialog title="Close Lumen?" onEscape={onKeepWorking} initialFocus={keep}>
      <p className="dialog-text">{reason}</p>
      <div className="dialog-actions">
        <button
          type="button"
          className="btn danger"
          disabled={stopping}
          onClick={() => {
            setStopping(true);
            void onStopAndClose().finally(() => setStopping(false));
          }}
        >
          {stopping ? "Stopping…" : "Stop and close"}
        </button>
        <button ref={keep} type="button" className="btn" onClick={onKeepWorking} disabled={stopping}>
          Keep working
        </button>
      </div>
    </Dialog>
  );
}
