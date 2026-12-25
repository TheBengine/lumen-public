import { describe, expect, it } from "vitest";
import { baseName, historyKeyIgnored, launchBlock, launchWaitText, nativeMenuAllowed, startupPlan, windowTitle } from "./shellRules";

describe("windowTitle", () => {
  const base = { folder: "C:\\Photos\\Ferie", searchLabel: null, fileName: null };
  it("names the folder in the grid and the file in the viewer and editor", () => {
    expect(windowTitle({ ...base, screen: "grid" })).toBe("Ferie – Lumen");
    expect(windowTitle({ ...base, screen: "viewer", fileName: "IMG_1.jpg" })).toBe("IMG_1.jpg – Lumen");
    expect(windowTitle({ ...base, screen: "editor", fileName: "IMG_1.jpg" })).toBe("IMG_1.jpg – Lumen");
  });
  it("shows a search view and drive roots", () => {
    expect(windowTitle({ ...base, screen: "grid", searchLabel: "★ 4+" })).toBe("Search: ★ 4+ – Lumen");
    expect(windowTitle({ ...base, screen: "grid", folder: "C:\\" })).toBe("C: – Lumen");
  });
  it("is just Lumen on the start screen", () => {
    expect(windowTitle({ ...base, screen: "start" })).toBe("Lumen");
    expect(windowTitle({ ...base, screen: "booting" })).toBe("Lumen");
  });
});

describe("nativeMenuAllowed", () => {
  it("only in text fields, or with Shift in development", () => {
    expect(nativeMenuAllowed({ tagName: "INPUT" }, false)).toBe(true);
    expect(nativeMenuAllowed({ tagName: "textarea" }, false)).toBe(true);
    expect(nativeMenuAllowed({ tagName: "DIV", isContentEditable: true }, false)).toBe(true);
    expect(nativeMenuAllowed({ tagName: "DIV" }, false)).toBe(false);
    expect(nativeMenuAllowed(null, false)).toBe(false);
    expect(nativeMenuAllowed({ tagName: "DIV" }, true)).toBe(true);
  });
});

describe("launchBlock", () => {
  it("waits for the editor and for file dialogs", () => {
    expect(launchBlock({ screen: "editor", fileDialogOpen: false })).toBe("editor");
    expect(launchBlock({ screen: "grid", fileDialogOpen: true })).toBe("dialog");
    expect(launchBlock({ screen: "viewer", fileDialogOpen: false })).toBeNull();
    expect(launchWaitText("editor", "a.jpg")).toBe("Close the editor to open a.jpg.");
  });
});

describe("baseName", () => {
  it("takes the last segment", () => {
    expect(baseName("C:\\a\\b.jpg")).toBe("b.jpg");
    expect(baseName("C:\\a\\")).toBe("a");
  });
});

describe("historyKeyIgnored", () => {
  const el = (tagName: string, attrs: Record<string, string> = {}, parentNode: object | null = null) => ({
    tagName,
    getAttribute: (n: string) => attrs[n] ?? null,
    parentNode,
  });
  it("lets Back through from the grid or viewer", () => {
    const body = el("BODY");
    expect(historyKeyIgnored(body)).toBe(false);
    expect(historyKeyIgnored(el("DIV", { class: "viewer" }, body))).toBe(false);
    expect(historyKeyIgnored(null)).toBe(false);
  });
  it("leaves dialogs over the viewer and text fields alone", () => {
    const dialog = el("DIV", { role: "dialog" }, el("BODY"));
    expect(historyKeyIgnored(dialog)).toBe(true);
    expect(historyKeyIgnored(el("BUTTON", {}, el("DIV", {}, dialog)))).toBe(true);
    expect(historyKeyIgnored(el("INPUT"))).toBe(true);
    expect(historyKeyIgnored(el("TEXTAREA"))).toBe(true);
    expect(historyKeyIgnored({ tagName: "DIV", isContentEditable: true })).toBe(true);
  });
});

describe("startupPlan", () => {
  const none = { open: null, pendingFolder: null, openError: null, failedFolder: null };
  it("shows what Rust opened, or opens a network folder itself", () => {
    expect(startupPlan({ ...none, open: {} }, false)).toEqual({ kind: "prefetched" });
    expect(startupPlan({ ...none, pendingFolder: "\\\\nas\\photos" }, false)).toEqual({ kind: "open", folder: "\\\\nas\\photos" });
  });
  it("falls back to the start screen, naming a failed folder", () => {
    expect(startupPlan(none, false)).toEqual({ kind: "start", failed: null });
    expect(startupPlan({ ...none, openError: { kind: "NotFound" }, failedFolder: "D:\\x" }, false)).toEqual({ kind: "start", failed: "D:\\x" });
  });
  it("drops a slow answer once the user opened something else or cancelled", () => {
    expect(startupPlan({ ...none, open: {} }, true)).toEqual({ kind: "ignore" });
    expect(startupPlan({ ...none, pendingFolder: "\\\\nas\\photos" }, true)).toEqual({ kind: "ignore" });
  });
});
