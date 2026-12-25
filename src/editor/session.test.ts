import { describe, expect, test } from "vitest";
import type { EditRecord } from "../lib/types";
import { applyToTarget, orientedSize } from "./geometry";
import { defaultRecipe, type Recipe } from "./recipe";
import {
  applyToAll,
  changesOutput,
  exportItems,
  gestureEnd,
  initialSession,
  itemErrorText,
  jobSummary,
  loadOutcome,
  needsSave,
  renamePath,
  resetMessage,
  sameRecipe,
  savedSummary,
  snapDetent,
  withRecipe,
  type Session,
} from "./session";

const edited = (patch: Partial<Recipe> = {}): Recipe => ({ ...defaultRecipe(), brightness: 0.2, ...patch });

function session(states: Session["states"], recipes: Session["recipes"], index = 0): Session {
  return { paths: Object.keys(states), states, recipes, index };
}

describe("initialSession", () => {
  test("restores recipes and derives states from records", () => {
    const rec = (recipe: Recipe, updatedMs: number, savedMs: number | null): EditRecord => ({
      recipe,
      updatedMs,
      savedPath: savedMs === null ? null : "out",
      savedMs,
    });
    const r = edited();
    const s = initialSession(["a", "b", "c", "d"], {
      a: rec(r, 10, null),
      b: rec(r, 10, 10),
      c: rec(r, 20, 10),
    });
    expect(s.index).toBe(0);
    expect(s.paths).toEqual(["a", "b", "c", "d"]);
    expect(s.recipes.a).toEqual(r);
    expect(s.recipes.d).toEqual(defaultRecipe());
    expect(s.states).toEqual({ a: "edited", b: "saved", c: "edited", d: "none" });
  });
});

describe("loadOutcome", () => {
  const rec = (recipe: Recipe, saved = false): EditRecord => ({
    recipe,
    updatedMs: 10,
    savedPath: saved ? "out" : null,
    savedMs: saved ? 10 : null,
  });
  const none = () => undefined;

  test("a failed load loads nothing: no session, so nothing can replace the stored recipes", () => {
    const o = loadOutcome(["a"], { ok: false, error: { kind: "Io", message: "database is locked" } }, {
      index: 0,
      failed: [],
      saved: none,
    });
    expect(o).toEqual({ loaded: false, error: "Couldn't load the stored edits: database is locked" });
  });

  test("a successful load keeps the index, failed reads and the reset list", () => {
    const r = edited();
    const o = loadOutcome(["a", "b", "c"], { ok: true, records: { a: rec(r) }, reset: ["c"] }, {
      index: 2,
      failed: ["b"],
      saved: none,
    });
    if (!o.loaded) throw new Error("not loaded");
    expect(o.session.index).toBe(2);
    expect(o.session.recipes.a).toEqual(r);
    expect(o.session.states).toEqual({ a: "edited", b: "failed", c: "none" });
    expect(o.reset).toEqual(["c"]);
  });

  test("an image saved by a job that outlived the previous editor shows as saved", () => {
    const r = edited();
    const other = edited({ contrast: 0.3 });
    const saved = (p: string) =>
      p === "a" ? { recipe: { ...r }, state: "saved" as const } : p === "b" ? { recipe: r, state: "reencoded" as const } : undefined;
    const o = loadOutcome(["a", "b"], { ok: true, records: { a: rec(r), b: rec(other) }, reset: [] }, {
      index: 0,
      failed: [],
      saved,
    });
    if (!o.loaded) throw new Error("not loaded");
    expect(o.session.states).toEqual({ a: "saved", b: "edited" }); // b changed after that save
  });
});

describe("gestureEnd", () => {
  const stored = edited();
  test("a gesture that returns to its start stores nothing and restores the state", () => {
    expect(gestureEnd({ recipe: stored, state: "saved" }, stored, { ...stored })).toEqual({ persist: false, state: "saved" });
  });
  test("a gesture that ends somewhere new is stored", () => {
    expect(gestureEnd({ recipe: stored, state: "saved" }, stored, edited({ warmth: 0.4 }))).toEqual({ persist: true });
  });
  test("a recipe equal to the stored one but not to the start is not stored again", () => {
    const start = edited({ warmth: 0.2 });
    expect(gestureEnd({ recipe: start, state: "edited" }, stored, { ...stored })).toEqual({ persist: false });
  });
  test("no record yet: back at the defaults stores nothing", () => {
    expect(gestureEnd({ recipe: defaultRecipe(), state: "none" }, defaultRecipe(), defaultRecipe())).toEqual({
      persist: false,
      state: "none",
    });
  });
});

