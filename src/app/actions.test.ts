import { describe, expect, it, vi } from "vitest";
import { buildActions, looksLikePath, matchScore, type ActionContext, type ActionHandlers } from "./actions";
import { SHORTCUTS } from "./shortcuts";

const handlers = new Proxy({} as ActionHandlers, { get: () => vi.fn() });
const ctx: ActionContext = {
  screen: "grid",
  inFolder: true,
  hasFiles: true,
  canBack: true,
  canUp: true,
  markMode: false,
  showHidden: true,
  privateWindow: false,
  manyTabs: false,
  split: false,
  twoPanes: false,
  canSplit: true,
  photoMap: false,
};

describe("buildActions", () => {
  const actions = buildActions(handlers);

  it("has unique ids", () => {
    expect(new Set(actions.map((a) => a.id)).size).toBe(actions.length);
  });

  it("lists every action shortcut in the shortcut overview", () => {
    const listed = new Set(SHORTCUTS.flatMap((g) => g.items.map((s) => s.keys.join("+"))));
    for (const a of actions) if (a.keys) expect(listed, `${a.id} (${a.keys})`).toContain(a.keys);
  });

  it("offers folder actions in the grid only when they apply", () => {
    const on = (c: ActionContext) => actions.filter((a) => a.when(c)).map((a) => a.id);
    expect(on(ctx)).toContain("back");
    expect(on({ ...ctx, canBack: false })).not.toContain("back");
    expect(on({ ...ctx, screen: "start" })).toEqual(["open-folder", "toggle-hidden", "new-tab", "close-tab", "reopen-tab", "duplicate-tab", "private", "settings", "shortcuts", "set-default", "log-folder"]);
    expect(on({ ...ctx, manyTabs: true })).toContain("next-tab");
    expect(on(ctx)).not.toContain("next-tab");
    expect(on({ ...ctx, screen: "viewer", manyTabs: true }).filter((id) => id.endsWith("-tab"))).toEqual([]);
    expect(on({ ...ctx, inFolder: false })).not.toContain("paste");
  });

  it("offers the second pane where there is room, and its actions while it shows", () => {
    const on = (c: ActionContext) => actions.filter((a) => a.when(c)).map((a) => a.id);
    expect(on(ctx)).toContain("split");
    expect(on({ ...ctx, canSplit: false })).not.toContain("split");
    // A split tab in a narrow window can still be un-split.
    expect(on({ ...ctx, canSplit: false, split: true })).toContain("split");
    expect(on(ctx)).not.toContain("switch-pane");
    expect(on({ ...ctx, split: true, twoPanes: true })).toEqual(expect.arrayContaining(["switch-pane", "copy-to-other-pane", "move-to-other-pane"]));
    expect(on({ ...ctx, screen: "viewer", split: true, twoPanes: true })).not.toContain("switch-pane");
    const split = actions.find((a) => a.id === "split")!;
    expect(split.title(ctx)).toBe("Two folders side by side");
    expect(split.title({ ...ctx, split: true })).toBe("Close the second pane");
  });

  it("offers the photo map only when it is turned on, in a folder", () => {
    const on = (c: ActionContext) => actions.filter((a) => a.when(c)).map((a) => a.id);
    expect(on(ctx)).not.toContain("photo-map");
    expect(on({ ...ctx, photoMap: true })).toContain("photo-map");
    expect(on({ ...ctx, photoMap: true, inFolder: false })).not.toContain("photo-map");
  });

  it("titles follow the state", () => {
    const hidden = actions.find((a) => a.id === "toggle-hidden")!;
    expect(hidden.title(ctx)).toBe("Hide hidden files");
    expect(hidden.title({ ...ctx, showHidden: false })).toBe("Show hidden files");
  });
});

describe("matchScore", () => {
  it("needs every letter in order", () => {
    expect(matchScore("dup", "Find duplicates…")).not.toBeNull();
    expect(matchScore("fdp", "Find duplicates…")).not.toBeNull();
    expect(matchScore("xyz", "Find duplicates…")).toBeNull();
    expect(matchScore("", "anything")).toBe(0);
  });
  it("ranks prefixes and word starts above scattered letters", () => {
    const pre = matchScore("set", "Settings")!;
    const word = matchScore("set", "Reset the view")!;
    const scattered = matchScore("set", "Search the library")!;
    expect(pre).toBeGreaterThan(word);
    expect(word).toBeGreaterThan(scattered);
  });
});

describe("looksLikePath", () => {
  it("knows drive paths, shares and variables", () => {
    expect(looksLikePath("C:\\Photos")).toBe(true);
    expect(looksLikePath("d:/x")).toBe(true);
    expect(looksLikePath("\\\\nas\\share")).toBe(true);
    expect(looksLikePath("%USERPROFILE%\\Pictures")).toBe(true);
    expect(looksLikePath("settings")).toBe(false);
  });
});
