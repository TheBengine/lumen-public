import { useRef, useState } from "react";
import Dialog from "../fileops/Dialog";
import type { SearchQuery } from "../lib/types";

interface Props {
  initial: SearchQuery | null;
  onSearch(q: SearchQuery): void;
  onClose(): void;
}

const STAR_OPTIONS = [0, 1, 2, 3, 4, 5];

/** `Ctrl+Shift+F`: find folders by name, and rated, tagged and edited files across every folder Lumen has seen. */
export default function LibrarySearch({ initial, onSearch, onClose }: Props) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [text, setText] = useState(initial?.text ?? "");
  const [minStars, setMinStars] = useState(initial?.minStars ?? 0);
  const [rejected, setRejected] = useState(initial?.rejected ?? false);
  const [unrated, setUnrated] = useState(initial?.unrated ?? false);

  const run = () => onSearch({ text, minStars: minStars || null, rejected, unrated });

  return (
    <Dialog title="Search library" className="search-dialog" initialFocus={inputRef} onEscape={onClose}>
      <p className="dialog-text">Searches folder names, and rated, tagged and edited files.</p>
      <input
        ref={inputRef}
        className="search"
        type="search"
        placeholder="Tags, file or folder names"
        aria-label="Tags, file or folder names"
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            run();
          }
        }}
      />
      <div className="search-chips" role="group" aria-label="Filters">
        <label className="search-stars">
          Stars
          <select value={minStars} onChange={(e) => setMinStars(Number(e.target.value))}>
            {STAR_OPTIONS.map((n) => (
              <option key={n} value={n}>
                {n === 0 ? "Any" : `★ ${n}+`}
              </option>
            ))}
          </select>
        </label>
        <button
          type="button"
          className="chip"
          aria-pressed={rejected}
          onClick={() => {
            setRejected(!rejected);
            if (!rejected) setUnrated(false);
          }}
        >
          Rejected
        </button>
        <button
          type="button"
          className="chip"
          aria-pressed={unrated}
          onClick={() => {
            setUnrated(!unrated);
            if (!unrated) setRejected(false);
          }}
        >
          Unrated
        </button>
      </div>
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={onClose}>
          Cancel
        </button>
        <button type="button" className="btn" onClick={run}>
          Search
        </button>
      </div>
    </Dialog>
  );
}
