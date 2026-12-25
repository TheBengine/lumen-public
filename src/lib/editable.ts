// Image formats the editor can open (keep in step with scan.rs is_editable_image). TIFF and camera
// raw files are shown but not editable.
const EDITABLE_EXT = new Set(["jpg", "jpeg", "jfif", "png", "webp", "gif", "bmp", "jxl", "heic", "heif", "avif"]);

/** The lowercase extension of a path ("" when it has none). */
const extOf = (path: string) => {
  const name = path.slice(Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/")) + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
};

/** True for an image the editor can open. */
export const isEditableImage = (f: { kind: string; ext: string }) => f.kind === "image" && EDITABLE_EXT.has(f.ext.toLowerCase());

/** True when the path's extension is one the editor can open. */
export const isEditablePath = (path: string) => EDITABLE_EXT.has(extOf(path));
