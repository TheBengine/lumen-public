import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { thumbStore } from "../grid/thumbStore";
import { requestThumbs } from "../lib/api";
import { thumbUrl } from "../lib/mediaUrl";
import type { Entry } from "../lib/types";
import { keepFocus } from "./EditPanel";
import type { ItemState } from "./session";

interface Props {
  paths: string[];
  states: Record<string, ItemState>;
  index: number;
  entries: Map<string, Entry>;
  onSelect(index: number): void;
}

const ITEM = 60; // thumbnail edge
const GAP = 6;
const REQUEST_DEBOUNCE_MS = 50;

const STATE_TEXT: Record<ItemState, string> = {
  none: "",
  edited: "edited, not saved",
  saved: "saved",
  failed: "failed",
  reencoded: "saved, re-encoded",
};

/** Marked images along the bottom, virtualized horizontally; click jumps to one. */
export default function Filmstrip({ paths, states, index, entries, onSelect }: Props) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    horizontal: true,
    count: paths.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ITEM + GAP,
    paddingStart: GAP,
    paddingEnd: GAP,
    overscan: 8,
  });
  useEffect(() => {
    if (index >= 0 && index < paths.length) virtualizer.scrollToIndex(index, { align: "auto" });
  }, [index, paths.length, virtualizer]);

  // Thumbnails the grid never asked for (marked, then scrolled away) are requested here.
  const items = virtualizer.getVirtualItems();
  const first = items[0]?.index ?? 0;
  const last = items[items.length - 1]?.index ?? -1;
  const thumbClears = useSyncExternalStore(thumbStore.subscribe, thumbStore.clears);
  useEffect(() => {
    const timer = window.setTimeout(() => {
      const wanted = paths.slice(first, last + 1).filter((p) => {
        const s = thumbStore.get(p);
        return !s.ready && !s.error;
      });
      if (wanted.length === 0) return;
      requestThumbs(wanted).catch((e) => console.error("request_thumbs failed", e));
    }, REQUEST_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [paths, first, last, thumbClears]);

  return (
    <div ref={scrollRef} className="filmstrip" role="listbox" aria-label="Marked images" aria-orientation="horizontal">
      <div className="filmstrip-inner" style={{ width: virtualizer.getTotalSize() }}>
        {items.map((v) => {
          const p = paths[v.index];
          return (
            <FilmItem
              key={p}
              index={v.index}
              start={v.start}
              path={p}
              entry={entries.get(p)}
              state={states[p] ?? "none"}
              current={v.index === index}
              onSelect={onSelect}
            />
          );
        })}
      </div>
    </div>
  );
}

interface ItemProps {
  index: number;
  start: number;
  path: string;
  entry: Entry | undefined;
  state: ItemState;
  current: boolean;
  onSelect(index: number): void;
}

const FilmItem = memo(function FilmItem({ index, start, path, entry, state, current, onSelect }: ItemProps) {
  const name = entry?.name ?? path.slice(path.lastIndexOf("\\") + 1);
  const text = STATE_TEXT[state];
  return (
    <button
      type="button"
      role="option"
      aria-selected={current}
      aria-label={text ? `${name}, ${text}` : name}
      title={text ? `${name} · ${text}` : name}
      className={current ? "film-item current" : "film-item"}
      style={{ transform: `translateX(${start}px)`, width: ITEM, height: ITEM }}
      onClick={() => onSelect(index)}
      {...keepFocus}
    >
      <FilmThumb path={path} version={entry?.modifiedMs} />
      {state !== "none" && <span className={`film-dot ${state}`} aria-hidden="true" />}
      {state === "reencoded" && (
        <span className="film-label" aria-hidden="true">
          re-encoded
        </span>
      )}
    </button>
  );
});

function FilmThumb({ path, version }: { path: string; version: number | undefined }) {
  const { ready, error } = useSyncExternalStore(thumbStore.subscribe, () => thumbStore.get(path));
  const [failed, setFailed] = useState(false);
  if (!ready || error || failed) return <span className="film-thumb" />;
  return (
    <img
      key={ready}
      className="film-thumb"
      src={thumbUrl(path, version)}
      alt=""
      draggable={false}
      decoding="async"
      onError={() => {
        console.error("filmstrip thumbnail failed to load", path);
        setFailed(true);
      }}
    />
  );
}
