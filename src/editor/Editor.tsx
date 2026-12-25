import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../app/messages";
import Menu, { type MenuAt } from "../fileops/Menu";
import { autoAdjust, autoStraighten } from "../lib/api";
import type { Entry } from "../lib/types";
import { editorPreviewUrl, thumbUrl } from "../lib/mediaUrl";
import { BackIcon, BrokenImageIcon } from "../topbar/icons";
import CompareSplit from "./CompareSplit";
import { nextOverlay, OVERLAY_NAMES, OVERLAYS, type Overlay } from "./cropDrag";
import CropFrame from "./CropFrame";
import EditPanel, { keepFocus } from "./EditPanel";
import { editClipboard, pasteInto } from "./editClipboard";
import { editorKeyAction, isCompareRelease, isPanKey } from "./editorKeys";
import Filmstrip from "./Filmstrip";
import { constrainCrop, flip, geometry, levelStraighten, orientedSize, rotateBy, swapOrientation } from "./geometry";
import GlPreview, { WEBGL2_UNAVAILABLE, type PreviewLayout } from "./GlPreview";
import HistogramView, { useHistogram } from "./HistogramView";
import LevelTool from "./LevelTool";
import Presets, { usePresets } from "./Presets";
import { hasAdjustments, isUnedited, mergePart, type EditPart, type Recipe } from "./recipe";
import { FIT, panBy, stepScale, viewScale, zoomAt, zoomLabel, type Stage, type View } from "./zoom";
import SaveBar from "./SaveBar";
import { flattensAlpha, RESET_MESSAGE } from "./session";
import { PREVIEW_EDGE, useEditSession } from "./useEditSession";

interface Props {
  /** Marked images, in grid order. */
  paths: string[];
  /** The folder's files (for names and `modifiedMs`). */
  files: Entry[];
  onClose(): void;
  onMessage(text: string, error?: boolean): void;
  /** Stored edits changed in a way the grid shows (a save finished). */
  onEditsChanged?(): void;
}

const OVERLAY_KEY = "lumen.editor.overlay";
/** How long a crop overlay picked with O stays on screen. */
const OVERLAY_FLASH_MS = 1200;
/** Alt+wheel straightening is one undo step once the wheel rests this long. */
const WHEEL_COMMIT_MS = 400;

function storedOverlay(): Overlay {
  try {
    const v = localStorage.getItem(OVERLAY_KEY);
    return (OVERLAYS as readonly string[]).includes(v ?? "") ? (v as Overlay) : "thirds";
  } catch (e) {
    console.error("lumen: reading the crop overlay setting failed", e);
    return "thirds";
  }
}

/** The largest preview media:// serves (protocol.rs clamps `edge` to it): the zoomed picture. */
const MAX_PREVIEW_EDGE = 8192;

const APPLY_PARTS: [EditPart, string][] = [
  ["light", "Light and color"],
  ["crop", "Crop and rotation"],
  ["all", "Everything"],
];

