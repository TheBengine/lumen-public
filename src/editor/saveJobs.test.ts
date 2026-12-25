import { describe, expect, test } from "vitest";
import type { ExportFinished, ExportItem, ExportProgress } from "../lib/types";
import { defaultRecipe } from "./recipe";
import { CANCELLED_MESSAGE, createSaveJobs, type ItemResult, type SaveApi } from "./saveJobs";

/** A fake backend: records started jobs; the test pushes their events. */
function fakeApi() {
  const progress = new Set<(e: ExportProgress) => void>();
  const finished = new Set<(e: ExportFinished) => void>();
  const started: ExportItem[][] = [];
  const cancelled: number[] = [];
  const io: SaveApi = {
    exportEdits: async (items) => {
      started.push(items);
      return started.length;
    },
    cancelExport: async (job) => {
      cancelled.push(job);
      return null;
    },
    onExportProgress: async (cb) => {
      progress.add(cb);
      return () => progress.delete(cb);
    },
    onExportFinished: async (cb) => {
      finished.add(cb);
      return () => finished.delete(cb);
    },
  };
  return {
    io,
    started,
    cancelled,
    emit: (e: ExportProgress) => progress.forEach((cb) => cb(e)),
    finish: (e: ExportFinished) => finished.forEach((cb) => cb(e)),
  };
}

const recipe = { ...defaultRecipe(), brightness: 0.3 };
const item = (path: string): ExportItem => ({ path, recipe });
const tick = () => new Promise((r) => setTimeout(r, 0));

function opts(log: string[] = []) {
  return {
    prepare: async () => "Redigeret",
    notify: (text: string) => void log.push(text),
    changed: () => void log.push("changed"),
  };
}

describe("app-level save jobs", () => {
  test("an editor opened while a job runs sees its items in flight and gets their outcomes", async () => {
    const api = fakeApi();
    const jobs = createSaveJobs(api.io);
    const log: string[] = [];
    // The first editor starts saving a and b, then closes.
    const first: ItemResult[] = [];
    const leave = jobs.subscribe({ item: (r) => first.push(r), progress: () => {} });
    await jobs.run([item("a"), item("b")], opts(log));
    leave();
    expect(jobs.isInFlight("a") && jobs.isInFlight("b")).toBe(true);

    // A new editor opens and sees the running job's progress.
    const second: ItemResult[] = [];
    const seen: Array<{ done: number; total: number } | null> = [];
    jobs.subscribe({ item: (r) => second.push(r), progress: (p) => seen.push(p) });
    expect(seen[seen.length - 1]).toEqual({ done: 0, total: 2 });

    // Save all from the new editor leaves the in-flight images out (no "(2)" duplicates).
    await jobs.run([item("a"), item("b"), item("c")], opts());
    expect(api.started.map((j) => j.map((i) => i.path))).toEqual([["a", "b"], ["c"]]);

    api.emit({ job: 1, path: "a", done: 1, total: 2, outcome: { output: "o", lossless: false, reencoded: false, replaced: false } });
    api.emit({ job: 1, path: "b", done: 2, total: 2, error: { kind: "Io", message: "locked" } });
    expect(first).toEqual([]);
    expect(second.map((r) => [r.path, !!r.outcome, r.errorText])).toEqual([
      ["a", true, undefined],
      ["b", false, "Couldn't save b: locked"],
    ]);
    expect(second[0].sent).toBe(recipe);
    expect(jobs.saved("a")).toEqual({ recipe, state: "saved" });
    expect(jobs.saved("b")).toBeUndefined();
    // Done items can be saved again while the job is still open.
    expect(jobs.isInFlight("a")).toBe(false);
    expect(jobs.isInFlight("c")).toBe(true);

    api.finish({ job: 1, cancelled: false });
    expect(log).toEqual(["Saved 1 image to Redigeret · 1 failed: Couldn't save b: locked", "changed"]);
    expect(seen[seen.length - 1]).toEqual({ done: 0, total: 1 }); // job 2 (c) still running
  });

  test("a finished job does not release an image a newer job is saving", async () => {
    const api = fakeApi();
    const jobs = createSaveJobs(api.io);
    await jobs.run([item("a")], opts());
    api.emit({ job: 1, path: "a", done: 1, total: 1, outcome: { output: "o", lossless: false, reencoded: true, replaced: false } });
    await jobs.run([item("a")], opts());
    api.finish({ job: 1, cancelled: false });
    expect(jobs.isInFlight("a")).toBe(true);
    expect(jobs.saved("a")?.state).toBe("reencoded");
    api.finish({ job: 2, cancelled: false });
    expect(jobs.isInFlight("a")).toBe(false);
    expect(jobs.progress()).toBeNull();
  });

  test("cancel reaches every running job; a refused start releases its items", async () => {
    const api = fakeApi();
    const jobs = createSaveJobs(api.io);
    await jobs.run([item("a")], opts());
    await jobs.run([item("b")], opts());
    jobs.cancel(() => {});
    await tick();
    expect(api.cancelled).toEqual([1, 2]);
    const log: string[] = [];
    await jobs.run([item("c")], { ...opts(log), prepare: async () => null });
    expect(jobs.isInFlight("c")).toBe(false);
    expect(api.started.length).toBe(2);
  });

  test("Cancel while a job is still being prepared stops it before it starts", async () => {
    const api = fakeApi();
    const jobs = createSaveJobs(api.io);
    const log: string[] = [];
    let release!: (v: string) => void;
    const running = jobs.run([item("a"), item("b")], { ...opts(log), prepare: () => new Promise<string>((r) => (release = r)) });
    expect(jobs.progress()).toEqual({ done: 0, total: 2 });
    jobs.cancel(() => {});
    release("Redigeret");
    await running;
    expect(api.started).toEqual([]);
    expect(log).toEqual([CANCELLED_MESSAGE]);
    expect(jobs.progress()).toBeNull();
    expect(jobs.isInFlight("a")).toBe(false);
  });

  test("Cancel while exportEdits is starting cancels the job once it has an id", async () => {
    const api = fakeApi();
    let started!: () => void;
    const gate = new Promise<void>((r) => (started = r));
    const io: SaveApi = {
      ...api.io,
      exportEdits: async (items) => {
        await gate;
        return api.io.exportEdits(items);
      },
    };
    const jobs = createSaveJobs(io);
    const running = jobs.run([item("a")], opts());
    await tick();
    jobs.cancel(() => {});
    expect(api.cancelled).toEqual([]);
    started();
    await running;
    expect(api.started.length).toBe(1);
    expect(api.cancelled).toEqual([1]);
  });
});