describe("withRecipe", () => {
  test("marks edited, or none when back to unedited", () => {
    const s = session({ a: "saved" }, { a: edited() });
    expect(withRecipe(s, "a", edited({ contrast: 0.1 })).states.a).toBe("edited");
    expect(withRecipe(s, "a", defaultRecipe()).states.a).toBe("none");
  });
});

describe("applyToAll", () => {
  test("only light and colour, or only crop and rotation", () => {
    const src: Recipe = edited({ rotate: 90, exposure: 0.3, aspect: { type: "ratio", w: 1, h: 1 }, crop: { x: 0.125, y: 0, w: 0.75, h: 1 } });
    const target = edited({ flipH: true, brightness: 0, shadows: 0.4, crop: { x: 0.1, y: 0.1, w: 0.5, h: 0.5 } });
    const sizes: Record<string, [number, number]> = { a: [4000, 3000], b: [3000, 4000] };
    const s = session({ a: "edited", b: "edited" }, { a: src, b: target });

    const light = applyToAll(s, "a", sizes, "light").recipes.b;
    expect([light.rotate, light.flipH, light.crop]).toEqual([0, true, target.crop]);
    expect([light.exposure, light.brightness, light.shadows]).toEqual([0.3, 0.2, 0]);

    const crop = applyToAll(s, "a", sizes, "crop").recipes.b;
    expect(crop).toEqual({ ...applyToTarget(src, sizes.a, sizes.b), brightness: 0, shadows: 0.4, exposure: 0 });

    // Nothing to change: the same object.
    const again = applyToAll({ ...s, recipes: { a: src, b: light } }, "a", sizes, "light");
    expect(again.recipes.b).toBe(light);
  });

  test("applyToAll maps crops per target size and marks targets edited", () => {
    const src: Recipe = edited({ aspect: { type: "ratio", w: 1, h: 1 }, crop: { x: 0.125, y: 0, w: 0.75, h: 1 } });
    const sizes: Record<string, [number, number]> = { a: [4000, 3000], b: [3000, 4000], c: [4000, 3000] };
    const s = session(
      { a: "edited", b: "none", c: "saved", d: "none" },
      { a: src, b: defaultRecipe(), c: edited({ warmth: 0.5 }), d: defaultRecipe() },
    );
    const out = applyToAll(s, "a", sizes);

    expect(out.recipes.a).toBe(src);
    for (const p of ["b", "c"]) {
      const r = out.recipes[p];
      expect(r).toEqual(applyToTarget(src, sizes.a, sizes[p]));
      expect(r.brightness).toBe(0.2);
      expect(r.warmth).toBe(0); // the whole recipe is replaced
      const [wp, hp] = orientedSize(r.rotate, ...sizes[p]);
      expect(r.crop.w * wp).toBeCloseTo(r.crop.h * hp, 6); // still square in target pixels
      expect(r.crop.x).toBeGreaterThanOrEqual(0);
      expect(r.crop.y + r.crop.h).toBeLessThanOrEqual(1 + 1e-9);
      expect(out.states[p]).toBe("edited");
    }
    // Portrait target: same width fraction, centre kept.
    expect(out.recipes.b.crop.w).toBeCloseTo(0.75, 9);
    expect(out.recipes.b.crop.h).toBeCloseTo(0.5625, 9);
    // No size known (not loaded or unreadable): left alone.
    expect(out.recipes.d).toBe(s.recipes.d);
    expect(out.states.d).toBe("none");
    expect(s.recipes.b).toEqual(defaultRecipe()); // input not mutated
  });

  test("applyToAll leaves targets that already have the mapped recipe untouched, state included", () => {
    const src = edited({ aspect: { type: "ratio", w: 1, h: 1 }, crop: { x: 0.125, y: 0, w: 0.75, h: 1 } });
    const sizes: Record<string, [number, number]> = { a: [4000, 3000], b: [3000, 4000] };
    const once = applyToAll(session({ a: "edited", b: "none" }, { a: src, b: defaultRecipe() }), "a", sizes);
    const saved = { ...once, states: { ...once.states, b: "saved" as const } };
    const twice = applyToAll(saved, "a", sizes);
    expect(twice.recipes.b).toBe(saved.recipes.b);
    expect(twice.states.b).toBe("saved");
  });

  test("an unedited source resets targets to none", () => {
    const s = session({ a: "none", b: "edited" }, { a: defaultRecipe(), b: edited() });
    const out = applyToAll(s, "a", { a: [100, 100], b: [100, 50] });
    expect(out.states.b).toBe("none");
  });
});

