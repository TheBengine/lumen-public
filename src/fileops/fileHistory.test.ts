import { describe, expect, it } from "vitest";
import { historyActions, historyTime } from "./FileHistory";

const row = (undone: boolean) => ({ label: "x", atMs: 1, items: 1, undone });

describe("file history", () => {
  it("puts Undo on what Ctrl+Z undoes and Redo on what Ctrl+Y repeats", () => {
    expect(historyActions([row(false), row(false)])).toEqual({ undo: 0, redo: -1 });
    expect(historyActions([row(true), row(true), row(false)])).toEqual({ undo: 2, redo: 1 });
    expect(historyActions([row(true)])).toEqual({ undo: -1, redo: 0 });
    expect(historyActions([])).toEqual({ undo: -1, redo: -1 });
  });
  it("says Today for today's batches", () => {
    const now = new Date(2026, 10, 26, 15, 0).getTime();
    expect(historyTime(new Date(2026, 10, 26, 14, 5).getTime(), now)).toMatch(/^Today /);
    expect(historyTime(new Date(2026, 10, 12, 9, 30).getTime(), now)).not.toMatch(/^Today/);
  });
});
