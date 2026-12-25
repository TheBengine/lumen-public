// Small pure rules of the app shell, kept here so they can be tested without the UI.

export type ShellScreen = "booting" | "start" | "grid" | "viewer" | "editor";

const lastSegment = (path: string) => {
  const trimmed = path.replace(/[\\/]+$/, "");
  const i = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  return i >= 0 ? trimmed.slice(i + 1) || trimmed : trimmed;
};

/** The window title (Alt+Tab, taskbar, screen readers): what is shown, then "Lumen". */
export function windowTitle(s: {
  screen: ShellScreen;
  folder: string | null;
  searchLabel: string | null;
  fileName: string | null;
}): string {
  const app = "Lumen";
  if ((s.screen === "viewer" || s.screen === "editor") && s.fileName) return `${s.fileName} – ${app}`;
  if (s.screen === "grid" || s.screen === "viewer" || s.screen === "editor") {
    if (s.searchLabel) return `Search: ${s.searchLabel} – ${app}`;
    if (s.folder) {
      // A drive root reads "C:" rather than an empty name.
      const name = lastSegment(s.folder) || s.folder;
      return `${name} – ${app}`;
    }
  }
  return app;
}

/** Whether the webview's own right-click menu may open: only in text fields (cut, copy, paste). */
export function nativeMenuAllowed(target: { tagName?: string; isContentEditable?: boolean } | null, devShift: boolean): boolean {
  if (devShift) return true; // development builds: Shift + right-click keeps "Inspect"
  const tag = target?.tagName?.toUpperCase() ?? "";
  return tag === "INPUT" || tag === "TEXTAREA" || !!target?.isContentEditable;
}

/**
 * Why a launch from Explorer (a double-click while Lumen runs) must wait, or null to open it now.
 * The editor's unsaved work and an open file dialog must not be thrown away under the user.
 */
export function launchBlock(s: { screen: ShellScreen; fileDialogOpen: boolean }): "editor" | "dialog" | null {
  if (s.screen === "editor") return "editor";
  if (s.fileDialogOpen) return "dialog";
  return null;
}

/** The note shown while a launch waits. */
export function launchWaitText(block: "editor" | "dialog", name: string): string {
  return block === "editor" ? `Close the editor to open ${name}.` : `Finish the open dialog to open ${name}.`;
}

/** "Ferie.jpg" from a full path. */
export const baseName = lastSegment;

interface KeyTarget {
  tagName?: string;
  isContentEditable?: boolean;
  getAttribute?(name: string): string | null;
  parentNode?: KeyTarget | null;
}

/**
 * Whether Back / Forward (Alt+Left/Right, mouse side buttons) must leave `target` alone: inside a
 * dialog (Settings, the palette, Library search over the viewer or grid) or a text field.
 */
export function historyKeyIgnored(target: KeyTarget | null): boolean {
  for (let n: KeyTarget | null | undefined = target; n; n = n.parentNode) {
    const tag = n.tagName?.toUpperCase();
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || n.isContentEditable) return true;
    if (n.getAttribute?.("role") === "dialog") return true;
  }
  return false;
}

/** What the first screen does with `startup_state`'s answer. */
export type StartupPlan =
  | { kind: "prefetched" } // Rust opened the folder: show it
  | { kind: "open"; folder: string } // a network folder: open it now, the start screen usable meanwhile
  | { kind: "start"; failed: string | null } // nothing to open, or it failed (then retryable)
  | { kind: "ignore" }; // start-up was slow and the user opened something else or cancelled

export function startupPlan(
  s: { open: unknown; pendingFolder: string | null; openError: unknown; failedFolder: string | null },
  userMovedOn: boolean,
): StartupPlan {
  if (userMovedOn) return { kind: "ignore" };
  if (s.open) return { kind: "prefetched" };
  if (s.pendingFolder) return { kind: "open", folder: s.pendingFolder };
  return { kind: "start", failed: s.openError ? s.failedFolder : null };
}
