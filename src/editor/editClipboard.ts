// Copied edits (Ctrl+C in the editor). App-level like saveJobs, so a copy survives closing the
// editor and moving to another folder; it is only a recipe, never pixels.
import { applyToTarget } from "./geometry";
import { mergePart, type EditPart, type Recipe } from "./recipe";

export interface CopiedEdits {
  recipe: Recipe;
  /** Post-EXIF size of the image it was copied from. */
  size: [number, number];
}

let copied: CopiedEdits | null = null;

export const editClipboard = {
  copy(recipe: Recipe, size: [number, number]) {
    copied = { recipe: { ...recipe, crop: { ...recipe.crop } }, size };
  },
  get(): CopiedEdits | null {
    return copied;
  },
  clear() {
    copied = null;
  },
};

/**
 * `target` (an image of `size`) with the copied edits: "light" pastes light and colour only,
 * "all" also the crop and rotation, mapped to the target's size as "Apply to all marked" does.
 */
export function pasteInto(c: CopiedEdits, target: Recipe, size: [number, number], part: Exclude<EditPart, "crop">): Recipe {
  return mergePart(target, part === "light" ? c.recipe : applyToTarget(c.recipe, c.size, size), part);
}
