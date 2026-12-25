import { onWindowClosing } from "../app/closeFlush";
import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { errorText } from "../app/messages";
import { editInfo, editInfos, getEdits, saveEdit } from "../lib/api";
import { editorPreviewUrl } from "../lib/mediaUrl";
import type { EditInfo, Entry } from "../lib/types";
import { PREFETCH_SETTLE_MS, prefetchTargets } from "../viewer/usePrefetch";
import { editorMemory } from "./editorMemory";
import { createHistory } from "./history";
import { defaultRecipe, type EditPart, type Recipe } from "./recipe";
import { saveJobs } from "./saveJobs";
import {
  applyToAll as applyToAllPure,
  changesOutput,
  exportItems,
  gestureEnd,
  initialSession,
  itemErrorText,
  loadOutcome,
  needsSave,
  renamePath,
  resetMessage,
  sameRecipe as same,
  withRecipe,
  withState,
  type ItemState,
  type LoadOutcome,
  type Session,
} from "./session";
import { useSaving } from "./useSaving";

export const PREVIEW_EDGE = 2560;
const PERSIST_MS = 300;

type Notify = (text: string, error?: boolean) => void;
/** A new recipe, or a function of the current one (always the latest, not the last render's). */
export type RecipeChange = Recipe | ((r: Recipe) => Recipe);

const fileName = (p: string) => p.slice(Math.max(p.lastIndexOf("\\"), p.lastIndexOf("/")) + 1);

/**
 * The editor's state: recipes and filmstrip states of the marked images (restored from the
 * database), per-image undo history, debounced persistence, sizes from `editInfo`, preview
 * prefetch of the neighbours, and saving through export jobs.
 */
