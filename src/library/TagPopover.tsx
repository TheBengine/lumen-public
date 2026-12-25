import { useEffect, useMemo, useReducer, useRef, useState } from "react";
import { allTags } from "../lib/api";
import type { TagCount } from "../lib/types";
import { metaStore } from "./metaStore";
import { commonTags, MAX_TAG_LENGTH, normalizeTag, suggestTags } from "./tags";

interface Props {
  targets: string[];
  /** The selected tile's box; null centres the popover. */
  anchor: DOMRect | null;
  onAdd(name: string): void;
  onRemove(name: string): void;
  onClose(): void;
}

const WIDTH = 280;
const MARGIN = 8;

/** Tag editor for the target set: shared tags as chips (✕ removes from all), an input with autocomplete. */
export default function TagPopover({ targets, anchor, onAdd, onRemove, onClose }: Props) {
  const [text, setText] = useState("");
  const [known, setKnown] = useState<TagCount[]>([]);
  const [, rerender] = useReducer((n: number) => n + 1, 0);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const unsub = targets.map((p) => metaStore.subscribe(rerender, p));
    return () => unsub.forEach((u) => u());
  }, [targets]);
  useEffect(() => {
    let live = true;
    allTags().then(
      (t) => live && setKnown(t),
      (e) => console.error("all_tags failed", e),
    );
    return () => {
      live = false;
    };
  }, []);
  useEffect(() => input.current?.focus(), []);

  const common = commonTags(targets.map((p) => metaStore.get(p)?.tags ?? []));
  const commonKey = common.join("\n");
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const suggestions = useMemo(() => suggestTags(known, text, common), [known, text, commonKey]);

  const add = (raw: string) => {
    const name = normalizeTag(raw);
    if (!name) return;
    onAdd(name);
    setText("");
    input.current?.focus();
  };

  const style: React.CSSProperties = anchor
    ? {
        left: Math.max(MARGIN, Math.min(anchor.left, window.innerWidth - WIDTH - MARGIN)),
        top: Math.max(MARGIN, Math.min(anchor.bottom + MARGIN, window.innerHeight - 240)),
      }
    : { left: "50%", top: "50%", transform: "translate(-50%, -50%)" };

  return (
    <div className="tag-scrim" onMouseDown={onClose}>
      <div
        className="tag-popover"
        role="dialog"
        aria-label={targets.length === 1 ? "Tags" : `Tags for ${targets.length} files`}
        style={{ ...style, width: WIDTH }}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            onClose();
          }
        }}
      >
        <div className="tag-chips">
          {common.length === 0 && <span className="tag-empty">{targets.length === 1 ? "No tags yet" : "No tags shared by all"}</span>}
          {common.map((t) => (
            <span key={t.toLowerCase()} className="tag-chip">
              {t}
              <button type="button" aria-label={`Remove tag ${t}`} onClick={() => onRemove(t)}>
                {"✕"}
              </button>
            </span>
          ))}
        </div>
        <input
          ref={input}
          className="search tag-input"
          type="text"
          value={text}
          maxLength={MAX_TAG_LENGTH}
          placeholder="Add a tag, then Enter"
          aria-label="Add a tag"
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              add(text);
            }
          }}
        />
        {suggestions.length > 0 && (
          <ul className="tag-suggest" aria-label="Known tags">
            {suggestions.map((s) => (
              <li key={s.name}>
                <button type="button" onClick={() => add(s.name)}>
                  <span>{s.name}</span>
                  <span className="tag-count">{s.count}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}
