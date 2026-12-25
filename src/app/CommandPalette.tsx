import { useEffect, useId, useMemo, useRef, useState } from "react";
import Dialog from "../fileops/Dialog";
import { getQuickFolders } from "../lib/api";
import { recentFoldersInfo, type RecentFolder } from "../lib/shellApi";
import { looksLikePath, matchScore, type ActionContext, type AppAction } from "./actions";
import { openTyped } from "./typedPath";

interface Entry {
  id: string;
  title: string;
  /** Muted text on the right: a shortcut or where a folder is. */
  hint?: string;
  group: string;
  run(): void;
}

interface Props {
  actions: AppAction[];
  ctx: ActionContext;
  onOpenFolder(path: string): void;
  onClose(): void;
}

const MAX_SHOWN = 40;

/** Ctrl+K: every action that applies now, recent and quick folders, and "Go to" a typed path. */
export default function CommandPalette({ actions, ctx, onOpenFolder, onClose }: Props) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [recent, setRecent] = useState<RecentFolder[]>([]);
  const [quick, setQuick] = useState<(string | null)[]>([]);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const listId = useId();

  useEffect(() => {
    let live = true;
    recentFoldersInfo().then(
      (r) => live && setRecent(r),
      (e) => console.error("recent_folders_info failed", e),
    );
    getQuickFolders().then(
      (q) => live && setQuick(q),
      (e) => console.error("get_quick_folders failed", e),
    );
    return () => {
      live = false;
    };
  }, []);

  const entries = useMemo<Entry[]>(() => {
    // Runs once the palette is gone, so its focus return does not undo the action's own focus.
    const done = (run: () => void) => () => {
      onClose();
      window.setTimeout(run, 0);
    };
    const all: Entry[] = actions
      .filter((a) => a.when(ctx))
      .map((a) => ({ id: a.id, title: a.title(ctx), hint: a.keys, group: a.group, run: done(a.run) }));
    const folder = (path: string) => done(() => onOpenFolder(path));
    quick.forEach((p, i) => {
      if (p) all.push({ id: `quick-${i}`, title: p.split("\\").filter(Boolean).pop() ?? p, hint: `Quick folder ${i + 1}`, group: "Folders", run: folder(p) });
    });
    for (const r of recent) {
      if (r.exists === false) continue;
      all.push({ id: `recent-${r.path}`, title: r.name, hint: r.parent ?? undefined, group: "Recent", run: folder(r.path) });
    }
    const q = query.trim();
    const scored = q
      ? all
          .map((e) => ({ e, s: matchScore(q, `${e.title} ${e.group === "Recent" ? (e.hint ?? "") : ""}`) }))
          .filter((x): x is { e: Entry; s: number } => x.s !== null)
          .sort((a, b) => b.s - a.s)
          .map((x) => x.e)
      : all;
    const shown = scored.slice(0, MAX_SHOWN);
    if (looksLikePath(q)) shown.unshift({ id: "goto", title: `Go to ${q}`, group: "Folders", run: done(() => void openTyped(q, onOpenFolder)) });
    return shown;
  }, [actions, ctx, quick, recent, query, onOpenFolder, onClose]);

  useEffect(() => setActive(0), [query]);
  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const n = entries.length;
      if (n > 0) setActive((i) => (i + (e.key === "ArrowDown" ? 1 : n - 1)) % n);
      return true;
    }
    if (e.key === "Enter") {
      entries[active]?.run();
      return true;
    }
    return false;
  };

  const optionId = (i: number) => `${listId}-${i}`;
  return (
    <Dialog title="Go to anything" onEscape={onClose} initialFocus={inputRef} className="palette" onKey={onKey}>
      <input
        ref={inputRef}
        className="search palette-input"
        type="text"
        role="combobox"
        aria-expanded="true"
        aria-controls={listId}
        aria-activedescendant={entries.length > 0 ? optionId(active) : undefined}
        aria-autocomplete="list"
        placeholder="Type a command, a folder or a path"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
      />
      <ul ref={listRef} id={listId} className="palette-list" role="listbox" aria-label="Results">
        {entries.map((e, i) => (
          <li
            key={e.id}
            id={optionId(i)}
            data-index={i}
            role="option"
            aria-selected={i === active}
            className={i === active ? "palette-item active" : "palette-item"}
            onMouseMove={() => setActive(i)}
            onMouseDown={(ev) => ev.preventDefault()}
            onClick={() => e.run()}
          >
            <span className="palette-title">{e.title}</span>
            <span className="palette-group">{e.group}</span>
            {e.hint && <span className="palette-hint">{e.hint}</span>}
          </li>
        ))}
        {entries.length === 0 && <li className="palette-empty">Nothing matches.</li>}
      </ul>
    </Dialog>
  );
}
