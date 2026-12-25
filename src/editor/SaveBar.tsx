import { useRef, useState } from "react";
import type { MetadataMode, OutputFormat } from "../lib/types";
import { keepFocus } from "./EditPanel";
import { DEFAULT_QUALITY, isLossy } from "./session";
import Slider from "./Slider";

interface Props {
  /** Save over the original (it goes to the Recycle Bin) instead of as a copy in the subfolder. */
  replace: boolean;
  onReplace(replace: boolean): void;
  /** Longer side of saved images, or null for the original size. */
  maxEdge: number | null;
  onMaxEdge(edge: number | null): void;
  /** What of the source's metadata saved images keep. */
  metadata: MetadataMode;
  onMetadata(m: MetadataMode): void;
  subfolder: string;
  onSubfolder(name: string): void;
  /** Escape in the subfolder field: back to the stored name. */
  onSubfolderRevert(): void;
  onSubfolderCommit(): void;
  format: OutputFormat | null;
  onFormat(f: OutputFormat | null): void;
  /** What the current image is saved as with "Same as original" (its `editInfo.defaultFormat`). */
  sourceFormat: OutputFormat | null;
  /** The quality the user set, or null for each format's default. */
  quality: number | null;
  onQuality(q: number | null): void;
  canSave: boolean;
  /** Images with something to save (edits, or a format, size or metadata chosen in this editor). */
  unsaved: number;
  /** A format, size or metadata is chosen in this editor, so unedited images are saved too. */
  convert: boolean;
  progress: { done: number; total: number } | null;
  onSave(): void;
  onSaveAll(): void;
  onCancel(): void;
}

const SIZES: [string, number | null][] = [
  ["Original size", null],
  ["3840 px (4K)", 3840],
  ["2560 px", 2560],
  ["1920 px (Full HD)", 1920],
  ["1280 px", 1280],
  ["1080 px", 1080],
];

/** The size choice, with a typed size for anything not in the list. */
function SizeField({ value, onChange }: { value: number | null; onChange(edge: number | null): void }) {
  const preset = SIZES.some(([, v]) => v === value);
  const [custom, setCustom] = useState(!preset);
  const [text, setText] = useState(value && !preset ? String(value) : "");
  /** Escape: the blur that follows must not commit what was typed. */
  const cancelled = useRef(false);
  const commit = () => {
    if (cancelled.current) {
      cancelled.current = false;
      setText(value ? String(value) : "");
      return;
    }
    const n = Math.round(Number(text));
    // Leaving the field unchanged is not a choice (it would make unedited images savable).
    if (text !== "" && Number.isFinite(n) && n >= 16 && n <= 65535) {
      if (n !== value) onChange(n);
    } else setText(value ? String(value) : "");
  };
  return (
    <>
      <label className="field-row">
        <span>Size</span>
        <select
          className="select"
          title="Saved images are scaled down so the longer side is at most this (never enlarged)"
          value={custom ? "custom" : String(value ?? "")}
          onChange={(e) => {
            if (e.target.value === "custom") {
              setCustom(true);
              return;
            }
            setCustom(false);
            onChange(e.target.value === "" ? null : Number(e.target.value));
          }}
        >
          {SIZES.map(([label, v]) => (
            <option key={label} value={v ?? ""}>
              {label}
            </option>
          ))}
          <option value="custom">Custom…</option>
        </select>
      </label>
      {custom && (
        <label className="field-row">
          <span>Longer side</span>
          <input
            className="field"
            inputMode="numeric"
            placeholder="pixels"
            value={text}
            onChange={(e) => setText(e.target.value.replace(/[^0-9]/g, ""))}
            onBlur={commit}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.currentTarget.blur();
              if (e.key === "Escape") {
                cancelled.current = true;
                e.currentTarget.blur();
              }
            }}
          />
        </label>
      )}
    </>
  );
}

const FORMATS: [string, OutputFormat | ""][] = [
  ["Same as original", ""],
  ["JPEG", "jpeg"],
  ["PNG", "png"],
  ["WEBP", "webp"],
  ["WEBP lossless", "webpLossless"],
  ["JXL", "jxl"],
];

/** Output settings and the Save buttons, at the foot of the panel. */
export default function SaveBar(p: Props) {
  // The slider shows when what is saved has a quality: the chosen format, or the image's own.
  const effective = p.format ?? p.sourceFormat;
  const lossy = isLossy(effective);
  const qualityShown = p.quality ?? DEFAULT_QUALITY[effective ?? "jpeg"] ?? 92;
  const status = p.unsaved > 0 ? `${p.unsaved} to save` : p.convert ? "All saved" : "No unsaved edits";
  return (
    <section className="save-bar" aria-label="Save">
      <label className="field-row">
        <span>Save as</span>
        <select className="select" value={p.replace ? "replace" : "copy"} onChange={(e) => p.onReplace(e.target.value === "replace")}>
          <option value="copy">Copy in subfolder</option>
          <option value="replace">Replace original</option>
        </select>
      </label>
      {p.replace ? (
        <p className="save-note">The original goes to the Recycle Bin. HEIC and AVIF are saved as JPEG, GIF as PNG.</p>
      ) : (
        <>
          <label className="field-row">
            <span>Subfolder</span>
            <input
              className="field"
              value={p.subfolder}
              spellCheck={false}
              onChange={(e) => p.onSubfolder(e.target.value)}
              onBlur={p.onSubfolderCommit}
              onKeyDown={(e) => {
                if (e.key === "Enter") e.currentTarget.blur();
                if (e.key === "Escape") {
                  p.onSubfolderRevert();
                  e.currentTarget.blur();
                }
              }}
            />
          </label>
          <label className="field-row">
            <span>Format</span>
            <select
              className="select"
              value={p.format ?? ""}
              onChange={(e) => p.onFormat((e.target.value || null) as OutputFormat | null)}
            >
              {FORMATS.map(([label, v]) => (
                <option key={label} value={v}>
                  {label}
                </option>
              ))}
            </select>
          </label>
        </>
      )}
      <SizeField value={p.maxEdge} onChange={p.onMaxEdge} />
      <label className="field-row">
        <span>Metadata</span>
        <select
          className="select"
          title="Camera details, date and location saved with the picture"
          value={p.metadata}
          onChange={(e) => p.onMetadata(e.target.value as MetadataMode)}
        >
          <option value="keep">Keep all</option>
          <option value="noLocation">Remove location</option>
          <option value="none">Remove all</option>
        </select>
      </label>
      {lossy && !p.replace && (
        <Slider
          label={p.quality === null ? "Quality (default)" : "Quality"}
          value={qualityShown}
          min={50}
          max={100}
          step={1}
          format={String}
          onLive={p.onQuality}
          onCommit={() => {}}
          onReset={() => p.onQuality(null)}
        />
      )}
      {p.progress ? (
        <div className="save-actions">
          <span className="save-status" role="status">
            Saving {p.progress.done} of {p.progress.total}…
          </span>
          <button type="button" className="btn" onClick={p.onCancel} {...keepFocus}>
            Cancel
          </button>
        </div>
      ) : (
        <div className="save-actions">
          <span className="save-status">{status}</span>
        </div>
      )}
      <div className="save-actions">
        <button type="button" className="btn" disabled={!p.canSave} onClick={p.onSave} title="Save (Enter saves and goes to the next image)" {...keepFocus}>
          Save
        </button>
        <button type="button" className="btn" disabled={p.unsaved === 0} onClick={p.onSaveAll} {...keepFocus}>
          Save all
        </button>
      </div>
    </section>
  );
}
