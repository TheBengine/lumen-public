import { memo, useEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { emptyCurves } from "./curve";
import CurveEditor from "./CurveEditor";
import { applyToTarget, flip, rotateBy, swapOrientation } from "./geometry";
import type { AdjustmentKey, Aspect, Recipe } from "./recipe";
import Slider, { signed } from "./Slider";
import type { RecipeChange } from "./useEditSession";

interface Props {
  recipe: Recipe;
  /** Post-EXIF size of the current image, null until known. */
  size: [number, number] | null;
  disabled: boolean;
  onLive(change: RecipeChange): void;
  onCommit(): void;
  /** Live change and commit in one (buttons, chips). */
  onChange(change: RecipeChange): void;
  /** Auto light and colour (an "Auto" button in the Light header); omitted: no button. */
  onAuto?(): void;
  /** Auto white balance only (Color header). */
  onAutoWhite?(): void;
  /** A slider drag started or ended (the editor shows aids while straightening). */
  onDrag?(what: "straighten" | "other", dragging: boolean): void;
  /** The Presets section's content (above Light); omitted: no section. */
  presets?: ReactNode;
  /** Level the horizon automatically (an action in the Crop header); omitted: no button. */
  onAutoStraighten?(): void;
}

/** Ratio chips stand for both orientations (3:2 also means 2:3); the swap button turns them. */
export const PRESETS: [string, Aspect][] = [
  ["Free", { type: "free" }],
  ["Original", { type: "original" }],
  ["1:1", { type: "ratio", w: 1, h: 1 }],
  ["4:5", { type: "ratio", w: 4, h: 5 }],
  ["3:2", { type: "ratio", w: 3, h: 2 }],
  ["4:3", { type: "ratio", w: 4, h: 3 }],
  ["16:9", { type: "ratio", w: 16, h: 9 }],
];

/** Same aspect, a ratio in either orientation (rotating turns 4:5 into 5:4: still the 4:5 chip). */
export const sameAspectEitherWay = (a: Aspect, b: Aspect) =>
  a.type === b.type &&
  (a.type !== "ratio" || (b.type === "ratio" && ((a.w === b.w && a.h === b.h) || (a.w === b.h && a.h === b.w))));
export const isPreset = (a: Aspect) => PRESETS.some(([, p]) => sameAspectEitherWay(p, a));

/** Buttons keep focus where it was when clicked, so Enter and the arrows stay with the editor. */
export const keepFocus = { onMouseDown: (e: MouseEvent) => e.preventDefault() };

const pct = (v: number) => Math.round(v * 100);

/** Right panel: Crop, Borders, Light & color. Remount it per image (`key`). */
function EditPanel({ recipe: r, size, disabled, onLive, onCommit, onChange, onAuto, onAutoWhite, onDrag: onDragWhat, presets, onAutoStraighten }: Props) {
  const onDrag = onDragWhat && ((d: boolean) => onDragWhat("other", d));
  const ratio = r.aspect.type === "ratio" ? r.aspect : null;
  // Derived from the recipe on every render (a rotate swaps the ratio; undo can bring any back):
  // Custom is open for a ratio that is no chip, or after a click on Custom until a chip is picked.
  const [customForced, setCustomForced] = useState(false);
  const customOpen = customForced || (!!ratio && !isPreset(r.aspect));
  const [customW, setCustomW] = useState(String(ratio?.w ?? 1));
  const [customH, setCustomH] = useState(String(ratio?.h ?? 1));
  /** The custom fields being typed in, and the recipe when that began (Escape goes back to it). */
  const typing = useRef<Recipe | null>(null);
  useEffect(() => {
    if (typing.current || !ratio) return;
    setCustomW(String(ratio.w));
    setCustomH(String(ratio.h));
  }, [ratio?.w, ratio?.h]); // eslint-disable-line react-hooks/exhaustive-deps

  const fitAspect = (a: Aspect) => (x: Recipe) =>
    size ? applyToTarget({ ...x, aspect: a }, size, size) : { ...x, aspect: a };
  const pick = (a: Aspect) => {
    setCustomForced(false);
    // A ratio chip keeps the orientation the frame has now (3:2 on a portrait frame is 2:3).
    const turned =
      a.type === "ratio" && ratio && a.w !== a.h && (a.w > a.h) !== (ratio.w > ratio.h) ? { ...a, w: a.h, h: a.w } : a;
    onChange(fitAspect(turned));
  };
  const parsed = (s: string) => (/^\d{1,4}$/.test(s) && Number(s) > 0 ? Number(s) : null);
  const customAspect = (w: string, h: string): Aspect | null => {
    const pw = parsed(w);
    const ph = parsed(h);
    return pw && ph ? { type: "ratio", w: pw, h: ph } : null;
  };
  const openCustom = () => {
    setCustomForced(true);
    const a = customAspect(customW, customH);
    if (a) onChange(fitAspect(a));
  };
  const typeCustom = (w: string, h: string) => {
    setCustomW(w);
    setCustomH(h);
    const a = customAspect(w, h);
    if (a) onLive(fitAspect(a));
  };
  const customFocus = () => {
    if (!typing.current) typing.current = r;
  };
  const customBlur = () => {
    typing.current = null;
    onCommit();
  };
  /** Escape: back to the recipe from before the typing, and out of the field (the next Escape closes). */
  const customKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") e.currentTarget.blur();
    if (e.key !== "Escape") return;
    const start = typing.current;
    if (start) {
      onLive(start);
      const a = start.aspect.type === "ratio" ? start.aspect : null;
      setCustomW(String(a?.w ?? 1));
      setCustomH(String(a?.h ?? 1));
    }
    e.currentTarget.blur();
  };
  const canSwap = !!ratio && ratio.w !== ratio.h;
  const fit = r.mode.type === "fit";

  return (
    <fieldset className="edit-panel" disabled={disabled}>
      <Section
        title="Crop"
        action={onAutoStraighten && <SectionAction label="Auto straighten" title="Level the horizon automatically" onClick={onAutoStraighten} />}
      >
        <div className="chips" role="group" aria-label="Format">
          {PRESETS.map(([label, a]) => (
            <button
              key={label}
              type="button"
              className="chip"
              aria-pressed={!customOpen && sameAspectEitherWay(r.aspect, a)}
              onClick={() => pick(a)}
              {...keepFocus}
            >
              {label}
            </button>
          ))}
          <button type="button" className="chip" aria-pressed={customOpen} onClick={openCustom} {...keepFocus}>
            Custom
          </button>
          <button
            type="button"
            className="chip chip-icon"
            disabled={!canSwap}
            aria-label={ratio && ratio.w < ratio.h ? "Make landscape (X)" : "Make portrait (X)"}
            title={ratio && ratio.w < ratio.h ? "Make landscape (X)" : "Make portrait (X)"}
            onClick={() => size && onChange((x) => swapOrientation(x, size))}
            {...keepFocus}
          >
            <svg className="icon-svg" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              {ratio && ratio.w < ratio.h ? <rect x="2" y="4.5" width="12" height="7" rx="1" /> : <rect x="4.5" y="2" width="7" height="12" rx="1" />}
            </svg>
          </button>
        </div>
        {customOpen && (
          <div className="custom-aspect">
            <input
              className="field"
              inputMode="numeric"
              aria-label="Width ratio"
              value={customW}
              onChange={(e) => typeCustom(e.target.value, customH)}
              onFocus={customFocus}
              onBlur={customBlur}
              onKeyDown={customKey}
            />
            <span aria-hidden="true">:</span>
            <input
              className="field"
              inputMode="numeric"
              aria-label="Height ratio"
              value={customH}
              onChange={(e) => typeCustom(customW, e.target.value)}
              onFocus={customFocus}
              onBlur={customBlur}
              onKeyDown={customKey}
            />
          </div>
        )}
        <div className="tool-row">
          <IconButton label="Rotate left (Shift+R)" onClick={() => onChange((x) => rotateBy(x, -90))}>
            <path d="M3 2.5v3.5h3.5" />
            <path d="M3.4 6A5 5 0 1 1 4.5 11.5" />
          </IconButton>
          <IconButton label="Rotate right (R)" onClick={() => onChange((x) => rotateBy(x, 90))}>
            <path d="M13 2.5v3.5H9.5" />
            <path d="M12.6 6A5 5 0 1 0 11.5 11.5" />
          </IconButton>
          <IconButton label="Flip horizontal (H)" onClick={() => onChange((x) => flip(x, "h"))}>
            <path d="M8 1.5v13" />
            <path d="M5.5 4 2 12h3.5z" />
            <path d="M10.5 4 14 12h-3.5z" />
          </IconButton>
          <IconButton label="Flip vertical (V)" onClick={() => onChange((x) => flip(x, "v"))}>
            <path d="M1.5 8h13" />
            <path d="M4 5.5 12 2v3.5z" />
            <path d="M4 10.5 12 14v-3.5z" />
          </IconButton>
        </div>
        <Slider
          label="Straighten"
          value={r.straighten}
          min={-45}
          max={45}
          step={0.1}
          detent={0.5}
          resetTo={0}
          format={(v) => `${v > 0 ? "+" : v < 0 ? "−" : ""}${Math.abs(v).toFixed(1)}°`}
          onLive={(v) => onLive((x) => ({ ...x, straighten: Math.round(v * 10) / 10 }))}
          onCommit={onCommit}
          onDrag={onDragWhat && ((d) => onDragWhat("straighten", d))}
        />
      </Section>

      <Section title="Borders">
        <div className="chips" role="group" aria-label="Mode">
          {(["crop", "fit"] as const).map((m) => (
            <button
              key={m}
              type="button"
              className="chip"
              aria-pressed={r.mode.type === m}
              onClick={() => onChange((x) => ({ ...x, mode: { type: m } }))}
              {...keepFocus}
            >
              {m === "crop" ? "Crop" : "Fit"}
            </button>
          ))}
        </div>
        <div className="chips" role="group" aria-label="Fill">
          {(["black", "blur"] as const).map((f) => (
            <button
              key={f}
              type="button"
              className="chip"
              disabled={!fit}
              aria-pressed={r.fill.type === f}
              onClick={() => onChange((x) => ({ ...x, fill: { type: f } }))}
              {...keepFocus}
            >
              {f === "black" ? "Black" : "Blur"}
            </button>
          ))}
        </div>
        <Slider
          label="Margin"
          value={pct(r.margin)}
          min={0}
          max={25}
          step={1}
          resetTo={0}
          disabled={!fit}
          format={(v) => `${v} %`}
          onLive={(v) => onLive((x) => ({ ...x, margin: v / 100 }))}
          onCommit={onCommit}
        />
        {!fit && <p className="panel-hint">Fill and margin apply in Fit mode.</p>}
      </Section>

      {presets && <Section title="Presets">{presets}</Section>}

      <Section title="Light" action={onAuto && <SectionAction label="Auto" name="Auto light and color (A)" title="Auto light and color (A)" onClick={onAuto} />}>
        {LIGHT.map(([k, label]) => (
          <AdjustSlider key={k} k={k} label={label} recipe={r} onLive={onLive} onCommit={onCommit} onDrag={onDrag} />
        ))}
      </Section>

      <Section title="Color" action={onAutoWhite && <SectionAction label="Auto" name="Auto white balance (Shift+A)" title="Auto white balance (Shift+A)" onClick={onAutoWhite} />}>
        {COLOR.map(([k, label]) => (
          <AdjustSlider key={k} k={k} label={label} recipe={r} onLive={onLive} onCommit={onCommit} onDrag={onDrag} />
        ))}
      </Section>

      <Section title="Curve">
        <CurveEditor
          curve={r.curve ?? emptyCurves()}
          onLive={(curve) => onLive((x) => ({ ...x, curve }))}
          onCommit={onCommit}
          onChange={(curve) => onChange((x) => ({ ...x, curve }))}
          disabled={disabled}
        />
      </Section>
    </fieldset>
  );
}