describe("sameRecipe", () => {
  test("compares values, not references or key order", () => {
    const a = edited({ aspect: { type: "ratio", w: 4, h: 5 }, crop: { x: 0.1, y: 0.2, w: 0.5, h: 0.6 } });
    const reordered = JSON.parse(JSON.stringify({ ...a, crop: { h: 0.6, w: 0.5, y: 0.2, x: 0.1 } })) as Recipe;
    expect(sameRecipe(a, { ...a })).toBe(true);
    expect(sameRecipe(a, reordered)).toBe(true);
    expect(sameRecipe(defaultRecipe(), defaultRecipe())).toBe(true);
    expect(sameRecipe(a, { ...a, warmth: 0.01 })).toBe(false);
    expect(sameRecipe(a, { ...a, aspect: { type: "ratio", w: 5, h: 4 } })).toBe(false);
    expect(sameRecipe(a, { ...a, aspect: { type: "free" } })).toBe(false);
    expect(sameRecipe(a, { ...a, crop: { ...a.crop, x: 0.11 } })).toBe(false);
    expect(sameRecipe(a, { ...a, fill: { type: "blur" } })).toBe(false);
    expect(sameRecipe(a, { ...a, mode: { type: "fit" } })).toBe(false);
    expect(sameRecipe(a, { ...a, flipV: true })).toBe(false);
  });
});

describe("exportItems", () => {
  const s = session(
    { a: "edited", b: "saved", c: "none", d: "reencoded", e: "failed", f: "failed" },
    { a: edited(), b: edited(), c: defaultRecipe(), d: edited(), e: edited(), f: defaultRecipe() },
    1,
  );

  test("exportItems all skips saved and unedited", () => {
    expect(exportItems(s, "all").map((i) => i.path)).toEqual(["a", "e"]);
    expect(exportItems(s, "all")[0].recipe).toBe(s.recipes.a);
    expect(needsSave(s, "a")).toBe(true);
    expect(needsSave(s, "b")).toBe(false);
    expect(needsSave(s, "f")).toBe(false);
  });

  test("current saves the current image when it is edited, even if saved before", () => {
    expect(exportItems(s, "current").map((i) => i.path)).toEqual(["b"]);
    expect(exportItems({ ...s, index: 2 }, "current")).toEqual([]);
  });

  test("exportItems passes format and quality only when overridden", () => {
    const [plain] = exportItems(s, "current");
    expect(plain).not.toHaveProperty("format");
    expect(plain).not.toHaveProperty("quality");
    expect(plain).not.toHaveProperty("maxEdge");
    // A touched quality with "Same as original" is sent (each lossy format uses it).
    expect(exportItems(s, "current", { quality: 80 })[0].quality).toBe(80);
    const [jpeg] = exportItems(s, "current", { format: "jpeg", quality: 85 });
    expect(jpeg.format).toBe("jpeg");
    expect(jpeg.quality).toBe(85);
    // An untouched quality is not sent: the format's default applies and lossless stays possible.
    expect(exportItems(s, "current", { format: "jpeg" })[0]).not.toHaveProperty("quality");
    const [png] = exportItems(s, "current", { format: "png", quality: 85 });
    expect(png.format).toBe("png");
    expect(png).not.toHaveProperty("quality");
    expect(exportItems(s, "current", { maxEdge: 1920 })[0].maxEdge).toBe(1920);
  });

  test("a format or a size chosen now makes unedited images exportable (convert / resize only)", () => {
    const size = { maxEdge: 1920, chosen: { maxEdge: true } };
    expect(changesOutput({})).toBe(false);
    expect(changesOutput({ quality: 80 })).toBe(false);
    expect(changesOutput({ maxEdge: null, chosen: { maxEdge: true } })).toBe(false);
    expect(changesOutput({ format: "webp" })).toBe(true);
    expect(changesOutput(size)).toBe(true);
    // c is unedited and never saved.
    expect(exportItems({ ...s, index: 2 }, "current", size).map((i) => i.path)).toEqual(["c"]);
    // Saved ones (b, d) stay saved; everything else is converted.
    expect(exportItems(s, "all", { format: "webp" }).map((i) => i.path)).toEqual(["a", "c", "e", "f"]);
    expect(needsSave(s, "c")).toBe(false);
    expect(needsSave(s, "c", true)).toBe(true);
  });

  test("removing metadata chosen now also makes unedited images exportable, and is sent only when asked", () => {
    const chosen = { metadata: true };
    expect(changesOutput({ metadata: "keep", chosen })).toBe(false);
    expect(changesOutput({ metadata: "noLocation", chosen })).toBe(true);
    expect(changesOutput({ metadata: "none", chosen })).toBe(true);
    const [c] = exportItems({ ...s, index: 2 }, "current", { metadata: "noLocation", chosen });
    expect(c).toEqual({ path: "c", recipe: s.recipes.c, metadata: "noLocation" });
    expect(exportItems(s, "current", { metadata: "keep" })[0]).not.toHaveProperty("metadata");
  });

  test("a size or metadata only remembered from an earlier editor saves edited images, never unedited ones", () => {
    const remembered = { maxEdge: 1920, metadata: "noLocation" as const };
    expect(changesOutput(remembered)).toBe(false);
    expect(changesOutput({ ...remembered, chosen: { maxEdge: false, metadata: false } })).toBe(false);
    // Enter / Save all: only the edited, unsaved images (a, e); unedited c and f are left alone.
    expect(exportItems(s, "all", remembered).map((i) => i.path)).toEqual(["a", "e"]);
    expect(exportItems({ ...s, index: 2 }, "current", remembered)).toEqual([]);
    // What is saved still gets the remembered size and metadata.
    expect(exportItems(s, "all", remembered)[0]).toMatchObject({ path: "a", maxEdge: 1920, metadata: "noLocation" });
  });

  test("renamePath moves a replaced image to its new name", () => {
    const r = renamePath(s, "a", "a.jpg");
    expect(r.paths[0]).toBe("a.jpg");
    expect(r.recipes["a.jpg"]).toBe(s.recipes.a);
    expect(r.states["a.jpg"]).toBe(s.states.a);
    expect("a" in r.recipes).toBe(false);
    expect(Object.keys(r.recipes)).toEqual(["a.jpg", ...Object.keys(s.recipes).filter((k) => k !== "a")]);
    expect(renamePath(s, "zzz", "y")).toBe(s);
  });
});