export default function Editor({ paths, files, onClose, onMessage, onEditsChanged }: Props) {
  const ed = useEditSession(paths, files, onMessage, onEditsChanged);
  const { path, info, recipe, session } = ed;
  const [glUnavailable, setGlUnavailable] = useState(false);
  const [layout, setLayout] = useState<{ path: string; layout: PreviewLayout } | null>(null);

  // Keep the last shown image on screen while the next one's size loads (no GL context churn).
  const shownPath = useRef<string | null>(null);
  if (path && info && !ed.loadError) shownPath.current = path;
  const shown = shownPath.current;
  const shownInfo = shown ? ed.infos[shown] : undefined;
  const shownRecipe = shown ? session.recipes[shown] : recipe;

  const editable = ed.loaded && !!info && !ed.loadError && !glUnavailable;
  const size: [number, number] | null = info ? [info.width, info.height] : null;
  const [wp, hp] = size ? orientedSize(recipe.rotate, size[0], size[1]) : [1, 1];
  const aspect =
    recipe.aspect.type === "free" ? null : recipe.aspect.type === "original" ? wp / hp : recipe.aspect.w / recipe.aspect.h;

  // --- tools: before/after, clipping, level, overlays, straighten aids, apply menu ---
  /** Y: the divider's place (fraction of the stage width), or null when the split is off. */
  const [split, setSplit] = useState<number | null>(null);
  /** \ held: the whole picture before its light and colour edits. */
  const [comparing, setComparing] = useState(false);
  /** The physical key (`code`) held for compare: its keyup ends it (see `isCompareRelease`). */
  const compareCode = useRef<string | null>(null);
  const [clip, setClip] = useState(false);
  const [level, setLevel] = useState(false);
  const [overlay, setOverlayState] = useState<Overlay>(storedOverlay);
  const [overlayFlash, setOverlayFlash] = useState(false);
  const [straightening, setStraightening] = useState(false);
  const [applyMenu, setApplyMenu] = useState<MenuAt | null>(null);
  const flashTimer = useRef(0);
  const cycleOverlay = useCallback(() => {
    const next = nextOverlay(overlay);
    setOverlayState(next);
    try {
      localStorage.setItem(OVERLAY_KEY, next);
    } catch (e) {
      console.error("lumen: saving the crop overlay setting failed", e);
    }
    onMessage(OVERLAY_NAMES[next]);
    setOverlayFlash(true);
    window.clearTimeout(flashTimer.current);
    flashTimer.current = window.setTimeout(() => setOverlayFlash(false), OVERLAY_FLASH_MS);
  }, [overlay, onMessage]);
  useEffect(() => () => window.clearTimeout(flashTimer.current), []);

  // Auto (A / Shift+A): worked out in Rust, applied as one undo step to the image it was asked for.
  const autoBusy = useRef(false);
  const runAuto = useCallback(
    (whiteOnly: boolean) => {
      const p = ed.path;
      if (p === undefined || autoBusy.current) return;
      autoBusy.current = true;
      autoAdjust(p)
        .then(
          (a) => {
            const now = keys.current.ed;
            if (now.path !== p) return; // moved on meanwhile
            now.change((r: Recipe) => (whiteOnly ? { ...r, warmth: a.warmth, tint: a.tint } : { ...r, ...a }));
          },
          (e: unknown) => {
            console.error("lumen: auto_adjust failed", e);
            onMessage(errorText(e, "work out Auto"), true);
          },
        )
        .finally(() => {
          autoBusy.current = false;
        });
    },
    [ed.path, onMessage],
  );

  // Auto straighten: worked out in Rust from the picture's lines; one undo step.
  const straightenBusy = useRef(false);
  const runAutoStraighten = useCallback(() => {
    const p = ed.path;
    if (p === undefined || straightenBusy.current) return;
    straightenBusy.current = true;
    autoStraighten(p, recipe)
      .then(
        (v) => {
          const now = keys.current.ed;
          if (now.path !== p) return;
          if (v === null) onMessage("No clear horizon or upright found");
          else now.change((r: Recipe) => ({ ...r, straighten: v }));
        },
        (e: unknown) => {
          console.error("lumen: auto_straighten failed", e);
          onMessage(errorText(e, "straighten automatically"), true);
        },
      )
      .finally(() => {
        straightenBusy.current = false;
      });
  }, [ed.path, recipe, onMessage]);

  const copyEdits = useCallback(() => {
    if (!size) return;
    editClipboard.copy(recipe, size);
    onMessage("Edits copied");
  }, [recipe, size, onMessage]);
  const pasteEdits = useCallback(
    (part: "light" | "all") => {
      const c = editClipboard.get();
      if (!c) return onMessage("Nothing copied yet");
      if (!size) return;
      ed.change((r) => pasteInto(c, r, size, part));
      onMessage(part === "light" ? "Light and color pasted" : "Edits pasted");
    },
    [ed, size, onMessage],
  );
  const onLevelLine = useCallback(
    (dx: number, dy: number) => {
      const next = levelStraighten(recipe.straighten, dx, dy);
      if (next === null) return; // too short to tell: stay in the tool
      setLevel(false);
      ed.change((r) => ({ ...r, straighten: next }));
    },
    [ed, recipe.straighten],
  );

  // --- zoom and pan: Z, Ctrl +/−/0, Ctrl+wheel at the pointer; Space-drag or middle-drag pans ---
  const [view, setView] = useState<View>(FIT);
  const stageInfo = useRef<Stage | null>(null);
  const [spaceHeld, setSpaceHeld] = useState(false);
  useEffect(() => setView(FIT), [shown]); // every image opens fitted
  const zoomTo = useCallback((scale: number | null, at?: [number, number]) => {
    const st = stageInfo.current;
    if (!st) return;
    setView((v) => zoomAt(v, scale, at?.[0] ?? st.cssW / 2, at?.[1] ?? st.cssH / 2, st));
  }, []);
  const zoomStep = useCallback((dir: 1 | -1) => {
    const st = stageInfo.current;
    if (!st) return;
    setView((v) => zoomAt(v, stepScale(viewScale(v, st), viewScale(FIT, st), dir), st.cssW / 2, st.cssH / 2, st));
  }, []);
  const zoomSrc =
    shown && shownInfo && Math.max(shownInfo.width, shownInfo.height) > PREVIEW_EDGE
      ? editorPreviewUrl(shown, Math.min(MAX_PREVIEW_EDGE, Math.max(shownInfo.width, shownInfo.height)), ed.entries.get(shown)?.modifiedMs)
      : undefined;
  const pan = useRef<{ id: number; x: number; y: number } | null>(null);
  /** Space held, the middle button, or the left button on a zoomed Fit picture (no crop frame) pans. */
  const onStagePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    const fitPicture = e.button === 0 && view.scale !== null && recipe.mode.type === "fit" && !level;
    if (view.scale === null || !(e.button === 1 || (e.button === 0 && spaceHeld) || fitPicture)) return;
    e.preventDefault();
    e.stopPropagation(); // not a crop drag
    e.currentTarget.setPointerCapture(e.pointerId);
    pan.current = { id: e.pointerId, x: e.clientX, y: e.clientY };
  };
  const onStagePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const p = pan.current;
    const st = stageInfo.current;
    if (!p || p.id !== e.pointerId || !st) return;
    const dx = e.clientX - p.x;
    const dy = e.clientY - p.y;
    pan.current = { ...p, x: e.clientX, y: e.clientY };
    setView((v) => panBy(v, dx, dy, st));
  };
  const onStagePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (pan.current?.id !== e.pointerId) return;
    pan.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
  };

  // Alt+wheel on the stage straightens by 0.1° a notch, Ctrl+wheel zooms at the pointer (a native
  // listener: React's is passive).
  const stageRef = useRef<HTMLDivElement>(null);
  const wheelTimer = useRef(0);
  const wheel = useRef({ ed, editable });
  wheel.current = { ed, editable };
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey && !e.altKey && e.deltaY !== 0) {
        e.preventDefault();
        const st = stageInfo.current;
        if (!st || !wheel.current.editable) return;
        const box = el.getBoundingClientRect();
        const factor = e.deltaY < 0 ? 1.25 : 0.8;
        setView((v) => zoomAt(v, viewScale(v, st) * factor, e.clientX - box.left, e.clientY - box.top, st));
        return;
      }
      if (!e.altKey || e.ctrlKey || !wheel.current.editable || e.deltaY === 0) return;
      e.preventDefault();
      const step = e.deltaY < 0 ? 0.1 : -0.1;
      wheel.current.ed.update((r) => ({ ...r, straighten: Math.round(Math.min(45, Math.max(-45, r.straighten + step)) * 10) / 10 }));
      setStraightening(true);
      window.clearTimeout(wheelTimer.current);
      wheelTimer.current = window.setTimeout(() => {
        setStraightening(false);
        wheel.current.ed.commit();
      }, WHEEL_COMMIT_MS);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      el.removeEventListener("wheel", onWheel);
      window.clearTimeout(wheelTimer.current);
    };
  }, []);

  // Presets: hover or focus shows one in the preview only; a click applies it.
  const presets = usePresets(onMessage);
  const [presetPreview, setPresetPreview] = useState<Recipe | null>(null);
  useEffect(() => setPresetPreview(null), [path]);
  const previewRecipe = presetPreview && shown === path && shownRecipe ? mergePart(shownRecipe, presetPreview, "light") : shownRecipe;

  const histogram = useHistogram(path, recipe, editable);
  const out = size ? geometry(recipe, size[0], size[1]) : null;
  const pixelSize: [number, number] | null = out ? [out.width, out.height] : null;

  const { flush, fail, commit, commitSubfolder } = ed;
  const close = useCallback(() => {
    void commitSubfolder();
    commit(); // a gesture still open (a typed aspect) is stored too
    void flush().finally(onClose); // the recipe is stored before the grid reads the edited dots
  }, [commit, commitSubfolder, flush, onClose]);
  const onGlError = useCallback(
    (message: string) => {
      if (message === WEBGL2_UNAVAILABLE) setGlUnavailable(true);
      else if (shown) fail(shown, message);
    },
    [fail, shown],
  );
  const onLayout = useCallback((l: PreviewLayout) => shown && setLayout({ path: shown, layout: l }), [shown]);

  // --- keys ---
  const tools = { runAuto, copyEdits, pasteEdits, cycleOverlay, level, size, zoomTo, zoomStep, zoomed: view.scale !== null };
  const keys = useRef({ ed, editable, close, tools });
  keys.current = { ed, editable, close, tools };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isPanKey(e, e.target as HTMLElement | null)) {
        e.preventDefault(); // no page scroll; the next drag pans
        if (!e.repeat) setSpaceHeld(true);
        return;
      }
      const action = editorKeyAction(e, e.target as HTMLElement | null);
      if (!action) return;
      const { ed: s, editable: canEdit, close: doClose, tools: t } = keys.current;
      const i = s.session.index;
      e.preventDefault();
      switch (action) {
        case "close":
          // Escape leaves the level tool first.
          if (t.level) return setLevel(false);
          return doClose();
        case "compare":
          compareCode.current = e.code;
          return setComparing(true);
        case "split":
          return setSplit((v) => (v === null ? 0.5 : null));
        case "clipping":
          return setClip((v) => !v);
        case "next":
          return s.setIndex(i + 1);
        case "prev":
          return s.setIndex(i - 1);
        case "saveNext":
          return s.saveNext();
      }
      if (!canEdit) return;
      switch (action) {
        case "rotR":
          return s.change((r) => rotateBy(r, 90));
        case "rotL":
          return s.change((r) => rotateBy(r, -90));
        case "flipH":
          return s.change((r) => flip(r, "h"));
        case "flipV":
          return s.change((r) => flip(r, "v"));
        case "undo":
          return s.undo();
        case "redo":
          return s.redo();
        case "auto":
          return t.runAuto(false);
        case "autoWhite":
          return t.runAuto(true);
        case "swap": {
          const sz = t.size;
          return sz && s.change((r) => swapOrientation(r, sz));
        }
        case "overlay":
          return t.cycleOverlay();
        case "level":
          return setLevel((v) => !v);
        case "copy":
          return t.copyEdits();
        case "paste":
          return t.pasteEdits("light");
        case "pasteAll":
          return t.pasteEdits("all");
        case "zoomToggle":
          return t.zoomTo(t.zoomed ? null : 1);
        case "zoomIn":
          return t.zoomStep(1);
        case "zoomOut":
          return t.zoomStep(-1);
        case "zoomFit":
          return t.zoomTo(null);
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (isCompareRelease(e, compareCode.current)) {
        compareCode.current = null;
        setComparing(false);
      }
      if (e.key === " ") setSpaceHeld(false);
    };
    // A release in another window never arrives here.
    const onBlur = () => {
      compareCode.current = null;
      setComparing(false);
      setSpaceHeld(false);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
  }, []);

  const name = ed.entry?.name ?? path ?? "";
  const stageMessage = glUnavailable
    ? WEBGL2_UNAVAILABLE + " Editing is turned off."
    : ed.editsError
      ? ed.editsError
      : ed.loadError
        ? ed.loadError
        : !ed.loaded || !info
          ? "Loading…"
          : null;
  const blocking = glUnavailable || !!ed.editsError || !!ed.loadError;

  return (
    <main className="app-main editor" data-slot="editor">
      <div className="editor-bar">
        <button type="button" className="btn" onClick={close} title="Back to the grid (Esc)" {...keepFocus}>
          <BackIcon />
          Grid
        </button>
        <span className="editor-name" title={path}>
          {name}
        </span>
        <span className="editor-pos">
          {session.index + 1} / {session.paths.length}
        </span>
        <div className="editor-tools">
          <button type="button" className="btn" disabled={!editable || !ed.canUndo} onClick={ed.undo} title="Undo (Ctrl+Z)" {...keepFocus}>
            Undo
          </button>
          <button type="button" className="btn" disabled={!editable || !ed.canRedo} onClick={ed.redo} title="Redo (Ctrl+Y)" {...keepFocus}>
            Redo
          </button>
          <button type="button" className="btn" disabled={!editable || isUnedited(recipe)} onClick={ed.reset} {...keepFocus}>
            Reset
          </button>
          <button
            type="button"
            className="btn"
            disabled={!editable || ed.applying || session.paths.length < 2}
            aria-haspopup="menu"
            aria-expanded={applyMenu !== null}
            onClick={(e) => {
              const b = e.currentTarget.getBoundingClientRect();
              setApplyMenu({ x: b.left, y: b.bottom + 4 });
            }}
            {...keepFocus}
          >
            Apply to all marked
          </button>
        </div>
      </div>
      {applyMenu !== null && (
        <Menu
          label="Apply to all marked"
          heading={`To ${session.paths.length - 1} other ${session.paths.length === 2 ? "image" : "images"}`}
          at={applyMenu}
          items={APPLY_PARTS.map(([part, label]) => ({ label, onSelect: () => void ed.applyToAll(part) }))}
          onClose={() => setApplyMenu(null)}
        />
      )}

      <div
        className={spaceHeld && view.scale !== null ? "editor-stage can-pan" : "editor-stage"}
        ref={stageRef}
        onPointerDownCapture={onStagePointerDown}
        onPointerMove={onStagePointerMove}
        onPointerUp={onStagePointerUp}
        onPointerCancel={onStagePointerUp}
        onLostPointerCapture={onStagePointerUp}
      >
        {shown && shownInfo && !glUnavailable && (
          <GlPreview
            key={ed.imageTry}
            src={ed.previewSrc(shown)}
            placeholder={thumbUrl(shown, ed.entries.get(shown)?.modifiedMs)}
            sourceSize={[shownInfo.width, shownInfo.height]}
            recipe={previewRecipe}
            flatten={flattensAlpha(ed.replace ? shownInfo.defaultFormat : (ed.format ?? shownInfo.defaultFormat))}
            split={comparing ? 1 : split}
            clip={clip}
            view={view}
            zoomSrc={zoomSrc}
            stage={stageInfo}
            onError={onGlError}
            onLayout={onLayout}
          />
        )}
        {editable && recipe.mode.type === "crop" && layout && layout.path === path && (
          <CropFrame
            crop={constrainCrop(recipe.crop, wp, hp, recipe.straighten)}
            aspect={aspect}
            layout={layout.layout}
            orientedSize={[wp, hp]}
            straighten={recipe.straighten}
            overlay={overlay}
            showOverlay={overlayFlash}
            fineGrid={straightening}
            pixelSize={pixelSize}
            onChange={(crop) => ed.update((r) => ({ ...r, crop }))}
            onCommit={ed.commit}
          />
        )}
        {editable && split !== null && !comparing && <CompareSplit split={split} onSplit={setSplit} />}
        {editable && comparing && <span className="stage-pill compare-before">Before</span>}
        {editable && level && <LevelTool onLine={onLevelLine} />}
        {editable && view.scale !== null && stageInfo.current && (
          <span className="stage-pill zoom-pill" aria-live="polite">
            {zoomLabel(view.scale)}
          </span>
        )}
        {stageMessage && (
          <div className={blocking ? "stage-message blocking" : "stage-message"} role={blocking ? "alert" : undefined}>
            {blocking && <BrokenImageIcon />}
            <p className={blocking ? "error" : undefined}>{stageMessage}</p>
            {ed.loadError && !ed.editsError && !glUnavailable && path !== undefined && (
              <button type="button" className="btn" onClick={() => ed.retryImage(path)}>
                Try again
              </button>
            )}
            {ed.editsError && !glUnavailable && (
              <>
                <p>Editing stays off until the stored edits load.</p>
                <button type="button" className="btn" onClick={ed.retryLoad}>
                  Retry
                </button>
              </>
            )}
          </div>
        )}
        {(ed.saveError || ed.wasReset) && !blocking && (
          <p className={ed.saveError ? "stage-note error" : "stage-note"}>{ed.saveError ?? RESET_MESSAGE}</p>
        )}
      </div>

      <aside className="editor-panel" aria-label="Edit">
        <HistogramView histogram={editable ? histogram : null} clip={clip} onClip={() => setClip((v) => !v)} disabled={!editable} />
        <EditPanel
          key={path}
          recipe={recipe}
          size={size}
          disabled={!editable}
          onLive={ed.update}
          onCommit={ed.commit}
          onChange={ed.change}
          onAuto={() => runAuto(false)}
          onAutoWhite={() => runAuto(true)}
          onAutoStraighten={runAutoStraighten}
          onDrag={(what, d) => what === "straighten" && setStraightening(d)}
          presets={
            <Presets
              presets={presets.presets}
              onPreview={(p) => setPresetPreview(p && editable ? p.recipe : null)}
              onApply={(p) => editable && ed.change((r) => mergePart(r, p.recipe, "light"))}
              onSave={(name) => presets.save(name, recipe)}
              onDelete={(name) => void presets.remove(name)}
              canSave={editable && hasAdjustments(recipe)}
            />
          }
        />
        <SaveBar
          replace={ed.replace}
          onReplace={ed.setReplace}
          maxEdge={ed.maxEdge}
          onMaxEdge={ed.setMaxEdge}
          metadata={ed.metadata}
          onMetadata={ed.setMetadata}
          subfolder={ed.subfolder}
          onSubfolder={ed.setSubfolder}
          onSubfolderRevert={ed.revertSubfolder}
          onSubfolderCommit={() => void ed.commitSubfolder()}
          format={ed.format}
          onFormat={ed.setFormat}
          sourceFormat={info?.defaultFormat ?? null}
          quality={ed.quality}
          onQuality={ed.setQuality}
          canSave={ed.loaded && !ed.loadError && (ed.convert || !isUnedited(recipe))}
          unsaved={ed.unsaved}
          convert={ed.convert}
          progress={ed.progress}
          onSave={() => ed.save("current")}
          onSaveAll={() => ed.save("all")}
          onCancel={ed.cancel}
        />
      </aside>

      <Filmstrip
        paths={session.paths}
        states={session.states}
        index={session.index}
        entries={ed.entries}
        onSelect={ed.setIndex}
      />
    </main>
  );
}