export function useEditSession(paths: string[], files: Entry[], onMessage: Notify, onEditsChanged?: () => void) {
  const notify = useRef(onMessage);
  notify.current = onMessage;
  const changed = useRef(onEditsChanged);
  changed.current = onEditsChanged;

  const entries = useMemo(() => new Map(files.map((f) => [f.path, f])), [files]);
  const entriesRef = useRef(entries);
  entriesRef.current = entries;
  const previewSrc = useCallback(
    (p: string) => editorPreviewUrl(p, PREVIEW_EDGE, entriesRef.current.get(p)?.modifiedMs),
    [],
  );

  const [memory] = useState(() => editorMemory(paths));
  const [session, setSessionState] = useState<Session>(() => {
    const s = initialSession(paths, {});
    return { ...s, index: Math.min(Math.max(memory.index, 0), Math.max(paths.length - 1, 0)) };
  });
  const sessionRef = useRef(session); // synchronous source of truth; state mirrors it for rendering
  const set = useCallback(
    (s: Session) => {
      sessionRef.current = s;
      memory.index = s.index;
      setSessionState(s);
    },
    [memory],
  );
  const [loaded, setLoaded] = useState(false);
  /**
   * Nothing edits, saves or records history before the stored recipes are in (histories start
   * from them, and an edit made over defaults would replace a stored recipe it never saw).
   */
  const loadedRef = useRef(false);
  /** Why the stored recipes could not be loaded (editing stays off until a retry succeeds). */
  const [editsError, setEditsError] = useState<string | null>(null);
  const [resetPaths, setResetPaths] = useState<ReadonlySet<string>>(new Set());
  const [, bump] = useReducer((n: number) => n + 1, 0); // history changed
  const failed = useRef(new Set<string>());
  /** Per image, the recipe last stored (or loaded): only a different one is stored again. */
  const storedRecipes = useRef(new Map<string, Recipe>());

  // --- load stored recipes ---
  const loading = useRef(false);
  const load = useCallback(() => {
    if (loading.current || loadedRef.current) return;
    loading.current = true;
    setEditsError(null);
    const settle = (o: LoadOutcome) => {
      loading.current = false;
      if (!o.loaded) {
        notify.current(o.error, true);
        setEditsError(o.error);
        return;
      }
      set(o.session);
      for (const p of o.session.paths) storedRecipes.current.set(p, o.session.recipes[p]);
      if (o.reset.length > 0) {
        setResetPaths(new Set(o.reset));
        notify.current(resetMessage(o.reset.length));
      }
      loadedRef.current = true;
      setLoaded(true);
    };
    // An editInfo that failed first keeps its image failed; a job that finished meanwhile counts.
    const ctx = () => ({ index: sessionRef.current.index, failed: failed.current, saved: saveJobs.saved });
    getEdits(paths).then(
      (res) => settle(loadOutcome(paths, { ok: true, ...res }, ctx())),
      (e: unknown) => {
        console.error("get_edits failed", e);
        settle(loadOutcome(paths, { ok: false, error: e }, ctx()));
      },
    );
  }, [paths, set]);
  const started = useRef(false);
  useEffect(() => {
    // Once per mount, not again under StrictMode: get_edits drops stale rows as it reports them.
    // The editor is remounted for every new set of marked images.
    if (started.current) return;
    started.current = true;
    load();
  }, [load]);

  // --- sizes (editInfo) and per-image load errors ---
  const [infos, setInfos] = useState<Record<string, EditInfo>>({});
  const infosRef = useRef(infos);
  const infoCalls = useRef(new Map<string, Promise<EditInfo | null>>());
  const [loadErrors, setLoadErrors] = useState<Record<string, string>>({});

  const fail = useCallback(
    (path: string, reason: string) => {
      failed.current.add(path);
      setLoadErrors((m) => ({ ...m, [path]: reason }));
      set(withState(sessionRef.current, path, "failed"));
    },
    [set],
  );

  /**
   * An image that could not be read or shown is tried again: a file a sync client held for a
   * moment, or a decode that failed once, no longer leaves the image unsavable until the editor
   * is reopened.
   */
  const [imageTry, setImageTry] = useState(0);
  const retryImage = useCallback(
    (path: string) => {
      failed.current.delete(path);
      infoCalls.current.delete(path);
      setLoadErrors((m) => {
        const rest = { ...m };
        delete rest[path];
        return rest;
      });
      const s = sessionRef.current;
      if (path in s.recipes) set(withState(s, path, same(s.recipes[path], defaultRecipe()) ? "none" : "edited"));
      setImageTry((n) => n + 1);
      void ensureInfoRef.current(path);
    },
    [set],
  );
  const ensureInfoRef = useRef<(path: string) => Promise<EditInfo | null>>(() => Promise.resolve(null));

  const ensureInfo = useCallback(
    (path: string): Promise<EditInfo | null> => {
      const known = infoCalls.current.get(path);
      if (known) return known;
      const call = editInfo(path).then(
        (info) => {
          infosRef.current = { ...infosRef.current, [path]: info };
          setInfos(infosRef.current);
          return info;
        },
        (e: unknown) => {
          console.error("edit_info failed", path, e);
          fail(path, itemErrorText(e, `read ${fileName(path)}`));
          return null;
        },
      );
      infoCalls.current.set(path, call);
      return call;
    },
    [fail],
  );
  ensureInfoRef.current = ensureInfo;

  /**
   * `ensureInfo` for many images in one `editInfos` call (read in parallel in Rust), and one
   * state update for all of them. Sizes already known or being read are reused.
   */
  const ensureInfos = useCallback(
    async (paths: string[]): Promise<(EditInfo | null)[]> => {
      const missing = paths.filter((p) => !infoCalls.current.has(p));
      if (missing.length > 0) {
        const batch = editInfos(missing).then(
          (answers) => {
            const byPath = new Map(answers.map((a) => [a.path, a]));
            const add: Record<string, EditInfo> = {};
            for (const p of missing) {
              const a = byPath.get(p);
              if (a?.info) add[p] = a.info;
              else {
                console.error("edit_infos failed", p, a?.error);
                fail(p, itemErrorText(a?.error ?? new Error("no answer"), `read ${fileName(p)}`));
              }
            }
            infosRef.current = { ...infosRef.current, ...add };
            setInfos(infosRef.current);
            return add;
          },
          (e: unknown) => {
            console.error("edit_infos failed", e);
            for (const p of missing) fail(p, itemErrorText(e, `read ${fileName(p)}`));
            return {} as Record<string, EditInfo>;
          },
        );
        for (const p of missing) infoCalls.current.set(p, batch.then((add) => add[p] ?? null));
      }
      return Promise.all(paths.map((p) => infoCalls.current.get(p)!));
    },
    [fail],
  );

  // --- persistence: debounced, ordered per path ---
  const pending = useRef(new Map<string, Recipe>());
  const chains = useRef(new Map<string, Promise<void>>());
  const persistTimer = useRef<number | undefined>(undefined);
  const flush = useCallback((): Promise<void> => {
    window.clearTimeout(persistTimer.current);
    for (const [path, recipe] of pending.current) {
      const prev = chains.current.get(path) ?? Promise.resolve();
      const next = prev
        .then(async () => {
          await saveEdit(path, recipe);
        })
        .catch((e: unknown) => {
          // Not stored: the next change (or leaving) tries again instead of taking it as stored.
          if (storedRecipes.current.get(path) === recipe) storedRecipes.current.delete(path);
          console.error("save_edit failed", path, e);
          notify.current(errorText(e, `store the edit of ${fileName(path)}`), true);
        });
      chains.current.set(path, next);
    }
    pending.current.clear();
    return Promise.all(chains.current.values()).then(() => undefined);
  }, []);
  const persist = useCallback(
    (path: string, recipe: Recipe) => {
      storedRecipes.current.set(path, recipe);
      pending.current.set(path, recipe);
      window.clearTimeout(persistTimer.current);
      persistTimer.current = window.setTimeout(() => void flush(), PERSIST_MS);
    },
    [flush],
  );
  // --- editing and history (one undo step per commit) ---
  const histories = useRef(memory.histories);
  const history = useCallback((path: string) => {
    let h = histories.current.get(path);
    if (!h) {
      h = createHistory(sessionRef.current.recipes[path] ?? defaultRecipe());
      histories.current.set(path, h);
    }
    return h;
  }, []);
  const currentPath = () => sessionRef.current.paths[sessionRef.current.index];

  /** Recipe and state of an image when its current gesture began. */
  const gestures = useRef(new Map<string, { recipe: Recipe; state: ItemState }>());
  /**
   * Live change (slider moving, frame dragging): shown, not yet stored or an undo step.
   * A change to an identical recipe does nothing.
   */
  const update = useCallback(
    (next: RecipeChange) => {
      const path = currentPath();
      if (path === undefined || !loadedRef.current) return;
      const cur = sessionRef.current.recipes[path];
      const recipe = typeof next === "function" ? next(cur) : next;
      if (same(recipe, cur)) return;
      history(path); // created with the recipe before this change
      if (!gestures.current.has(path)) gestures.current.set(path, { recipe: cur, state: sessionRef.current.states[path] });
      set(withRecipe(sessionRef.current, path, recipe));
    },
    [history, set],
  );
  /**
   * End of a gesture: the recipe is stored if it differs from the stored one (a drag that returns
   * to its start stores nothing and keeps the image's state, e.g. saved), and it becomes one undo
   * step if it changed.
   */
  const commit = useCallback(() => {
    const path = currentPath();
    if (path === undefined || !loadedRef.current) return;
    const r = sessionRef.current.recipes[path];
    const start = gestures.current.get(path);
    if (start) {
      gestures.current.delete(path);
      const end = gestureEnd(start, storedRecipes.current.get(path) ?? defaultRecipe(), r);
      if (end.persist) persist(path, r);
      else if (end.state) set(withState(sessionRef.current, path, end.state));
    }
    const h = history(path);
    if (!same(h.current(), r)) {
      h.push(r);
      bump();
    }
  }, [history, persist, set]);
  // Leaving: a gesture still open (a typed aspect without a blur) is committed, then stored.
  useEffect(
    () => () => {
      commit();
      void flush();
    },
    [commit, flush],
  );
  // The window closing does not unmount anything: the same is done before it goes, so an edit
  // made in the last 300 ms (or a gesture still open) is not lost.
  useEffect(
    () =>
      onWindowClosing(() => {
        commit();
        return flush();
      }),
    [commit, flush],
  );
  const change = useCallback(
    (recipe: RecipeChange) => {
      update(recipe);
      commit();
    },
    [update, commit],
  );
  const step = useCallback(
    (dir: "undo" | "redo") => {
      commit();
      const path = currentPath();
      if (path === undefined || !loadedRef.current) return;
      const h = history(path);
      const r = dir === "undo" ? h.undo() : h.redo();
      if (!r) return;
      set(withRecipe(sessionRef.current, path, r));
      persist(path, r);
      bump();
    },
    [commit, history, persist, set],
  );
  const undo = useCallback(() => step("undo"), [step]);
  const redo = useCallback(() => step("redo"), [step]);
  const reset = useCallback(() => change(defaultRecipe()), [change]);

  const setIndex = useCallback(
    (i: number) => {
      const s = sessionRef.current;
      if (i < 0 || i >= s.paths.length || i === s.index) return;
      commit(); // a no-op until the stored recipes are in; stepping itself is safe
      set({ ...sessionRef.current, index: i });
    },
    [commit, set],
  );

  // --- current image: size now, neighbours' sizes and previews once the index settles ---
  const index = session.index;
  useEffect(() => {
    const p = sessionRef.current.paths[index];
    if (p !== undefined) void ensureInfo(p);
  }, [index, ensureInfo]);
  const held = useRef(new Map<string, HTMLImageElement>());
  useEffect(() => {
    const timer = window.setTimeout(() => {
      const ps = sessionRef.current.paths;
      const current = ps[index] !== undefined ? previewSrc(ps[index]) : "";
      const wanted = new Set<string>();
      for (const i of prefetchTargets(index, ps.length, 2)) {
        // Reading an online-only file downloads it: only opening it does that.
        if (entriesRef.current.get(ps[i])?.online) continue;
        void ensureInfo(ps[i]);
        wanted.add(previewSrc(ps[i]));
      }
      for (const [url, img] of held.current) {
        if (wanted.has(url)) continue;
        if (url !== current) img.src = ""; // cancels a fetch still in flight; the preview owns the current one
        held.current.delete(url);
      }
      for (const url of wanted) {
        if (held.current.has(url)) continue;
        const img = new Image();
        img.crossOrigin = "anonymous"; // same request mode as GlPreview, so the cached response is reused
        img.src = url;
        held.current.set(url, img);
        // Speculative: a failed prefetch is reported when the image is opened.
        img.decode().catch(() => {});
      }
    }, PREFETCH_SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [index, ensureInfo, previewSrc]);
  useEffect(() => {
    const map = held.current;
    return () => {
      for (const img of map.values()) img.src = "";
      map.clear();
    };
  }, []);

  // --- apply to all marked ---
  const [applying, setApplying] = useState(false);
  const applyToAll = useCallback(async (part: EditPart = "all") => {
    const from = currentPath();
    if (from === undefined || !loadedRef.current) return;
    commit();
    setApplying(true);
    try {
      const all = sessionRef.current.paths;
      const results = await ensureInfos(all);
      const sizes: Record<string, [number, number]> = {};
      all.forEach((p, i) => {
        const info = results[i];
        if (info) sizes[p] = [info.width, info.height];
      });
      const before = sessionRef.current;
      const next = applyToAllPure(before, from, sizes, part);
      // applyToAll keeps the object of a target that already has the mapped recipe.
      const targets = before.paths.filter((p) => next.recipes[p] !== before.recipes[p]);
      targets.forEach((p) => history(p)); // histories start from the old recipes
      set(next);
      for (const p of targets) {
        const h = history(p);
        if (!same(h.current(), next.recipes[p])) h.push(next.recipes[p]);
        persist(p, next.recipes[p]);
      }
      bump();
      const applied = before.paths.filter((p) => p !== from && sizes[p]).length;
      const skipped = before.paths.length - 1 - applied;
      const what = part === "light" ? "Light and color applied" : part === "crop" ? "Crop and rotation applied" : "Applied";
      const text = `${what} to ${applied} ${applied === 1 ? "image" : "images"}`;
      notify.current(skipped > 0 ? `${text} · ${skipped} couldn't be read` : text, skipped > 0);
    } finally {
      setApplying(false);
    }
  }, [commit, ensureInfos, history, persist, set]);

  // --- saving ---
  /**
   * The file at `output` now is the edited image (it replaced `from`, maybe under a new name):
   * start over from it (new size, no recipe, no history).
   */
  const replaced = useRef((_from: string, _output: string) => {});
  replaced.current = (from, output) => {
    const path = output;
    if (from !== output) {
      for (const m of [pending.current, storedRecipes.current, histories.current, gestures.current, infoCalls.current]) m.delete(from);
      failed.current.delete(from);
      const { [from]: _gone, ...rest } = infosRef.current;
      infosRef.current = rest;
      setInfos(rest);
      set(renamePath(sessionRef.current, from, output));
    }
    pending.current.delete(path);
    storedRecipes.current.set(path, defaultRecipe());
    histories.current.delete(path);
    gestures.current.delete(path);
    infoCalls.current.delete(path);
    set(withRecipe(sessionRef.current, path, defaultRecipe()));
    void ensureInfo(path);
    bump();
  };
  const saving = useSaving({ sessionRef, loadedRef, set, persist, flush, notify, changed, replaced, memory });
  const { run, output } = saving;
  /** A format, size or metadata choice made in this editor: unedited images are saved too. */
  const convert = changesOutput(saving.output.current);
  /** An image that could not be read (or shown) cannot be saved either. */
  const unreadable = (p: string | undefined) => p !== undefined && failed.current.has(p);
  const save = useCallback(
    (which: "current" | "all") => {
      if (!loadedRef.current) return;
      commit();
      const s = sessionRef.current;
      if (which === "current" && unreadable(s.paths[s.index])) return;
      // An image that could not be read is left out of Save all (the others are still saved).
      void run(exportItems(s, which, output.current).filter((i) => !failed.current.has(i.path)));
    },
    [commit, run, output],
  );
  /** Enter: save the current image if it has unsaved changes, then go to the next one. */
  const saveNext = useCallback(() => {
    commit();
    const s = sessionRef.current;
    const path = s.paths[s.index];
    if (path !== undefined && loadedRef.current && !unreadable(path) && needsSave(s, path, changesOutput(output.current))) {
      void run(exportItems(s, "current", output.current));
    }
    setIndex(s.index + 1);
  }, [commit, run, output, setIndex]);

  const path = session.paths[session.index];
  const recipe = path !== undefined ? session.recipes[path] : defaultRecipe();
  const h = path !== undefined ? histories.current.get(path) : undefined;
  return {
    loaded,
    editsError,
    retryLoad: load,
    retryImage,
    /** Changes when an image is tried again: the preview loads anew. */
    imageTry,
    session,
    path,
    entry: path !== undefined ? entries.get(path) : undefined,
    info: path !== undefined ? infos[path] : undefined,
    infos,
    loadError: path !== undefined ? loadErrors[path] : undefined,
    saveError: path !== undefined ? saving.saveErrors[path] : undefined,
    wasReset: path !== undefined && resetPaths.has(path),
    recipe,
    canUndo: !!h && (h.canUndo() || h.current() !== recipe),
    canRedo: !!h && h.canRedo() && h.current() === recipe,
    unsaved: session.paths.filter((p) => needsSave(session, p, convert)).length,
    convert,
    previewSrc,
    entries,
    update,
    commit,
    change,
    undo,
    redo,
    reset,
    setIndex,
    fail,
    applyToAll,
    applying,
    save,
    saveNext,
    cancel: saving.cancel,
    progress: saving.progress,
    format: saving.format,
    setFormat: saving.setFormat,
    quality: saving.quality,
    setQuality: saving.setQuality,
    subfolder: saving.subfolder,
    setSubfolder: saving.setSubfolder,
    revertSubfolder: saving.revertSubfolder,
    commitSubfolder: saving.commitSubfolder,
    replace: saving.replace,
    setReplace: saving.setReplace,
    maxEdge: saving.maxEdge,
    setMaxEdge: saving.setMaxEdge,
    metadata: saving.metadata,
    setMetadata: saving.setMetadata,
    flush,
  };
}

export type EditSession = ReturnType<typeof useEditSession>;