describe("messages", () => {
  test("a lossless crop that moved an edge says so", () => {
    const r = { saved: 2, failures: [], diskFull: false, cancelled: false, subfolder: "Redigeret", edgeMoved: 6 };
    expect(jobSummary(r).text).toBe("Saved 2 images to Redigeret · lossless crop: an edge moved up to 6 px");
    expect(jobSummary({ ...r, edgeMoved: 0 }).text).toBe("Saved 2 images to Redigeret");
  });

  test("saved summary", () => {
    expect(savedSummary(12, "Redigeret")).toBe("Saved 12 images to Redigeret");
    expect(savedSummary(1, "Redigeret")).toBe("Saved 1 image to Redigeret");
  });
  test("reset message", () => {
    expect(resetMessage(1)).toBe("This file changed since you edited it; edits were reset.");
    expect(resetMessage(3)).toBe("3 files changed since you edited them; edits were reset.");
  });
});

describe("save messages", () => {
  const base = { saved: 0, failures: [] as string[], diskFull: false, cancelled: false, subfolder: "Redigeret" };
  test("job summary", () => {
    expect(jobSummary({ ...base, saved: 12 })).toEqual({ text: "Saved 12 images to Redigeret", error: false });
    expect(jobSummary({ ...base, saved: 2, replaced: 2 }).text).toBe("Replaced 2 originals; the old versions are in the Recycle Bin");
    expect(jobSummary({ ...base, saved: 1, replaced: 1 }).text).toBe("Replaced 1 original; the old version is in the Recycle Bin");
    expect(jobSummary({ ...base, saved: 2, failures: ["Couldn't save a.jpg: bad"] })).toEqual({
      text: "Saved 2 images to Redigeret · 1 failed: Couldn't save a.jpg: bad",
      error: true,
    });
    expect(jobSummary({ ...base, failures: ["Couldn't save a.jpg: bad"] })).toEqual({
      text: "Couldn't save a.jpg: bad",
      error: true,
    });
    expect(jobSummary({ ...base, saved: 1, failures: ["x", "The disk is full. Saving stopped."], diskFull: true, cancelled: true })).toEqual({
      text: "The disk is full. Saving stopped.",
      error: true,
    });
    expect(jobSummary({ ...base, saved: 3, cancelled: true })).toEqual({
      text: "Saved 3 images to Redigeret; the rest was cancelled",
      error: false,
    });
  });
  test("item errors", () => {
    expect(itemErrorText({ kind: "DiskFull" }, "save a.jpg")).toBe("The disk is full. Saving stopped.");
    expect(itemErrorText({ kind: "NotFound", message: "gone" }, "read a.jpg")).toBe("File not found.");
    expect(itemErrorText({ kind: "Decode", message: "bad header" }, "read a.jpg")).toBe("Couldn't read a.jpg: bad header");
  });
});

describe("snapDetent", () => {
  test("snaps near zero only", () => {
    expect(snapDetent(0.3, 0.5)).toBe(0);
    expect(snapDetent(-0.5, 0.5)).toBe(0);
    expect(snapDetent(0.6, 0.5)).toBe(0.6);
    expect(snapDetent(-12.3, 0.5)).toBe(-12.3);
  });
});
