import { afterEach, expect, test } from "vitest";
import { editClipboard, pasteInto } from "./editClipboard";
import { applyToTarget } from "./geometry";
import { defaultRecipe, type Recipe } from "./recipe";

const R = (p: Partial<Recipe>): Recipe => ({ ...defaultRecipe(), ...p });

afterEach(() => editClipboard.clear());

test("a copy is a snapshot: later changes to the recipe do not reach it", () => {
  const r = R({ warmth: 0.4, crop: { x: 0.1, y: 0.1, w: 0.5, h: 0.5 } });
  editClipboard.copy(r, [4000, 3000]);
  r.crop.x = 0.3;
  r.warmth = 0;
  expect(editClipboard.get()!.recipe.crop.x).toBe(0.1);
  expect(editClipboard.get()!.recipe.warmth).toBe(0.4);
  editClipboard.clear();
  expect(editClipboard.get()).toBeNull();
});

test("paste light and colour keeps the target's crop; paste everything maps the crop", () => {
  const src = R({ rotate: 90, tint: 0.3, aspect: { type: "ratio", w: 1, h: 1 }, crop: { x: 0.2, y: 0, w: 0.6, h: 1 } });
  editClipboard.copy(src, [4000, 3000]);
  const c = editClipboard.get()!;
  const target = R({ flipV: true, exposure: 0.5 });
  const light = pasteInto(c, target, [3000, 4000], "light");
  expect([light.flipV, light.rotate, light.tint, light.exposure]).toEqual([true, 0, 0.3, 0]);
  expect(pasteInto(c, target, [3000, 4000], "all")).toEqual(applyToTarget(src, [4000, 3000], [3000, 4000]));
});
