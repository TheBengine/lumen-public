// Export jobs at app level: they outlive the editor that started them, so an editor opened while a
// job runs sees which images are still being saved, gets their outcomes, and leaves them out of a
// new job (no "(2)" duplicates).
import { cancelExport, exportEdits, onExportFinished, onExportProgress } from "../lib/api";
import { errorText } from "../app/messages";
import type { ExportFinished, ExportItem, ExportOutcome, ExportProgress, MediaError } from "../lib/types";
import { createJobRouter } from "./exportEvents";
import type { Recipe } from "./recipe";
import { DISK_FULL_MESSAGE, itemErrorText, jobSummary, type JobResult, type SavedOutcome } from "./session";

type Unlisten = () => void;

export interface SaveApi {
  exportEdits(items: ExportItem[]): Promise<number>;
  cancelExport(job: number): Promise<unknown>;
  onExportProgress(cb: (e: ExportProgress) => void): Promise<Unlisten>;
  onExportFinished(cb: (e: ExportFinished) => void): Promise<Unlisten>;
}

/** One finished item, as an editor needs it. */
export interface ItemResult {
  path: string;
  /** The recipe that was sent. */
  sent: Recipe;
  outcome?: ExportOutcome;
  error?: MediaError;
  /** The error as a message ("Couldn't save a.jpg: …"). */
  errorText?: string;
}

export interface SaveListener {
  item(r: ItemResult): void;
  progress(p: { done: number; total: number } | null): void;
}

export interface RunOptions {
  /** Readies the job (stores the subfolder and pending recipes); the subfolder, or null to stop. */
  prepare(): Promise<string | null>;
  notify(text: string, error?: boolean): void;
  /** After the job finished (the grid's edited dots may have changed). */
  changed(): void;
}

export const CANCELLED_MESSAGE = "Saving cancelled";

const fileName = (p: string) => p.slice(Math.max(p.lastIndexOf("\\"), p.lastIndexOf("/")) + 1);

