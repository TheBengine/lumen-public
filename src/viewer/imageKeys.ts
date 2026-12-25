// What the viewer's keys mean while a photo is shown. The video keys keep their meaning for
// videos; for a photo the same keys zoom and pan, and Space / Backspace / Home / End move through
// the files as in other photo viewers. Page Up / Down (TIFF pages, else the file) are the viewer's.
import type { ImageAction } from "./ImageView";
import type { ViewerAction } from "./keys";

export type ImageKey =
  | { type: "image"; action: ImageAction }
  | { type: "go"; to: "next" | "prev" | "first" | "last" }
  | { type: "rotate"; dir: 1 | -1 }
  | { type: "copy" };

export function imageKeyAction(a: ViewerAction): ImageKey | null {
  switch (a) {
    case "faster":
      return { type: "image", action: "zoomIn" };
    case "slower":
      return { type: "image", action: "zoomOut" };
    case "zoomFit":
      return { type: "image", action: "zoomFit" };
    case "zoomActual":
      return { type: "image", action: "zoomActual" };
    case "volumeUp":
      return { type: "image", action: "panUp" };
    case "volumeDown":
      return { type: "image", action: "panDown" };
    case "seekBack":
      return { type: "image", action: "panLeft" };
    case "seekForward":
      return { type: "image", action: "panRight" };
    case "toggle":
      return { type: "go", to: "next" };
    case "back":
      return { type: "go", to: "prev" };
    case "restart":
      return { type: "go", to: "first" };
    case "last":
      return { type: "go", to: "last" };
    case "rotate":
      return { type: "rotate", dir: 1 };
    case "rotateBack":
      return { type: "rotate", dir: -1 };
    case "copyImage":
      return { type: "copy" };
    default:
      return null;
  }
}

/** Quarter turns after rotating `dir` from `q` (0–3). */
export const turn = (q: number, dir: 1 | -1) => (((q + dir) % 4) + 4) % 4;
