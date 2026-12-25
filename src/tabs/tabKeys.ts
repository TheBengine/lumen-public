// The keys of the tab strip (pure; tested). Handled once for the window, in Shell.tsx.

export type TabKey = "new" | "close" | "reopen" | "next" | "previous";

interface KeyLike {
  key: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey?: boolean;
}

/** Ctrl+T, Ctrl+W, Ctrl+Shift+T, Ctrl+Tab and Ctrl+Shift+Tab, as in every browser; null: not a tab key. */
export function tabKeyAction(e: KeyLike): TabKey | null {
  if (!e.ctrlKey || e.altKey || e.metaKey) return null;
  if (e.key === "Tab") return e.shiftKey ? "previous" : "next";
  const k = e.key.toLowerCase();
  if (e.shiftKey) return k === "t" ? "reopen" : null;
  if (k === "t") return "new";
  if (k === "w") return "close";
  return null;
}

/** What an arrow key (or Home, End, Delete) does on the focused tab of the strip. */
export type StripKey = { type: "go"; to: number } | { type: "close" } | null;

/** `at`: the focused tab's place among `count` tabs. Left and Right go round the ends. */
export function stripKeyAction(key: string, at: number, count: number): StripKey {
  switch (key) {
    case "ArrowRight":
      return { type: "go", to: (at + 1) % count };
    case "ArrowLeft":
      return { type: "go", to: (at - 1 + count) % count };
    case "Home":
      return { type: "go", to: 0 };
    case "End":
      return { type: "go", to: count - 1 };
    case "Delete":
      return { type: "close" };
    default:
      return null;
  }
}
