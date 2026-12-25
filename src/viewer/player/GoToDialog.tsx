import { useRef, useState } from "react";
import Dialog from "../../fileops/Dialog";
import { formatDuration } from "../../grid/duration";
import { parseGoTo } from "./time";

interface Props {
  time: number;
  duration: number;
  onGo(seconds: number): void;
  onClose(): void;
}

/** Go to time (Ctrl+G): "1:23:45", "83:45", "4500" or "50%". */
export default function GoToDialog({ time, duration, onGo, onClose }: Props) {
  const input = useRef<HTMLInputElement>(null);
  const [text, setText] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const known = Number.isFinite(duration) && duration > 0;
  const go = () => {
    const t = parseGoTo(text, duration);
    if (t === null) {
      setProblem(known ? `Type a time up to ${formatDuration(duration)}, such as 1:23:45, 83:45, 4500 or 50%.` : "Type a time such as 1:23:45, 83:45 or 4500.");
      return;
    }
    onGo(t);
    onClose();
  };
  return (
    <Dialog title="Go to time" className="goto-dialog" initialFocus={input} onEscape={onClose}>
      <label className="rename-label">
        Time
        <input
          ref={input}
          className="search"
          value={text}
          spellCheck={false}
          placeholder="1:23:45, 83:45, 4500 or 50%"
          aria-describedby="goto-now"
          onChange={(e) => {
            setText(e.target.value);
            setProblem(null);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              go();
            }
          }}
        />
      </label>
      <p id="goto-now" className="dialog-text">
        Now at {formatDuration(time) || "0:00"}
        {known ? ` of ${formatDuration(duration)}` : ""}.
      </p>
      {problem && (
        <p className="error" role="alert">
          {problem}
        </p>
      )}
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={onClose}>
          Cancel
        </button>
        <button type="button" className="btn" onClick={go}>
          Go
        </button>
      </div>
    </Dialog>
  );
}
