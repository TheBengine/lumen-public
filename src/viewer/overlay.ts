/** No pointer movement for this long hides the viewer's top bar, the player controls and the cursor. */
export const OVERLAY_FADE_MS = 1500;

/**
 * The parts of the viewer that are controls: the top bar, the player's bar (with the seek
 * preview inside it), the player settings and the slideshow note.
 */
export const CONTROL_SURFACES = ".viewer-overlay, .media-controls, .player-settings, .slideshow-note";

export interface OverlayHold {
  /** The pointer last rested on a control surface. */
  pointer: boolean;
  /** A control has keyboard focus. */
  focus: boolean;
  /** A select in the controls is being used: its menu may be open. */
  menu: boolean;
  /** Video or sound is showing and not playing (false for photos). */
  paused: boolean;
  /** Movie mode: the picture fills the screen under the controls. */
  movie: boolean;
}

/**
 * Whether the overlay must stay up (as in MPC-HC, YouTube and Windows Media Player): while the
 * pointer rests on the controls, while a control is in use, and while the media is paused. In
 * movie mode a paused picture under a resting pointer still hides them.
 */
export function overlayHeld(s: OverlayHold): boolean {
  if (s.pointer || s.focus || s.menu) return true;
  return s.paused && !s.movie;
}

interface Rect {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

interface Target {
  closest(selector: string): unknown;
}

/**
 * The pointer at (x, y) over `target` is on the controls. The top bar lets the pointer through
 * to the picture outside its buttons, so its box (`topBar`) is checked by position.
 */
export function pointerOnControls(target: Target | null, x: number, y: number, topBar: Rect | null): boolean {
  if (target?.closest(CONTROL_SURFACES)) return true;
  return !!topBar && x >= topBar.left && x < topBar.right && y >= topBar.top && y < topBar.bottom;
}

interface Focused extends Target {
  tagName: string;
  matches(selector: string): boolean;
}

/**
 * Focus on `el` keeps the controls up: a control reached with the keyboard. A control only clicked
 * keeps focus without showing it; that one lets them fade (a clicked select holds through `menu`).
 */
export function focusHolds(el: Focused | null): boolean {
  if (!el?.closest(CONTROL_SURFACES)) return false;
  return el.matches(":focus-visible");
}

/** `el` is a select in the controls. */
export function isControlSelect(el: { tagName?: string; closest?(selector: string): unknown } | null): boolean {
  return el?.tagName?.toUpperCase() === "SELECT" && !!el.closest?.(CONTROL_SURFACES);
}

/**
 * What a control select did: focused or pressed (its menu opens), or a value chosen, focus gone,
 * Esc, or the pointer moving on the page (WebView2's select menu takes the mouse while it is open,
 * so a move means it closed, also when the same option was picked and no change came).
 */
export type SelectEvent = "focus" | "press" | "change" | "blur" | "escape" | "move";

/** Whether a select's use holds the controls after `ev`: only from opening it until it closes. */
export function menuHoldAfter(ev: SelectEvent): boolean {
  return ev === "focus" || ev === "press";
}

interface Point {
  x: number;
  y: number;
}

interface Page {
  elementFromPoint(x: number, y: number): Target | null;
  activeElement: Focused | null;
}

/**
 * The hold once the content under a still pointer changed (another file, a panel opened or closed,
 * movie mode, a resize): pointer and focus are taken again from what is now at `at` (null: the
 * pointer is outside the viewer) and what has focus. A select removed while in use (its panel
 * closed) no longer holds; the browser sends no blur for a removed element.
 */
export function holdAfterLayout(prev: OverlayHold, page: Page, at: Point | null, topBar: Rect | null): OverlayHold {
  const active = page.activeElement;
  return {
    ...prev,
    pointer: !!at && pointerOnControls(page.elementFromPoint(at.x, at.y), at.x, at.y, topBar),
    focus: focusHolds(active),
    menu: prev.menu && isControlSelect(active),
  };
}
