import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef, useState } from "react";
import { errorText } from "../app/messages";
import { previewRename } from "../lib/api";
import type { RenamePreview } from "../lib/types";
import { folderName } from "./batch";
import Dialog from "./Dialog";
import "./fileops.css";
import { PREVIEW_DEBOUNCE_MS, RENAME_FIELDS, RENAME_FORMATS, renameView } from "./renameModel";

interface Props {
  paths: string[];
  initialTemplate: string;
  onApply(template: string, start: number): Promise<void>;
  onClose(): void;
}

const ROW_PX = 28;

/** `Shift+F2`: rename the target set with a template; every old → new name is previewed first. */
export default function RenameMany({ paths, initialTemplate, onApply, onClose }: Props) {
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [template, setTemplate] = useState(initialTemplate);
  const [start, setStart] = useState(1);
  const [previews, setPreviews] = useState<RenamePreview[] | null>(null);
  const [stale, setStale] = useState(true);
  const [templateError, setTemplateError] = useState<string | null>(null);
  const [applying, setApplying] = useState(false);
  const seq = useRef(0);

  // Debounced preview; only the newest request's answer is shown.
  useEffect(() => {
    setStale(true);
    const id = ++seq.current;
    const timer = window.setTimeout(() => {
      previewRename(paths, template, start).then(
        (rows) => {
          if (id !== seq.current) return;
          setPreviews(rows);
          setTemplateError(null);
          setStale(false);
        },
        (err) => {
          if (id !== seq.current) return;
          console.error("preview_rename failed", err);
          setTemplateError(errorText(err, "build the names"));
          setStale(false);
        },
      );
    }, PREVIEW_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [paths, template, start]);

  const view = renameView(previews, stale, templateError);
  const rows = previews ?? [];
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => listRef.current,
    estimateSize: () => ROW_PX,
    overscan: 10,
  });

  const insert = (field: string) => {
    const el = inputRef.current;
    const at = el?.selectionStart ?? template.length;
    const end = el?.selectionEnd ?? at;
    const next = template.slice(0, at) + field + template.slice(end);
    setTemplate(next);
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(at + field.length, at + field.length);
    });
  };

  const apply = async () => {
    if (!view.canApply || applying) return;
    setApplying(true);
    try {
      await onApply(template, start);
      onClose();
    } finally {
      setApplying(false);
    }
  };

  return (
    <Dialog title={`Rename ${paths.length === 1 ? "1 file" : `${paths.length} files`}`} className="rename-dialog" initialFocus={inputRef} onEscape={onClose}>
      <div className="rename-fields">
        <label className="rename-label">
          Name
          <input
            ref={inputRef}
            className="search rename-template"
            value={template}
            spellCheck={false}
            onChange={(e) => setTemplate(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void apply();
              }
            }}
          />
        </label>
        <label className="rename-label rename-start">
          Start at
          <input
            className="search"
            type="number"
            min={0}
            value={start}
            onChange={(e) => setStart(Math.max(0, Math.floor(Number(e.target.value) || 0)))}
          />
        </label>
      </div>
      <div className="rename-chips" aria-label="Insert a field">
        {RENAME_FIELDS.map((f) => (
          <button key={f} type="button" className="chip" onMouseDown={(e) => e.preventDefault()} onClick={() => insert(f)}>
            {f}
          </button>
        ))}
      </div>
      <p className="dialog-text rename-formats">{RENAME_FORMATS}</p>
      {templateError && (
        <p className="rename-problem" role="alert">
          {templateError}
        </p>
      )}
      <div ref={listRef} className="rename-list" aria-label="New names">
        <div style={{ height: virtual.getTotalSize(), position: "relative" }}>
          {virtual.getVirtualItems().map((v) => {
            const r = rows[v.index];
            return (
              <div
                key={r.from}
                className={r.error ? "rename-row error" : "rename-row"}
                style={{ position: "absolute", top: 0, left: 0, right: 0, height: ROW_PX, transform: `translateY(${v.start}px)` }}
              >
                <span className="rename-old" title={r.from}>
                  {folderName(r.from)}
                </span>
                <span className="rename-arrow" aria-hidden="true">
                  →
                </span>
                <span className="rename-new" title={r.error ?? r.to}>
                  {r.error ?? folderName(r.to)}
                </span>
              </div>
            );
          })}
        </div>
      </div>
      <div className="dialog-actions">
        <span className="rename-summary" aria-live="polite">
          {stale ? "Checking names…" : view.errors > 0 ? `${view.errors} ${view.errors === 1 ? "name needs" : "names need"} fixing` : `${view.changes} will change`}
        </span>
        <button type="button" className="btn" onClick={onClose}>
          Cancel
        </button>
        <button type="button" className="btn" disabled={!view.canApply || applying} onClick={() => void apply()}>
          Rename
        </button>
      </div>
    </Dialog>
  );
}
