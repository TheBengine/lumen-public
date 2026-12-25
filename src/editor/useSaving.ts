import type { EditorMemory } from "./editorMemory";
import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { errorText } from "../app/messages";
import { getEditSettings, updateEditSettings } from "../lib/api";
import type { ExportItem, MetadataMode, OutputFormat } from "../lib/types";
import type { Recipe } from "./recipe";
import { saveJobs as appSaveJobs, type ItemResult, type SaveJobs } from "./saveJobs";
import { isLossy, sameRecipe, withState, type OutputSettings, type Session } from "./session";

type Notify = (text: string, error?: boolean) => void;

interface Deps {
  sessionRef: RefObject<Session>;
  /** False until the stored recipes are in: outcomes before that are applied by the load. */
  loadedRef: RefObject<boolean>;
  set(s: Session): void;
  persist(path: string, recipe: Recipe): void;
  /** Stores pending recipes; resolves when every store so far has finished. */
  flush(): Promise<void>;
  notify: RefObject<Notify>;
  /** Called after a job finished (the grid's edited dots may have changed). */
  changed: RefObject<(() => void) | undefined>;
  /** An image's original was replaced by its edited version (at `output`): its recipe starts over. */
  replaced: RefObject<(path: string, output: string) => void>;
  /** The app's export jobs (a test can pass its own). */
  jobs?: SaveJobs;
  /** Where the Format and Quality choice is kept while the editor is not on screen. */
  memory?: EditorMemory;
}

const DEFAULT_SUBFOLDER = "Redigeret";

/**
 * Output settings (subfolder, format, quality) and saving. Export jobs live at app level
 * (`saveJobs`): they outlive the editor, and a reopened editor sees what is still being saved.
 */
