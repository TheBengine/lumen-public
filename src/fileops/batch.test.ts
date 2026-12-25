import { describe, expect, it } from "vitest";
import type { ConflictPolicy, FileResult, TransferOutcome } from "../lib/types";
import { folderName, movedPairs, runBatch, summarize, toastText, undoText, undoToast, type BatchApi, type Conflict } from "./batch";

/** What Rust returns for `results`: journaled when something was placed (unless told otherwise). */
const outcome = (results: FileResult[], extra: Partial<TransferOutcome> = {}): TransferOutcome => ({
  results,
  folders: [],
  partial: [],
  journaled: results.some((r) => r.status === "done"),
  ...extra,
});

const T = "D:\\Pics\\Ferie";
const name = (p: string) => p.slice(p.lastIndexOf("\\") + 1);
const placed = (p: string, suffix = "") => `${T}\\${name(p).replace(".", `${suffix}.`)}`;

/** A fake backend: files in `existing` conflict under "ask"; records every call. */
function fakeApi(existing: string[]) {
  const calls: { fn: string; paths: string[] | undefined; policy: ConflictPolicy }[] = [];
  const apply = (paths: string[], policy: ConflictPolicy): FileResult[] =>
    paths.map((from) => {
      if (!existing.includes(from)) return { status: "done", from, to: placed(from) };
      switch (policy) {
        case "ask":
          return { status: "conflict", from, existing: placed(from) };
        case "skip":
          return { status: "skipped", from };
        case "keepBoth":
          return { status: "done", from, to: placed(from, " (2)") };
        case "replace":
        case "replaceIfNewer":
        case "replaceIfLarger":
          return { status: "done", from, to: placed(from) };
        case "skipIdentical":
          return { status: "skipped", from };
      }
    });
  const clipboard = ["C:\\a.jpg", "C:\\b.jpg", "C:\\c.jpg"];
  const api: BatchApi = {
    moveFiles: async (paths, _t, policy) => (calls.push({ fn: "move", paths, policy }), outcome(apply(paths, policy))),
    copyFiles: async (paths, _t, policy) => (calls.push({ fn: "copy", paths, policy }), outcome(apply(paths, policy))),
    clipboardPaste: async (_t, policy, only) => (
      calls.push({ fn: "paste", paths: only, policy }), outcome(apply(only ?? clipboard, policy))
    ),
  };
  return { api, calls };
}

const files = ["C:\\a.jpg", "C:\\b.jpg", "C:\\c.jpg", "C:\\d.jpg"];

describe("runBatch", () => {
  it("runs once with ask and makes no second call without conflicts", async () => {
    const { api, calls } = fakeApi([]);
    let asked = 0;
    const out = await runBatch("move", files, T, async () => (asked++, { policy: "skip", forAll: false }), api);
    expect(asked).toBe(0);
    expect(calls).toEqual([{ fn: "move", paths: files, policy: "ask" }]);
    expect(out.results.every((r) => r.status === "done")).toBe(true);
    expect(out.batches).toBe(1);
  });

  it("asks once, applies a forAll policy to the remaining conflicts", async () => {
    const { api, calls } = fakeApi(["C:\\b.jpg", "C:\\c.jpg", "C:\\d.jpg"]);
    const asked: [string, number][] = [];
    const out = await runBatch(
      "copy",
      files,
      T,
      async (c, remaining) => (asked.push([c.from, remaining]), { policy: "keepBoth", forAll: true }),
      api,
    );
    expect(asked).toEqual([["C:\\b.jpg", 2]]);
    expect(calls).toEqual([
      { fn: "copy", paths: files, policy: "ask" },
      { fn: "copy", paths: ["C:\\b.jpg", "C:\\c.jpg", "C:\\d.jpg"], policy: "keepBoth" },
    ]);
    // Results keep the original order, conflicts replaced by their re-run result.
    expect(out.results.map((r) => (r.status === "done" ? r.to : r.status))).toEqual([
      `${T}\\a.jpg`,
      `${T}\\b (2).jpg`,
      `${T}\\c (2).jpg`,
      `${T}\\d (2).jpg`,
    ]);
    expect(out.batches).toBe(2);
  });

  it("asks per conflict when forAll is false and groups the re-runs by policy", async () => {
    const { api, calls } = fakeApi(["C:\\a.jpg", "C:\\b.jpg", "C:\\c.jpg"]);
    const choices: ConflictPolicy[] = ["skip", "replace", "skip"];
    const asked: [string, number][] = [];
    const out = await runBatch(
      "move",
      files,
      T,
      async (c: Conflict, remaining) => {
        asked.push([c.from, remaining]);
        return { policy: choices[asked.length - 1] as "skip", forAll: false };
      },
      api,
    );
    expect(asked).toEqual([
      ["C:\\a.jpg", 2],
      ["C:\\b.jpg", 1],
      ["C:\\c.jpg", 0],
    ]);
    expect(calls.slice(1)).toEqual([
      { fn: "move", paths: ["C:\\a.jpg", "C:\\c.jpg"], policy: "skip" },
      { fn: "move", paths: ["C:\\b.jpg"], policy: "replace" },
    ]);
    expect(out.results.map((r) => r.status)).toEqual(["skipped", "done", "skipped", "done"]);
    expect(out.batches).toBe(2); // the skip run placed nothing, so it journals nothing
  });

  it("re-runs paste conflicts with only the conflicting clipboard files", async () => {
    const { api, calls } = fakeApi(["C:\\b.jpg"]);
    const out = await runBatch("paste", [], T, async () => ({ policy: "keepBoth", forAll: false }), api);
    expect(calls).toEqual([
      { fn: "paste", paths: undefined, policy: "ask" },
      { fn: "paste", paths: ["C:\\b.jpg"], policy: "keepBoth" },
    ]);
    expect(out.results.map((r) => r.status)).toEqual(["done", "done", "done"]);
  });

  it("turns a failed re-run into per-file failures and keeps the first pass", async () => {
    const { api } = fakeApi(["C:\\b.jpg"]);
    api.moveFiles = async (paths, _t, policy) => {
      if (policy !== "ask") throw { kind: "NotFound", message: "target gone" };
      return outcome(
        paths.map((from): FileResult =>
          from === "C:\\b.jpg" ? { status: "conflict", from, existing: placed(from) } : { status: "done", from, to: placed(from) },
        ),
      );
    };
    const out = await runBatch("move", ["C:\\a.jpg", "C:\\b.jpg"], T, async () => ({ policy: "replace", forAll: true }), api);
    expect(out.results[0].status).toBe("done");
    expect(out.results[1]).toEqual({ status: "failed", from: "C:\\b.jpg", error: { kind: "NotFound", message: "target gone" } });
  });

  it("propagates a failure of the first pass (nothing was touched)", async () => {
    const { api } = fakeApi([]);
    api.copyFiles = async () => {
      throw { kind: "AccessDenied", message: "x" };
    };
    await expect(runBatch("copy", files, T, async () => ({ policy: "skip", forAll: true }), api)).rejects.toEqual({
      kind: "AccessDenied",
      message: "x",
    });
  });
});

