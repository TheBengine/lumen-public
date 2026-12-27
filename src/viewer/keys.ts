import { fileKeyAction, type FileAction, type KeyLike } from "../app/fileKeys";

export type PlayerAction =
  | "framePrev"
  | "frameNext"
  | "seekBack"
  | "seekForward"
  | "seekBackLong"
  | "seekForwardLong"
  | "volumeUp"
  | "volumeDown"
  | "slower"
  | "faster"
  | "speedReset"
  | "restart"
  | "mute"
  | "goTo"
  | "abA"
  | "abB"
  | "abClear"
  | "subDelayDown"
  | "subDelayUp"
  | "aspect"
  | "rotate"
  | "rotateBack"
  | "settings";
const PLAYER_ACTIONS = new Set<string>([
  "framePrev",
  "frameNext",
  "seekBack",
  "seekForward",
  "seekBackLong",
  "seekForwardLong",
  "volumeUp",
  "volumeDown",
  "slower",
  "faster",
  "speedReset",
  "restart",
  "mute",
  "goTo",
  "abA",
  "abB",
  "abClear",
  "subDelayDown",
  "subDelayUp",
  "aspect",
  "rotate",
  "rotateBack",
  "settings",
]);
/** Whether a viewer action is one the video/sound player handles. */
export const isPlayerAction = (a: string): a is PlayerAction => PLAYER_ACTIONS.has(a);

export type ViewerAction =
  | "next"
  | "prev"
  | "close"
  | "toggle"
  | "edit"
  | "screenshot"
  | "fullscreen"
  | "movie"
  /** The small player on top of the other windows. */
  | "mini"
  | "info"
  | "slideshow"
  | "compare"
  | "compareAdd"
  | "link"
  | "zoomFit"
  | "zoomActual"
  | "last"
  | "back"
  | "copyImage"
  /** Photos: select and copy the text in the picture (W). */
  | "text"
  /**
   * Page Down / Up: the next / previous chapter when the video has chapters, or page when the image
   * has pages (TIFF), else the next / previous file.
   */
  | "pageNext"
  | "pagePrev"
  /**
   * Sound only: Repeat off / folder / this sound, shuffle the folder (U). L is "link" (linked zoom
   * while comparing photos); on a sound the viewer turns it into "repeat".
   */
  | "repeat"
  | "shuffle"
  | PlayerAction;

interface Mods {
  ctrl?: boolean;
  shift?: boolean;
}

interface KeyTarget {
  tagName?: string;
  type?: string;
}

/**
 * Maps a keydown to a viewer action. Arrows and Space keep their native meaning inside inputs
 * (seek/volume sliders); Space also stays with a focused button.
 */
export function viewerKeyAction(key: string, target: KeyTarget | null, mods: Mods = {}): ViewerAction | null {
  const tag = target?.tagName?.toUpperCase() ?? "";
  const inField = tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA";
  if (key === "F11") return "fullscreen";
  // Subtitle delay: Ctrl + F1 / F2 (F-keys type nothing, so also from a focused slider). Plain F2 is
  // Rename, as in Explorer, and stays a file key only.
  if (mods.ctrl && !mods.shift && key === "F1") return "subDelayDown";
  if (mods.ctrl && !mods.shift && key === "F2") return "subDelayUp";
  if (mods.ctrl) {
    if (inField) return null;
    if (key === "e" || key === "E") return mods.shift ? "copyImage" : "screenshot";
    if (key === "0") return "zoomFit";
    if (key === "1") return "zoomActual";
    if (key === "ArrowRight") return "seekForwardLong";
    if (key === "ArrowLeft") return "seekBackLong";
    if (key === "m" || key === "M") return "mute";
    if (key === "g" || key === "G") return "goTo";
    // Ctrl + Page Up / Down always change the file, also in a video with chapters.
    if (key === "PageDown") return "next";
    if (key === "PageUp") return "prev";
    return null;
  }
  if (mods.shift && key === "Enter" && tag !== "BUTTON" && !inField) return "movie";
  if (mods.shift && !inField) {
    if (key === "ArrowRight") return "seekForward";
    if (key === "ArrowLeft") return "seekBack";
    if (key === "k" || key === "K") return "compareAdd";
    if (key === "r" || key === "R") return "rotateBack";
  }
  if (!inField) {
    switch (key) {
      case "d":
      case "D":
        return "framePrev";
      case "f":
      case "F":
        return "frameNext";
      case "ArrowUp":
        return "volumeUp";
      case "ArrowDown":
        return "volumeDown";
      case "PageDown":
        return "pageNext";
      case "PageUp":
        return "pagePrev";
      case "-":
        return "slower";
      case "+":
      case "=":
        return "faster";
      case "z":
      case "Z":
        return "speedReset";
      case "Home":
        return "restart";
      case "End":
        return "last";
      case "Backspace":
        return "back";
      case "r":
      case "R":
        return "rotate";
      case "o":
      case "O":
        return "mini";
      case "l":
      case "L":
        return "link";
      case "i":
      case "I":
        return "info";
      case "s":
      case "S":
        return "slideshow";
      case "k":
      case "K":
        return "compare";
      case "a":
      case "A":
        return "aspect";
      case "p":
      case "P":
        return "settings";
      case "w":
      case "W":
        return "text";
      case "u":
      case "U":
        return "shuffle";
      case "[":
        return "abA";
      case "]":
        return "abB";
      case "\\":
        return "abClear";
      case "Enter":
        return tag === "BUTTON" ? null : "fullscreen";
    }
  }
  switch (key) {
    case "Escape":
      return "close";
    case "ArrowRight":
      return inField ? null : "next";
    case "ArrowLeft":
      return inField ? null : "prev";
    case " ":
      return inField || tag === "BUTTON" ? null : "toggle";
    case "e":
    case "E":
      return inField ? null : "edit";
    default:
      return null;
  }
}

