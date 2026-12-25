import { useRef, useState } from "react";
import { clockMs, parseClock } from "../videoEdit";

interface Props {
  label: string;
  value: number;
  fps: number | null;
  disabled: boolean;
  /** A typed time (seconds) was entered. */
  onEnter(seconds: number): void;
}

/**
 * A time typed as "1:05.250", "65.25" or "#120" (a frame number). Enter or leaving the field
 * applies it; Escape (or something that is not a time) puts the shown time back.
 */
export default function TimeField({ label, value, fps, disabled, onEnter }: Props) {
  const [draft, setDraftState] = useState<string | null>(null);
  // Read by the blur that follows Enter or Escape in the same event, before a re-render.
  const pending = useRef<string | null>(null);
  const setDraft = (v: string | null) => {
    pending.current = v;
    setDraftState(v);
  };
  const apply = () => {
    const text = pending.current;
    if (text === null) return;
    const t = parseClock(text, fps);
    setDraft(null);
    if (t !== null && Math.abs(t - value) > 1e-6) onEnter(t);
  };
  return (
    <input
      type="text"
      className="field time-field"
      aria-label={label}
      title={`${label}: m:ss.mmm, seconds, or # and a frame number`}
      spellCheck={false}
      inputMode="decimal"
      disabled={disabled}
      value={draft ?? clockMs(value)}
      onFocus={(e) => e.currentTarget.select()}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={apply}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          apply();
          e.currentTarget.blur();
        } else if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          setDraft(null);
          e.currentTarget.blur();
        }
      }}
    />
  );
}