describe("summary text", () => {
  const done = (n: number): FileResult[] =>
    Array.from({ length: n }, (_, i) => ({ status: "done", from: `C:\\${i}.jpg`, to: `${T}\\${i}.jpg` }));

  it("names the verb, count and target folder", () => {
    expect(toastText(summarize("move", done(12), T))).toBe("Moved 12 files to Ferie");
    expect(toastText(summarize("copy", done(1), T))).toBe("Copied 1 file to Ferie");
    expect(toastText(summarize("paste", done(2), T))).toBe("Pasted 2 files into Ferie");
  });

  it("adds skipped and failed counts with the first failure's reason", () => {
    const results: FileResult[] = [
      ...done(9),
      { status: "skipped", from: "C:\\s.jpg" },
      { status: "failed", from: "C:\\x\\IMG_1.jpg", error: { kind: "InUse", message: "os error 32" } },
      { status: "failed", from: "C:\\y.jpg", error: { kind: "NotFound", message: "gone" } },
      { status: "failed", from: "C:\\z.jpg", error: { kind: "DiskFull" } },
    ];
    const s = summarize("move", results, T);
    expect(s.text).toBe("Moved 9 files to Ferie · 1 skipped");
    expect(s.failure).toBe("3 failed (IMG_1.jpg: in use by another program)");
    expect(s.done).toBe(9);
    expect(toastText(s)).toBe("Moved 9 files to Ferie · 1 skipped · 3 failed (IMG_1.jpg: in use by another program)");
  });

  it("says so when nothing was placed", () => {
    expect(toastText(summarize("copy", [{ status: "skipped", from: "C:\\a.jpg" }, { status: "skipped", from: "C:\\b.jpg" }], T))).toBe(
      "No files copied · 2 skipped",
    );
    const failed = summarize("move", [{ status: "failed", from: "C:\\a.jpg", error: { kind: "AccessDenied", message: "no" } }], T);
    expect(toastText(failed)).toBe("No files moved · 1 failed (a.jpg: access denied)");
    expect(failed.done).toBe(0);
  });

  it("uses the backend message for other errors", () => {
    const s = summarize("copy", [{ status: "failed", from: "C:\\a.jpg", error: { kind: "Io", message: "the device is not ready" } }], T);
    expect(s.failure).toBe("1 failed (a.jpg: the device is not ready)");
  });

  it("undo and redo reports", () => {
    expect(undoText("Undid", "Moved 12 files to Ferie", [])).toBe("Undid: Moved 12 files to Ferie");
    expect(
      undoText("Redid", "Moved 3 files to Ferie", [
        { path: "D:\\Pics\\Ferie\\a.jpg", reason: "it was changed since" },
        { path: "D:\\Pics\\Ferie\\b.jpg", reason: "gone" },
      ]),
    ).toBe("Redid: Moved 3 files to Ferie · 2 skipped (a.jpg: it was changed since)");
  });
});

