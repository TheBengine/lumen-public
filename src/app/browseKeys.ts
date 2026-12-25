// Keys of the folder grid's frame (sidebar and address bar), as Explorer has them. Grid screen only.

export type BrowseAction = "toggleSidebar" | "pinFolder" | "editAddress";

interface KeyLike {
  key: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}

const isTextField = (t: { tagName?: string; isContentEditable?: boolean } | null) =>
  !!t && (!!t.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes((t.tagName ?? "").toUpperCase()));

/**
 * Ctrl+B shows or hides the places sidebar, Ctrl+D pins or unpins the open folder, and Ctrl+L,
 * Alt+D or F4 edit the address. The address keys also work from the name search box.
 */
export function browseKeyAction(e: KeyLike, target: { tagName?: string; isContentEditable?: boolean } | null): BrowseAction | null {
  if (e.metaKey || e.shiftKey) return null;
  const k = e.key.toLowerCase();
  if (e.key === "F4" && !e.ctrlKey && !e.altKey) return "editAddress";
  if (e.altKey && !e.ctrlKey) return k === "d" ? "editAddress" : null;
  if (!e.ctrlKey || e.altKey) return null;
  if (k === "l") return "editAddress";
  if (isTextField(target)) return null;
  if (k === "b") return "toggleSidebar";
  if (k === "d") return "pinFolder";
  return null;
}
