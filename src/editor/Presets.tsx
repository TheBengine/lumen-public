import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from "react";
import { errorText } from "../app/messages";
import { deletePreset, listPresets, savePreset } from "../lib/api";
import type { Preset } from "../lib/types";
import { keepFocus } from "./EditPanel";

/** The presets (built-ins first), loaded once per editor; saving and deleting reload them. */
export function usePresets(onMessage: (text: string, error?: boolean) => void) {
  const [presets, setPresets] = useState<Preset[]>([]);
  const notify = useRef(onMessage);
  notify.current = onMessage;
  const load = useCallback(
    () =>
      listPresets().then(setPresets, (e: unknown) => {
        console.error("lumen: list_presets failed", e);
        notify.current(errorText(e, "load the presets"), true);
      }),
    [],
  );
  useEffect(() => void load(), [load]);
  const save = useCallback(
    async (name: string, recipe: Preset["recipe"]): Promise<boolean> => {
      try {
        const p = await savePreset(name, recipe);
        notify.current(`Preset ${p.name} saved`);
        await load();
        return true;
      } catch (e) {
        console.error("lumen: save_preset failed", e);
        notify.current(errorText(e, "save the preset"), true);
        return false;
      }
    },
    [load],
  );
  const remove = useCallback(
    async (name: string) => {
      try {
        await deletePreset(name);
        notify.current(`Preset ${name} deleted`);
        await load();
      } catch (e) {
        console.error("lumen: delete_preset failed", e);
        notify.current(errorText(e, "delete the preset"), true);
      }
    },
    [load],
  );
  return { presets, save, remove };
}

interface Props {
  presets: Preset[];
  /** Pointer over or focus on a preset: show it in the preview (null: stop). Nothing is changed. */
  onPreview(p: Preset | null): void;
  onApply(p: Preset): void;
  /** Stores the current light and colour; resolves false when it was refused. */
  onSave(name: string): Promise<boolean>;
  onDelete(name: string): void;
  /** The current image has light or colour edits to save as a preset. */
  canSave: boolean;
}

/**
 * Preset chips: hover or focus previews, a click applies (one undo step). Your own presets have a
 * remove button next to them (Delete or Backspace on the chip does the same); both ask first,
 * since a deleted preset cannot be brought back.
 */
export default function Presets({ presets, onPreview, onApply, onSave, onDelete, canSave }: Props) {
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState("");
  /** The preset whose deletion is being confirmed. */
  const [deleting, setDeleting] = useState<string | null>(null);
  const askDelete = (p: Preset) => {
    onPreview(null);
    setNaming(false);
    setDeleting(p.name);
  };
  const key = (p: Preset) => (e: KeyboardEvent<HTMLButtonElement>) => {
    if (p.builtIn || (e.key !== "Delete" && e.key !== "Backspace")) return;
    e.preventDefault();
    e.stopPropagation();
    askDelete(p);
  };
  const confirmDelete = () => {
    if (deleting !== null) onDelete(deleting);
    setDeleting(null);
  };
  const submit = async () => {
    if (name.trim() === "") return;
    if (await onSave(name)) {
      setNaming(false);
      setName("");
    }
  };
  const chip = (p: Preset) => (
    <button
      key={`${p.builtIn ? "b" : "u"}:${p.name}`}
      type="button"
      className="chip"
      title={p.builtIn ? `${p.name}: light and color` : `${p.name}: your preset`}
      onMouseEnter={() => onPreview(p)}
      onMouseLeave={() => onPreview(null)}
      onFocus={() => onPreview(p)}
      onBlur={() => onPreview(null)}
      onClick={() => {
        onPreview(null);
        onApply(p);
      }}
      onKeyDown={key(p)}
      {...keepFocus}
    >
      {p.name}
    </button>
  );
  return (
    <>
      <div className="chips" role="group" aria-label="Presets">
        {presets.map((p) =>
          p.builtIn ? (
            chip(p)
          ) : (
            <span key={`u:${p.name}`} className="preset-own">
              {chip(p)}
              <button
                type="button"
                className="chip chip-icon preset-remove"
                aria-label={`Delete preset ${p.name}`}
                title={`Delete preset ${p.name}`}
                onClick={() => askDelete(p)}
                {...keepFocus}
              >
                <svg className="icon-svg" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                  <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />
                </svg>
              </button>
            </span>
          ),
        )}
        {!naming && (
          <button
            type="button"
            className="chip"
            disabled={!canSave}
            title="Save this light and color as a preset"
            onClick={() => {
              setDeleting(null);
              setNaming(true);
            }}
            {...keepFocus}
          >
            Save current…
          </button>
        )}
      </div>
      {deleting !== null && (
        <div
          className="preset-name"
          role="group"
          aria-label="Delete preset"
          onKeyDown={(e) => {
            // Escape here cancels the deletion only (it does not reach the editor, which would close).
            if (e.key === "Escape") {
              e.stopPropagation();
              setDeleting(null);
            }
          }}
        >
          <span className="preset-ask">Delete preset {deleting}?</span>
          <button type="button" className="btn" onClick={confirmDelete}>
            Delete
          </button>
          {/* Focus starts on the harmless choice: a second stray key does not delete. */}
          <button type="button" className="btn" autoFocus onClick={() => setDeleting(null)}>
            Cancel
          </button>
        </div>
      )}
      {naming && (
        <div className="preset-name">
          <input
            className="field"
            aria-label="Preset name"
            placeholder="Preset name"
            maxLength={40}
            autoFocus
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void submit();
              if (e.key === "Escape") {
                // The editor leaves Escape in a text field to it: cancel the naming only.
                setNaming(false);
                setName("");
              }
            }}
          />
          <button type="button" className="btn" disabled={name.trim() === ""} onClick={() => void submit()} {...keepFocus}>
            Save
          </button>
        </div>
      )}
    </>
  );
}