export function useSaving({ sessionRef, loadedRef, set, persist, flush, notify, changed, replaced, jobs = appSaveJobs, memory }: Deps) {
  // --- output settings ---
  const [format, setFormatState] = useState<OutputFormat | null>(memory?.format ?? null);
  /** The slider's value, or null while the user has not moved it (each format's own default applies). */
  const [quality, setQualityState] = useState<number | null>(memory?.quality ?? null);
  /** The user moved the quality slider (only then is a quality sent: see `exportItems`). */
  const setQuality = useCallback(
    (q: number | null) => {
      if (memory) memory.quality = q;
      setQualityState(q);
    },
    [memory],
  );
  const setFormat = useCallback(
    (f: OutputFormat | null) => {
      if (memory) Object.assign(memory, { format: f, quality: null });
      setFormatState(f);
      setQualityState(null); // a new format starts at its own default quality
    },
    [memory],
  );

  const [subfolder, setSubfolder] = useState(DEFAULT_SUBFOLDER);
  const subfolderRef = useRef(subfolder);
  subfolderRef.current = subfolder;
  const stored = useRef(DEFAULT_SUBFOLDER);
  const [replace, setReplaceState] = useState(false);
  /**
   * Which remembered settings were picked in this editor (see `OutputSettings.chosen`): only
   * those make unedited images savable.
   */
  const [chosen, setChosen] = useState<{ maxEdge: boolean; metadata: boolean }>({ maxEdge: false, metadata: false });
  const chosenRef = useRef(chosen);
  chosenRef.current = chosen;
  /** Longer side of saved images, or null for the original size; remembered. */
  const [maxEdge, setMaxEdgeState] = useState<number | null>(null);
  const maxEdgeRef = useRef(maxEdge);
  maxEdgeRef.current = maxEdge;
  const setMaxEdge = useCallback(
    (value: number | null) => {
      const before = maxEdgeRef.current;
      const wasChosen = chosenRef.current.maxEdge;
      setMaxEdgeState(value);
      setChosen((c) => ({ ...c, maxEdge: true }));
      updateEditSettings({ maxEdge: value }).catch((e) => {
        console.error("set_edit_settings failed", e);
        notify.current(errorText(e, "save the setting"), true);
        setMaxEdgeState(before);
        setChosen((c) => ({ ...c, maxEdge: wasChosen }));
      });
    },
    [notify],
  );
  /** What of the metadata saved images keep; remembered. */
  const [metadata, setMetadataState] = useState<MetadataMode>("keep");
  const metadataRef = useRef(metadata);
  metadataRef.current = metadata;
  const setMetadata = useCallback(
    (value: MetadataMode) => {
      const before = metadataRef.current;
      const wasChosen = chosenRef.current.metadata;
      setMetadataState(value);
      setChosen((c) => ({ ...c, metadata: true }));
      updateEditSettings({ metadata: value }).catch((e) => {
        console.error("set_edit_settings failed", e);
        notify.current(errorText(e, "save the setting"), true);
        setMetadataState(before);
        setChosen((c) => ({ ...c, metadata: wasChosen }));
      });
    },
    [notify],
  );
  const replaceRef = useRef(replace);
  replaceRef.current = replace;
  /**
   * What `exportItems` takes. Replacing keeps the original's format (HEIC/AVIF/GIF become
   * JPEG/PNG) at its default quality: only the size and metadata apply there.
   */
  const output = useRef<OutputSettings>({});
  output.current = replace
    ? { maxEdge, metadata, chosen }
    : { format: format ?? undefined, quality: quality !== null && (format === null || isLossy(format)) ? quality : undefined, maxEdge, metadata, chosen };
  useEffect(() => {
    let live = true;
    getEditSettings().then(
      (st) => {
        if (!live) return;
        stored.current = st.outputSubfolder;
        setSubfolder(st.outputSubfolder);
        setReplaceState(st.replaceOriginal);
        setMaxEdgeState(st.maxEdge);
        setMetadataState(st.metadata ?? "keep");
      },
      (e) => {
        console.error("get_edit_settings failed", e);
        if (live) notify.current(errorText(e, "load the save settings"), true);
      },
    );
    return () => {
      live = false;
    };
  }, [notify]);
  /** Escape in the field: back to the stored name (before the blur commits it). */
  const revertSubfolder = useCallback(() => {
    subfolderRef.current = stored.current;
    setSubfolder(stored.current);
  }, []);
  /** Stores the typed subfolder; false (and reverted) when the backend refuses it. */
  const commitSubfolder = useCallback(async (): Promise<boolean> => {
    const name = subfolderRef.current.trim();
    if (name === stored.current) {
      setSubfolder(name);
      return true;
    }
    try {
      await updateEditSettings({ outputSubfolder: name });
      stored.current = name;
      setSubfolder(name);
      return true;
    } catch (e) {
      console.error("set_edit_settings failed", e);
      notify.current(errorText(e, "use that folder name"), true);
      setSubfolder(stored.current);
      return false;
    }
  }, [notify]);

  /** "Replace original" or "Copy in subfolder"; remembered. */
  const setReplace = useCallback(
    (value: boolean) => {
      const before = replaceRef.current;
      setReplaceState(value);
      updateEditSettings({ replaceOriginal: value }).catch((e) => {
        console.error("set_edit_settings failed", e);
        notify.current(errorText(e, "save the setting"), true);
        setReplaceState(before);
      });
    },
    [notify],
  );

  // --- outcomes of export jobs (any editor's) for this editor's images ---
  const [saveErrors, setSaveErrors] = useState<Record<string, string>>({});
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(() => jobs.progress());
  useEffect(() => {
    const onItem = (r: ItemResult) => {
      const s = sessionRef.current;
      if (!(r.path in s.recipes) || !loadedRef.current) return;
      if (r.outcome) {
        setSaveErrors((m) => {
          if (!(r.path in m)) return m;
          const rest = { ...m };
          delete rest[r.path];
          return rest;
        });
        if (r.outcome.replaced) {
          replaced.current(r.path, r.outcome.output);
          return;
        }
        const now = s.recipes[r.path];
        // Edited while it was saving: store it again so the record is newer than the saved copy.
        if (!sameRecipe(now, r.sent)) persist(r.path, now);
        else set(withState(s, r.path, r.outcome.reencoded ? "reencoded" : "saved"));
      } else if (r.errorText !== undefined) {
        const text = r.errorText;
        setSaveErrors((m) => ({ ...m, [r.path]: text }));
        set(withState(s, r.path, "failed"));
      }
    };
    return jobs.subscribe({ item: onItem, progress: setProgress });
  }, [jobs, loadedRef, persist, replaced, sessionRef, set]);

  /** Starts one export job; items already being saved (by this or an earlier editor) are left out. */
  const run = useCallback(
    (items: ExportItem[]) =>
      // Replacing keeps the original's format: a format or quality override only applies to copies.
      jobs.run(
        replaceRef.current
          ? items.map((i) => ({
              path: i.path,
              recipe: i.recipe,
              replace: true,
              ...(i.maxEdge ? { maxEdge: i.maxEdge } : {}),
              ...(i.metadata ? { metadata: i.metadata } : {}),
            }))
          : items,
        {
        prepare: async () => {
          if (!(await commitSubfolder())) return null; // already reported
          await flush(); // the record must exist (and be older) before the backend marks it saved
          return stored.current;
        },
        notify: (text, error) => notify.current(text, error),
        changed: () => changed.current?.(),
      }),
    [changed, commitSubfolder, flush, jobs, notify],
  );

  const cancel = useCallback(() => jobs.cancel((text, error) => notify.current(text, error)), [jobs, notify]);

  return {
    format,
    setFormat,
    quality,
    setQuality,
    output,
    subfolder,
    setSubfolder,
    revertSubfolder,
    commitSubfolder,
    replace,
    setReplace,
    maxEdge,
    setMaxEdge,
    metadata,
    setMetadata,
    saveErrors,
    progress,
    run,
    cancel,
    jobs,
  };
}
