import { describe, expect, test } from "vitest";
import { driveRoot, itemsText, recycleQuestion, renameView, stemLength } from "./renameModel";

const row = (from: string, to: string, error: string | null = null) => ({ from, to, error });

describe("renameView", () => {
  test("Apply is disabled with any error", () => {
    const v = renameView([row("C:\\a.jpg", "C:\\x.jpg"), row("C:\\b.jpg", "", "Duplicate name")], false, null);
    expect(v).toEqual({ errors: 1, changes: 1, canApply: false });
  });

  test("Apply is disabled while a newer preview is pending", () => {
    expect(renameView([row("C:\\a.jpg", "C:\\x.jpg")], true, null).canApply).toBe(false);
  });

  test("Apply is disabled when nothing changes or the template is invalid", () => {
    expect(renameView([row("C:\\a.jpg", "C:\\a.jpg")], false, null).canApply).toBe(false);
    expect(renameView([row("C:\\a.jpg", "C:\\x.jpg")], false, "unknown field {foo}").canApply).toBe(false);
    expect(renameView(null, false, null).canApply).toBe(false);
  });

  test("Apply is enabled for a clean, fresh preview with a change", () => {
    expect(renameView([row("C:\\a.jpg", "C:\\x.jpg"), row("C:\\b.jpg", "C:\\b.jpg")], false, null)).toEqual({
      errors: 0,
      changes: 1,
      canApply: true,
    });
  });
});

test("stemLength selects the name before the extension", () => {
  expect(stemLength("IMG_0001.JPG")).toBe(8);
  expect(stemLength("archive.tar.gz")).toBe(11);
  expect(stemLength(".hidden")).toBe(7);
  expect(stemLength("noext")).toBe(5);
});

test("driveRoot", () => {
  expect(driveRoot("c:\\Fotos\\a.jpg")).toBe("C:\\");
  expect(driveRoot("D:/x.jpg")).toBe("D:\\");
  expect(driveRoot("\\\\nas\\share\\a\\b.jpg")).toBe("\\\\nas\\share\\");
  expect(driveRoot("relative.jpg")).toBeNull();
});

describe("recycleQuestion", () => {
  test("all on drives with a bin", () => {
    expect(recycleQuestion(3, 0)).toEqual({ title: "Move 3 files to the Recycle Bin?", confirm: "Move to Recycle Bin", permanent: false });
    expect(recycleQuestion(1, 0).title).toBe("Move 1 file to the Recycle Bin?");
  });

  test("none have a bin", () => {
    const q = recycleQuestion(2, 2);
    expect(q.title).toBe("This drive has no Recycle Bin. Delete 2 files permanently?");
    expect(q.permanent).toBe(true);
  });

  test("mixed", () => {
    const q = recycleQuestion(5, 2);
    expect(q.title).toContain("Move 3 files to the Recycle Bin and delete 2 files permanently");
    expect(q.permanent).toBe(true);
  });
});

describe("delete questions for Shift+Delete and folders", () => {
  test("Shift+Delete always asks about a permanent delete", () => {
    expect(recycleQuestion(2, 0, true)).toEqual({ title: "Delete 2 files permanently?", confirm: "Delete permanently", permanent: true });
  });
  test("folders are named as folders", () => {
    expect(recycleQuestion(1, 0, false, 1).title).toBe("Move 1 folder to the Recycle Bin?");
    expect(itemsText(3, 1)).toBe("3 items");
    expect(itemsText(2, 2)).toBe("2 folders");
    expect(itemsText(1)).toBe("1 file");
  });
});
