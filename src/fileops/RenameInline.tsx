import { useEffect, useRef, useState } from "react";
import { stemLength } from "./renameModel";

interface Props {
  name: string;
  /** Resolves to an error message, or null when the rename went through. */
  onCommit(newName: string): Promise<string | null>;
  onCancel(): void;
  /** A folder: the whole name is selected (a dot in a folder name is not an extension). */
  wholeName?: boolean;
}

/** `F2` on a tile: the name becomes a field with the stem selected; Enter renames, Esc cancels. */
export default function RenameInline({ name, onCommit, onCancel, wholeName = false }: Props) {
  const ref = useRef<HTMLInputElement>(null);
  const [value, setValue] = useState(name);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Set once the edit ends (Enter, Esc): a blur from unmounting must not rename after an Esc.
  const done = useRef(false);
  const cancel = () => {
    done.current = true;
    onCancel();
  };

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.focus({ preventScroll: true });
    el.setSelectionRange(0, wholeName ? name.length : stemLength(name));
  }, [name, wholeName]);

  const commit = async () => {
    const next = value.trim();
    if (busy || done.current) return;
    if (next === "" || next === name) {
      cancel();
      return;
    }
    setBusy(true);
    const err = await onCommit(next);
    setBusy(false);
    if (err) {
      setError(err);
      ref.current?.focus();
    } else {
      done.current = true;
    }
  };

  return (
    <span className="rename-inline" onClick={(e) => e.stopPropagation()} onPointerDown={(e) => e.stopPropagation()}>
      <input
        ref={ref}
        className="rename-input"
        value={value}
        aria-label={`New name for ${name}`}
        aria-invalid={error !== null}
        spellCheck={false}
        disabled={busy}
        onChange={(e) => {
          setValue(e.target.value);
          setError(null);
        }}
        onKeyDown={(e) => {
          // The grid must not see these keys (arrows, letters, Delete…).
          e.stopPropagation();
          if (e.key === "Enter") {
            e.preventDefault();
            void commit();
          } else if (e.key === "Escape") {
            e.preventDefault();
            cancel();
          }
        }}
        onBlur={() => {
          if (!busy && error === null) void commit();
        }}
      />
      {error && (
        <span className="rename-error" role="alert">
          {error}
        </span>
      )}
    </span>
  );
}
