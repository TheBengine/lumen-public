import { describe, expect, it } from "vitest";
import { blankItems, contextItems, type ContextHandlers } from "./ContextMenu";
import { moveMenuItems } from "./MoveMenu";
import { folderNameProblem } from "./NewFolderDialog";
import { wholeGroupsTicked } from "../library/DuplicatesDialog";

const noop = () => {};
const handlers = (over: Partial<ContextHandlers> = {}): ContextHandlers => ({
  onAction: noop,
  onReveal: noop,
  onCopyPath: noop,
  onOpenWith: noop,
  onProperties: noop,
  onTarget: noop,
  onChoose: noop,
  onQuickFolders: noop,
  ...over,
});
const labels = (items: { label: string }[]) => items.map((i) => i.label);

describe("context menu", () => {
  it("a file gets Open with, ratings, tags and rename many", () => {
    const l = labels(contextItems({ count: 1, folders: 0, allRejected: false, recent: [] }, handlers({ onOpen: noop })));
    expect(l).toEqual([
      "Open",
      "Open with…",
      "Copy path",
      "Copy as path",
      "Rating",
      "Reject",
      "Tags…",
      "Move to",
      "Copy to",
      "Cut",
      "Copy",
      "Rename",
      "Rename many…",
      "Move to Recycle Bin",
      "Delete permanently…",
      "Show in Explorer",
      "Properties",
    ]);
  });

  it("a folder gets Open and Paste into folder, no ratings or tags", () => {
    const l = labels(contextItems({ count: 1, folders: 1, allRejected: false, recent: [] }, handlers({ onOpen: noop, onPasteInto: noop })));
    expect(l).toContain("Paste into folder");
    expect(l).toContain("Rename");
    expect(l).toContain("Properties");
    for (const no of ["Rating", "Tags…", "Rename many…", "Open with…"]) expect(l).not.toContain(no);
  });

  it("copy path and copy as path pass whether to quote", () => {
    const got: boolean[] = [];
    const items = contextItems({ count: 2, folders: 0, allRejected: false, recent: [] }, handlers({ onCopyPath: (q) => got.push(q) }));
    items.find((i) => i.label === "Copy paths")?.onSelect?.();
    items.find((i) => i.label === "Copy as path")?.onSelect?.();
    expect(got).toEqual([false, true]);
    expect(labels(items)).not.toContain("Open with…");
  });

  it("Move to offers a new folder; Copy to does not", () => {
    const h = { ...handlers(), onNewFolder: noop };
    expect(labels(moveMenuItems("move", ["D:\\A"], h))).toEqual(["A", "New folder…", "Choose folder…", "Quick folders…"]);
    expect(labels(moveMenuItems("copy", ["D:\\A"], h))).toEqual(["A", "Choose folder…", "Quick folders…"]);
  });

  it("empty grid space offers what Explorer does", () => {
    const h = { onPaste: noop, onNewFolder: noop, onToggleHidden: noop, onRefresh: noop, onProperties: noop };
    expect(labels(blankItems(true, h))).toEqual(["Paste", "New folder", "Hide hidden files", "Refresh", "Properties"]);
  });
});

describe("new folder names", () => {
  it("refuses characters and endings Windows does not allow", () => {
    expect(folderNameProblem("Ferie 2024")).toBeNull();
    expect(folderNameProblem("")).toBeNull();
    expect(folderNameProblem("a:b")).not.toBeNull();
    expect(folderNameProblem("a?")).not.toBeNull();
    expect(folderNameProblem("trip.")).not.toBeNull();
  });
});

describe("duplicate finder warning", () => {
  it("counts groups whose every copy is ticked", () => {
    const groups = [{ files: [{ path: "a" }, { path: "b" }] }, { files: [{ path: "c" }, { path: "d" }] }];
    expect(wholeGroupsTicked(groups, new Set(["b", "d"]))).toBe(0);
    expect(wholeGroupsTicked(groups, new Set(["a", "b", "d"]))).toBe(1);
  });
});