const LIGHT: [AdjustmentKey, string][] = [
  ["exposure", "Exposure"],
  ["brightness", "Brightness"],
  ["contrast", "Contrast"],
  ["highlights", "Highlights"],
  ["shadows", "Shadows"],
  ["whites", "Whites"],
  ["blacks", "Blacks"],
  ["vignette", "Vignette"],
];
const COLOR: [AdjustmentKey, string][] = [
  ["warmth", "Temperature"],
  ["tint", "Tint"],
  ["vibrance", "Vibrance"],
  ["saturation", "Saturation"],
];

/** One light or colour slider: −100..100, double-click resets to 0. */
function AdjustSlider(p: {
  k: AdjustmentKey;
  label: string;
  recipe: Recipe;
  onLive(change: RecipeChange): void;
  onCommit(): void;
  onDrag?(dragging: boolean): void;
}) {
  const { k } = p;
  return (
    <Slider
      label={p.label}
      value={pct(p.recipe[k] ?? 0)}
      min={-100}
      max={100}
      step={1}
      resetTo={0}
      format={signed}
      onLive={(v) => p.onLive((x) => ({ ...x, [k]: v / 100 }))}
      onCommit={p.onCommit}
      onDrag={p.onDrag}
    />
  );
}

function Section({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section className="panel-section">
      <div className="panel-section-head">
        <h2>{title}</h2>
        {action}
      </div>
      {children}
    </section>
  );
}

/** A section header's action; `name` is its accessible name when the visible `label` is shared (two "Auto"). */
function SectionAction({ label, name, title, onClick }: { label: string; name?: string; title: string; onClick(): void }) {
  return (
    <button type="button" className="chip section-action" aria-label={name} title={title} onClick={onClick} {...keepFocus}>
      {label}
    </button>
  );
}

function IconButton({ label, onClick, children }: { label: string; onClick(): void; children: ReactNode }) {
  return (
    <button type="button" className="btn icon" aria-label={label} title={label} onClick={onClick} {...keepFocus}>
      <svg className="icon-svg" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        {children}
      </svg>
    </button>
  );
}

// Memoised: the video editor renders on every played frame, and the panel's props only change
// when the recipe does.
export default memo(EditPanel);
