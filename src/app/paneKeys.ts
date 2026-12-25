// Keys of a tab's two panes (pure; tested). Grid screen only; handled in App.tsx.

export type PaneKey = "split" | "switch" | "copyOver" | "moveOver";

interface KeyLike {
  key: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey?: boolean;
}

interface TargetLike {
  tagName?: string;
  isContentEditable?: boolean;
  getAttribute?(name: string): string | null;
  parentNode?: TargetLike | null;
}

/**
 * F3 shows or closes the second pane (as in Dolphin and Double Commander), F6 moves to the other
 * pane (as F6 moves between panes all over Windows), and Shift+C / Shift+M copy or move the
 * selected files to the folder of the other pane (C and M alone ask where to).
 */
export function paneKeyAction(e: KeyLike): PaneKey | null {
  if (e.ctrlKey || e.altKey || e.metaKey) return null;
  if (!e.shiftKey) return e.key === "F3" ? "split" : e.key === "F6" ? "switch" : null;
  const k = e.key.toLowerCase();
  return k === "c" ? "copyOver" : k === "m" ? "moveOver" : null;
}

/** The pane keys leave text fields, dialogs and open menus alone. */
export function paneKeyIgnored(target: TargetLike | null): boolean {
  for (let n: TargetLike | null | undefined = target; n; n = n.parentNode) {
    const tag = n.tagName?.toUpperCase();
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || n.isContentEditable) return true;
    const role = n.getAttribute?.("role");
    if (role === "dialog" || role === "menu") return true;
  }
  return false;
}
