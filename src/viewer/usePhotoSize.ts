// A photo's real pixel size for the viewer bar (the shown preview may be scaled down).
import { useEffect, useState } from "react";
import { headerOf } from "./imageHeaders";

/** "6000 × 4000" for the image at `path` as shown (null: not an image, not known yet, or unreadable). */
export function usePhotoSize(path: string | null, version: number): string | null {
  const key = path ? `${version}|${path}` : "";
  const [result, setResult] = useState<{ key: string; text: string | null } | null>(null);
  useEffect(() => {
    if (!path) return;
    let live = true;
    // The same cached header the viewer sizes the picture with (no EXIF read).
    headerOf({ path, modifiedMs: version }).then(
      (h) => live && setResult({ key, text: h.width && h.height ? `${h.width} × ${h.height}` : null }),
      (e) => console.error("image_header failed", path, e),
    );
    return () => {
      live = false;
    };
  }, [key, path, version]);
  if (!path) return null;
  return result && result.key === key ? result.text : null;
}