export function createSaveJobs(io: SaveApi) {
  /** Path -> the job (its key) saving it now. */
  const inFlight = new Map<string, object>();
  /** `cancelRequested`: Cancel came while the job was still being prepared (no id yet). */
  const jobs = new Map<object, { job: number | null; done: number; total: number; cancelRequested: boolean }>();
  const saved = new Map<string, SavedOutcome>();
  /**
   * A save asked for while the image was already being saved (Save all is running and one of its
   * images is changed and saved again): it starts as soon as the running save of that image is
   * done, instead of being dropped without a word and leaving the older edit in the file.
   */
  const waiting = new Map<string, { item: ExportItem; opts: RunOptions }>();
  const listeners = new Set<SaveListener>();

  const progress = () => {
    let done = 0;
    let total = 0;
    for (const j of jobs.values()) {
      done += j.done;
      total += j.total;
    }
    return total > 0 ? { done, total } : null;
  };
  const showProgress = () => {
    const p = progress();
    listeners.forEach((l) => l.progress(p));
  };

  /** Starts one export job; items already being saved (by any editor) wait for that save to end. */
  async function run(wanted: ExportItem[], opts: RunOptions): Promise<void> {
    const items = wanted.filter((i) => !inFlight.has(i.path));
    for (const i of wanted) if (inFlight.has(i.path)) waiting.set(i.path, { item: i, opts });
    if (items.length === 0) return;
    const key = {};
    items.forEach((i) => inFlight.set(i.path, key));
    const sent = new Map(items.map((i) => [i.path, i.recipe]));
    const sentItems = new Map(items.map((i) => [i.path, JSON.stringify(i)]));
    const release = (p: string) => {
      if (inFlight.get(p) === key) inFlight.delete(p);
    };
    const entry = { job: null as number | null, done: 0, total: items.length, cancelRequested: false };
    jobs.set(key, entry);
    showProgress();
    const result: JobResult = { saved: 0, failures: [], diskFull: false, cancelled: false, subfolder: "", replaced: 0 };
    const unlisten: Unlisten[] = [];
    const cleanup = () => {
      unlisten.forEach((u) => u());
      sent.forEach((_, p) => {
        release(p);
        // Saving stopped (cancelled, or it never started): nothing waits for these any more.
        if (!inFlight.has(p)) waiting.delete(p);
      });
      jobs.delete(key);
      showProgress();
    };

    const onProgress = (e: ExportProgress) => {
      entry.done = e.done;
      const recipe = sent.get(e.path);
      if (recipe === undefined) return;
      release(e.path); // done: a new job may save it again
      const r: ItemResult = { path: e.path, sent: recipe };
      if (e.outcome) {
        result.saved++;
        r.outcome = e.outcome;
        if (e.outcome.edgeMoved) result.edgeMoved = Math.max(result.edgeMoved ?? 0, e.outcome.edgeMoved);
        if (e.outcome.depthReduced) result.depthReduced = (result.depthReduced ?? 0) + 1;
        if (e.outcome.replaced) {
          // The file now is the edited image: there is no saved copy of a recipe to remember.
          result.replaced = (result.replaced ?? 0) + 1;
          saved.delete(e.path);
        } else saved.set(e.path, { recipe, state: e.outcome.reencoded ? "reencoded" : "saved" });
      } else if (e.error) {
        r.error = e.error;
        r.errorText = itemErrorText(e.error, `save ${fileName(e.path)}`);
        if (e.error.kind === "DiskFull") {
          result.diskFull = true;
          opts.notify(DISK_FULL_MESSAGE, true);
        }
        result.failures.push(r.errorText);
      }
      listeners.forEach((l) => l.item(r));
      showProgress();
      // The image was saved again meanwhile with something else in it: that save starts now.
      const again = waiting.get(e.path);
      if (again) {
        waiting.delete(e.path);
        if (JSON.stringify(again.item) !== sentItems.get(e.path)) void run([again.item], again.opts);
      }
    };
    const router = createJobRouter((ev) => {
      if (ev.type === "progress") return onProgress(ev.e);
      result.cancelled = ev.e.cancelled;
      cleanup();
      const { text, error } = jobSummary(result);
      opts.notify(text, error);
      opts.changed();
    });

    try {
      const subfolder = await opts.prepare();
      if (subfolder === null) return cleanup(); // already reported
      if (entry.cancelRequested) {
        cleanup();
        opts.notify(CANCELLED_MESSAGE);
        return;
      }
      result.subfolder = subfolder;
      // Subscribe before starting: events can arrive before exportEdits resolves.
      unlisten.push(await io.onExportProgress((e) => router.push({ type: "progress", e })));
      unlisten.push(await io.onExportFinished((e) => router.push({ type: "finished", e })));
      const job = await io.exportEdits(items);
      entry.job = job;
      router.setJob(job);
      // Cancel came while the job was starting: stop it now (its Finished reports the rest).
      if (entry.cancelRequested) {
        io.cancelExport(job).catch((e: unknown) => {
          console.error("cancel_export failed", e);
          opts.notify(errorText(e, "cancel saving"), true);
        });
      }
    } catch (e) {
      cleanup();
      console.error("export_edits failed", e);
      opts.notify(errorText(e, "start saving"), true);
    }
  }

  return {
    run,
    /** Cancels every running job (their unstarted items); a job still starting is cancelled as it starts. */
    cancel(notify: (text: string, error?: boolean) => void) {
      for (const j of jobs.values()) {
        if (j.job === null) {
          j.cancelRequested = true;
          continue;
        }
        io.cancelExport(j.job).catch((e: unknown) => {
          console.error("cancel_export failed", e);
          notify(errorText(e, "cancel saving"), true);
        });
      }
    },
    isInFlight: (path: string) => inFlight.has(path),
    /** The last successful save of `path` in this app session. */
    saved: (path: string) => saved.get(path),
    progress,
    /** Subscribes an editor; it gets the current progress at once. */
    subscribe(l: SaveListener): Unlisten {
      listeners.add(l);
      l.progress(progress());
      return () => listeners.delete(l);
    },
  };
}

export type SaveJobs = ReturnType<typeof createSaveJobs>;

/** The app's export jobs. */
export const saveJobs = createSaveJobs({ exportEdits, cancelExport, onExportProgress, onExportFinished });
