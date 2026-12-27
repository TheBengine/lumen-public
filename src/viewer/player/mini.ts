// The small player (src-tauri/src/mini.rs moves the window).
import { invoke } from "@tauri-apps/api/core";

export const miniPlayer = (on: boolean, ratio: number, onTop: boolean) => invoke<null>("mini_player", { on, ratio, onTop });

/** The shape of the picture on screen, from whichever player shows it. */
export function pictureRatio(page: Document): number {
  const video = page.querySelector("video");
  if (video && video.videoWidth > 0 && video.videoHeight > 0) return video.videoWidth / video.videoHeight;
  const box = page.querySelector(".film-surface")?.getBoundingClientRect();
  return box && box.width > 0 && box.height > 0 ? box.width / box.height : 16 / 9;
}

/** Whether a drag that starts on `el` moves the window: anywhere but on the controls. */
export const dragsWindow = (el: Element) => el.closest("button, input, select, .media-controls, .viewer-buttons") === null;