describe("helpers", () => {
  it("folderName", () => {
    expect(folderName("D:\\Pics\\Ferie")).toBe("Ferie");
    expect(folderName("D:\\Pics\\Ferie\\")).toBe("Ferie");
    expect(folderName("D:\\")).toBe("D:\\");
    expect(folderName("\\\\nas\\share")).toBe("share");
  });
  it("movedPairs takes the done results", () => {
    expect(
      movedPairs([
        { status: "done", from: "a", to: "b" },
        { status: "skipped", from: "c" },
      ]),
    ).toEqual([["a", "b"]]);
  });
});

describe("round 2: big merges and cancelled files", () => {
  it("merges thousands of re-run conflicts by path, case-insensitively", async () => {
    const many = Array.from({ length: 3000 }, (_, i) => `C:/in/IMG_${i}.jpg`);
    const api: BatchApi = {
      moveFiles: async () => outcome([]),
      copyFiles: async (paths, _t, policy) =>
        outcome(
          paths.map((from): FileResult =>
            policy === "ask"
              ? { status: "conflict", from, existing: `D:/out/${from.slice(6)}` }
              : { status: "done", from: from.toUpperCase(), to: `D:/out/${from.slice(6)}` },
          ),
        ),
      clipboardPaste: async () => outcome([]),
    };
    const started = performance.now();
    const out = await runBatch("copy", many, "D:/out", async () => ({ policy: "replace", forAll: true }), api);
    expect(performance.now() - started).toBeLessThan(1000);
    expect(out.results).toHaveLength(3000);
    expect(out.results.every((r) => r.status === "done")).toBe(true);
    expect(out.batches).toBe(1);
  });

  it("says how many were cancelled, apart from the skipped ones", () => {
    const s = summarize(
      "copy",
      [
        { status: "done", from: "a", to: "D:/F/a" },
        { status: "skipped", from: "b" },
        { status: "skipped", from: "c", reason: "cancelled" },
        { status: "skipped", from: "d", reason: "cancelled" },
      ],
      "D:/F",
    );
    expect(s.text).toBe("Copied 1 file to F · 1 skipped · 2 cancelled");
  });
});

describe("folders, merges stopped half way and what Rust journaled", () => {
  const trip = "C:\\Trip";
  const failed: FileResult = { status: "failed", from: trip, error: { kind: "Io", message: "1 of 100 items could not go in" } };

  it("counts the batches Rust journaled, not the done results", async () => {
    // A merge that failed half way: nothing is done, but 99 files moved and are journaled.
    const api: BatchApi = {
      moveFiles: async () => outcome([failed], { folders: [trip], partial: [trip], journaled: true }),
      copyFiles: async () => outcome([]),
      clipboardPaste: async () => outcome([]),
    };
    const out = await runBatch("move", [trip], "D:\\Backup", async () => ({ policy: "skip", forAll: true }), api);
    expect(out.batches).toBe(1);
    expect(out.partial).toEqual([trip]);
    const s = summarize("move", out.results, "D:\\Backup", out);
    expect(toastText(s)).toBe("Moved part of Trip to Backup · 1 failed (Trip: 1 of 100 items could not go in)");
    expect(s.partial).toBe(1);

    // A call that placed something but journaled nothing is not counted.
    api.moveFiles = async () => outcome([{ status: "done", from: "a", to: "b" }], { journaled: false });
    expect((await runBatch("move", ["a"], "D:\\Backup", async () => ({ policy: "skip", forAll: true }), api)).batches).toBe(0);
  });

  it("names folders as folders", () => {
    const done = (from: string): FileResult => ({ status: "done", from, to: `D:\\Backup\\${from.slice(3)}` });
    expect(summarize("move", [done(trip)], "D:\\Backup", { folders: [trip] }).head).toBe("Moved 1 folder to Backup");
    expect(summarize("copy", [done(trip), done("C:\\a.jpg")], "D:\\Backup", { folders: [trip] }).head).toBe("Copied 2 items to Backup");
    expect(summarize("move", [{ status: "skipped", from: trip, reason: "cancelled" }], "D:\\Backup", { folders: [trip] }).text).toBe(
      "No folders moved · 1 cancelled",
    );
    expect(
      toastText(summarize("move", [done("C:\\a.jpg"), { status: "skipped", from: trip, reason: "cancelled" }], "D:\\Backup", { folders: [trip], partial: [trip] })),
    ).toBe("Moved 1 file and part of Trip to Backup · 1 cancelled");
  });

  it("an undo that undid nothing says so", () => {
    const why = [{ path: "C:\\a.jpg", reason: "it was deleted permanently and cannot be restored" }];
    expect(undoToast("Undid", "Deleted 1 file permanently", why, 0)).toEqual({
      text: "Not undone: Deleted 1 file permanently",
      failure: "a.jpg: it was deleted permanently and cannot be restored",
    });
    expect(undoToast("Redid", "Moved 2 files to F", [...why, ...why], 0).failure).toBe(
      "a.jpg: it was deleted permanently and cannot be restored (and 1 more)",
    );
    expect(undoToast("Undid", "Moved 3 files to F", why, 2)).toEqual({
      text: "Undid: Moved 3 files to F · 1 skipped (a.jpg: it was deleted permanently and cannot be restored)",
      failure: null,
    });
  });
});
