import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { completeFolder } from "../lib/api";
import { acceptSuggestion, moveHighlight, wantsCompletion } from "./addressModel";

/** Completions are asked for this long after the last key press. */
const COMPLETE_DELAY_MS = 60;

interface Props {
  /** The open folder: what the field starts with. */
  folder: string;
  /**
   * Goes to a typed or picked address. Resolves to false when nothing is there (the field stays
   * open so the text can be fixed).
   */
  onSubmit(text: string): Promise<boolean>;
  /** `byKey`: closed with Esc or Enter (the grid takes the focus back), not by a click elsewhere. */
  onClose(byKey: boolean): void;
}

/**
 * The breadcrumb as a text field (Ctrl+L, Alt+D, F4 or a click beside the path): paste or type a
 * folder or file path; Tab or the arrow keys complete folder names, Enter goes, Esc cancels.
 */
export default function AddressBar({ folder, onSubmit, onClose }: Props) {
  const [text, setText] = useState(folder);
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const [highlight, setHighlight] = useState(-1);
  const inputRef = useRef<HTMLInputElement>(null);
  const seq = useRef(0);
  const typed = useRef(false);
  const busy = useRef(false);

  useLayoutEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  // Completions for what was typed; only the newest answer counts.
  useEffect(() => {
    if (!typed.current) return;
    const mine = ++seq.current;
    if (!wantsCompletion(text)) {
      setSuggestions([]);
      setHighlight(-1);
      return;
    }
    const timer = window.setTimeout(() => {
      completeFolder(text).then(
        (list) => {
          if (mine !== seq.current) return;
          setSuggestions(list);
          setHighlight(-1);
        },
        (e) => console.error("complete_folder failed", e),
      );
    }, COMPLETE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [text]);

  const edit = (value: string) => {
    typed.current = true;
    setHighlight(-1);
    setText(value);
  };

  const submit = async (value: string) => {
    if (busy.current) return;
    busy.current = true;
    try {
      if (await onSubmit(value)) onClose(true);
    } finally {
      busy.current = false;
    }
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    // The field owns its keys: nothing reaches the grid's or the app's shortcuts.
    e.stopPropagation();
    if (e.key === "Escape") {
      e.preventDefault();
      if (suggestions.length > 0) {
        seq.current++;
        setSuggestions([]);
        setHighlight(-1);
      } else onClose(true);
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (suggestions.length === 0) return;
      e.preventDefault();
      setHighlight((h) => moveHighlight(h, e.key === "ArrowDown" ? 1 : -1, suggestions.length));
    } else if (e.key === "Tab" && !e.shiftKey && suggestions.length > 0) {
      e.preventDefault();
      edit(acceptSuggestion(suggestions[Math.max(0, highlight)]));
    } else if (e.key === "Enter") {
      e.preventDefault();
      void submit(highlight >= 0 ? suggestions[highlight] : text);
    }
  };

  const listId = "address-suggestions";
  const open = suggestions.length > 0;
  return (
    <div className="address">
      <input
        ref={inputRef}
        className="address-input"
        type="text"
        role="combobox"
        aria-label="Folder address"
        aria-autocomplete="list"
        aria-expanded={open}
        aria-controls={listId}
        aria-activedescendant={highlight >= 0 ? `${listId}-${highlight}` : undefined}
        spellCheck={false}
        autoComplete="off"
        value={highlight >= 0 ? suggestions[highlight] : text}
        onChange={(e) => edit(e.target.value)}
        onKeyDown={onKeyDown}
        onBlur={() => {
          if (!busy.current) onClose(false);
        }}
      />
      {open && (
        <ul id={listId} className="address-list" role="listbox" aria-label="Matching folders">
          {suggestions.map((s, i) => (
            <li
              key={s}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === highlight}
              title={s}
              // Keeps the focus in the field, which would close the bar on blur.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => void submit(s)}
            >
              {s}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
