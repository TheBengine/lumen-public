import { describe, expect, test } from "vitest";
import { dragStarted, dropEffect, dropHitAt, dropTargetAt, DRAG_THRESHOLD_PX, type DropRect } from "./dragTargets";

const rect = (path: string, left: number, top: number, w = 100, h = 100): DropRect => ({
  path,
  left,
  top,
  right: left + w,
  bottom: top + h,
});

describe("dropTargetAt", () => {
  const rects = [rect("C:\\Fotos\\Ferie", 0, 0), rect("C:\\Fotos", 200, 0, 60, 20), rect("C:\\", 300, 0, 40, 20)];

  test("finds folder tiles and breadcrumb segments", () => {
    expect(dropTargetAt(50, 50, rects, "C:\\Fotos\\Inbox")).toBe("C:\\Fotos\\Ferie");
    expect(dropTargetAt(210, 10, rects, "C:\\Fotos\\Inbox")).toBe("C:\\Fotos");
    expect(dropTargetAt(320, 10, rects, "C:\\Fotos\\Inbox")).toBe("C:\\");
  });

  test("nothing under the pointer gives null", () => {
    expect(dropTargetAt(150, 50, rects, "C:\\Fotos\\Inbox")).toBeNull();
  });

  test("ignores the dragged tiles' own folder (case-insensitive)", () => {
    expect(dropTargetAt(210, 10, rects, "c:\\fotos")).toBeNull();
    expect(dropTargetAt(210, 10, rects, "C:\\Fotos\\")).toBeNull();
  });

  test("never offers a dragged folder as its own target", () => {
    // Folder tile Ferie dragged a few pixels and released over itself: no target, no move.
    expect(dropTargetAt(50, 50, rects, ["C:\\Fotos", "C:\\Fotos\\Ferie"])).toBeNull();
    expect(dropTargetAt(50, 50, rects, ["C:\\Fotos", "c:\\fotos\\ferie\\"])).toBeNull();
    // Another folder still takes them.
    expect(dropTargetAt(210, 10, rects, ["C:\\Fotos\\Inbox", "C:\\Fotos\\Ferie"])).toBe("C:\\Fotos");
    // An empty source (no open folder) excludes nothing.
    expect(dropTargetAt(50, 50, rects, [""])).toBe("C:\\Fotos\\Ferie");
  });

  test("of targets inside each other the smallest is meant", () => {
    // A pane that takes drops as a whole, with a folder tile in it.
    const nested = [rect("D:\\Other", 0, 0, 600, 400), rect("D:\\Other\\Sub", 20, 20), rect("C:\\Fotos", 700, 0, 60, 20)];
    expect(dropTargetAt(50, 50, nested, "C:\\Fotos")).toBe("D:\\Other\\Sub");
    expect(dropTargetAt(300, 300, nested, "C:\\Fotos")).toBe("D:\\Other");
    // The order in the document does not matter.
    expect(dropTargetAt(50, 50, [...nested].reverse(), "C:\\Fotos")).toBe("D:\\Other\\Sub");
    // The pane the files come from is no target, but a folder in it is.
    expect(dropTargetAt(300, 300, nested, "D:\\Other")).toBeNull();
    expect(dropTargetAt(50, 50, nested, "D:\\Other")).toBe("D:\\Other\\Sub");
    // A dragged folder dropped on itself: nothing, not the pane behind it.
    expect(dropTargetAt(50, 50, nested, ["C:\\Fotos", "D:\\Other\\Sub"])).toBeNull();
    expect(dropHitAt(300, 300, [{ ...nested[0], self: true }], "")?.self).toBe(true);
  });

  test("edges count as inside", () => {
    expect(dropTargetAt(100, 100, rects, "D:\\")).toBe("C:\\Fotos\\Ferie");
  });
});

describe("dragStarted", () => {
  test(`starts only after ${DRAG_THRESHOLD_PX} px`, () => {
    expect(dragStarted(0, 0)).toBe(false);
    expect(dragStarted(5, 0)).toBe(false);
    expect(dragStarted(4, 4)).toBe(false); // 5.66 px
    expect(dragStarted(6, 0)).toBe(true);
    expect(dragStarted(-5, -5)).toBe(true); // 7.07 px
  });
});

describe("dropEffect", () => {
  const none = { shift: false, ctrl: false };
  test("same drive moves, another drive copies, as in Explorer", () => {
    expect(dropEffect("C:/Users/me/Downloads/a.jpg", "C:/Fotos", none)).toBe("move");
    expect(dropEffect("c:/x/a.jpg", "C:/Fotos", none)).toBe("move");
    expect(dropEffect("D:/Card/a.jpg", "C:/Fotos", none)).toBe("copy");
    expect(dropEffect("//nas/photos/a.jpg", "C:/Fotos", none)).toBe("copy");
  });
  test("Ctrl copies and Shift moves whatever the drives", () => {
    expect(dropEffect("C:/a.jpg", "C:/Fotos", { shift: false, ctrl: true })).toBe("copy");
    expect(dropEffect("D:/a.jpg", "C:/Fotos", { shift: true, ctrl: false })).toBe("move");
    expect(dropEffect("D:/a.jpg", "C:/Fotos", { shift: true, ctrl: true })).toBe("copy");
  });
});