export type ViewerKeyRoute =
  /** A file key (rate, rename, recycle…): only the file action runs. */
  | { to: "file"; action: FileAction }
  /** A file key held down: swallowed, so it never falls through to a viewer action. */
  | { to: "held" }
  | { to: "viewer"; action: ViewerAction };

/**
 * The one owner of a keydown in the viewer: the file keys (app/fileKeys.ts) or the viewer's own
 * keys, never both. `inPopover`: the tag popover is open and has the key.
 */
export function viewerKeyRoute(
  e: KeyLike & { getModifierState?(key: string): boolean },
  target: (KeyTarget & { isContentEditable?: boolean }) | null,
  inPopover = false,
): ViewerKeyRoute | null {
  if (!inPopover) {
    const file = fileKeyAction({ ...plainKey(e), repeat: false }, target);
    if (file) return e.repeat ? { to: "held" } : { to: "file", action: file };
  }
  // AltGr (Ctrl + Alt) types [ ] and the backslash on many layouts: those reach the A-B keys as plain keys.
  const altGr = !!e.getModifierState?.("AltGraph") && ["[", "]", "\\"].includes(e.key);
  if ((e.altKey || e.metaKey) && !altGr) return null;
  const action = viewerKeyAction(e.key, target, { ctrl: e.ctrlKey && !altGr, shift: e.shiftKey });
  return action ? { to: "viewer", action } : null;
}

/** The key fields alone: a KeyboardEvent's are prototype getters, which a spread would drop. */
const plainKey = (e: KeyLike): KeyLike => ({
  key: e.key,
  code: e.code,
  ctrlKey: e.ctrlKey,
  shiftKey: e.shiftKey,
  altKey: e.altKey,
  metaKey: e.metaKey,
});

/**
 * Index of the current file after the list changed. The file is identified by path; if it vanished,
 * the file that took its position (clamped) is shown. Null when nothing is left.
 */
export function resolveIndex(paths: string[], anchor: string, lastIndex: number): number | null {
  if (paths.length === 0) return null;
  const i = paths.indexOf(anchor);
  return i >= 0 ? i : Math.max(0, Math.min(lastIndex, paths.length - 1));
}

/**
 * The index the viewer shows. A new open request from the app (a file opened from Explorer while
 * the viewer is open, a grid tile) goes to the index it asks for; otherwise the shown file is
 * followed by path, so list changes never switch files under the user.
 */
export function shownIndex(
  paths: string[],
  shown: { path: string; index: number },
  asked: { index: number; isNew: boolean },
): number | null {
  if (asked.isNew && asked.index >= 0 && asked.index < paths.length) return asked.index;
  return resolveIndex(paths, shown.path, shown.index);
}

/**
 * React keys of the viewer's children. They share one parent (`main.viewer`), so the picture and
 * the info panel must never get the same key: with a duplicate React loses track of the old
 * player on a file change, which then goes on playing next to the new one.
 */
export const viewerChildKeys = (path: string) => ({ picture: `picture:${path}`, info: `info:${path}` });

/** Whether the viewer moves on to the next file after this file action ("Next after rating"). */
export const advancesAfterRating = (action: { type: string }, enabled: boolean): boolean =>
  enabled && (action.type === "rate" || action.type === "reject");
