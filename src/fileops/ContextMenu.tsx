import type { FileAction } from "../app/fileKeys";
import Menu, { type MenuAt, type MenuItem } from "./Menu";
import { moveMenuItems, type MoveHandlers } from "./MoveMenu";

export interface ContextHandlers extends MoveHandlers {
  onAction(action: FileAction): void;
  onReveal(): void;
  /** `quoted`: Explorer's "Copy as path". */
  onCopyPath(quoted: boolean): void;
  /** Windows' "Open with" (one file). */
  onOpenWith(): void;
  onProperties(): void;
  /** Opens the one target (a folder is entered, a file shown). */
  onOpen?(): void;
  /** Paste the clipboard's files into the one folder target. */
  onPasteInto?(): void;
  /** The one target is a photo: "Copy image" puts the picture itself on the clipboard. */
  onCopyImage?(): void;
}

export interface ContextTargets {
  count: number;
  /** How many of the targets are folders. */
  folders: number;
  /** Every target is rejected: the item un-rejects. */
  allRejected: boolean;
  recent: string[];
}

const STARS = ["No rating", "1 star", "2 stars", "3 stars", "4 stars", "5 stars"];

/**
 * The items of the right-click menu. Files get ratings, tags and "Rename many"; folders get
 * "Open" and "Paste into folder". Both get moves, the clipboard, delete and Windows' own dialogs.
 */
export function contextItems({ count, folders, allRejected, recent }: ContextTargets, h: ContextHandlers, extraItems: MenuItem[] = []): MenuItem[] {
  const onlyFolders = folders === count;
  const anyFolder = folders > 0;
  const one = count === 1;
  const items: MenuItem[] = [];
  if (one && h.onOpen) items.push({ label: "Open", hint: "Enter", onSelect: h.onOpen });
  if (one && !anyFolder) items.push({ label: "Open with…", onSelect: h.onOpenWith });
  items.push(
    { label: one ? "Copy path" : "Copy paths", hint: "Ctrl+Shift+C", divider: items.length > 0, onSelect: () => h.onCopyPath(false) },
    { label: "Copy as path", onSelect: () => h.onCopyPath(true) },
    ...extraItems,
  );
  if (!anyFolder) {
    items.push(
      {
        label: "Rating",
        divider: true,
        submenu: STARS.map((label, stars) => ({
          label,
          hint: String(stars),
          onSelect: () => h.onAction({ type: "rate", stars: stars as 0 }),
        })),
      },
      { label: allRejected ? "Remove reject" : "Reject", hint: "X", onSelect: () => h.onAction({ type: "reject" }) },
      { label: "Tags…", hint: "T", onSelect: () => h.onAction({ type: "tags" }) },
    );
  }
  items.push(
    { label: "Move to", divider: true, submenu: moveMenuItems("move", recent, h) },
    { label: "Copy to", submenu: moveMenuItems("copy", recent, h) },
    { label: "Cut", hint: "Ctrl+X", divider: true, onSelect: () => h.onAction({ type: "cut" }) },
    { label: "Copy", hint: "Ctrl+C", onSelect: () => h.onAction({ type: "copy" }) },
  );
  if (one && !anyFolder && h.onCopyImage) items.push({ label: "Copy image", hint: "Ctrl+Alt+C", onSelect: h.onCopyImage });
  if (one && onlyFolders && h.onPasteInto) items.push({ label: "Paste into folder", onSelect: h.onPasteInto });
  items.push({ label: "Rename", hint: "F2", divider: true, onSelect: () => h.onAction({ type: "rename" }) });
  if (!anyFolder) items.push({ label: "Rename many…", hint: "Shift+F2", onSelect: () => h.onAction({ type: "renameMany" }) });
  items.push(
    { label: "Move to Recycle Bin", hint: "Delete", onSelect: () => h.onAction({ type: "recycle" }) },
    { label: "Delete permanently…", hint: "Shift+Delete", onSelect: () => h.onAction({ type: "delete" }) },
    { label: "Show in Explorer", divider: true, onSelect: h.onReveal },
    { label: "Properties", hint: "Alt+Enter", onSelect: h.onProperties },
  );
  return items;
}

interface Props extends ContextTargets, ContextHandlers {
  at: MenuAt;
  onClose(): void;
  /** Items for this kind of target (one image: Set as desktop background; one folder: Pin to sidebar), after the paths. */
  extraItems?: MenuItem[];
}

/** Right-click (or `Shift+F10` / Menu key) on a tile or in fullscreen. */
export default function ContextMenu({ count, folders, allRejected, recent, at, onClose, extraItems = [], ...h }: Props) {
  const noun = folders === 0 ? "files" : folders === count ? "folders" : "items";
  return (
    <Menu
      items={contextItems({ count, folders, allRejected, recent }, h, extraItems)}
      at={at}
      label={count === 1 ? (folders === 1 ? "Folder actions" : "File actions") : `Actions for ${count} ${noun}`}
      heading={count === 1 ? undefined : `${count} ${noun}`}
      onClose={onClose}
    />
  );
}

export interface BlankHandlers {
  onPaste(): void;
  onNewFolder(): void;
  onToggleHidden(): void;
  onRefresh(): void;
  onProperties(): void;
}

/**
 * Right-click on empty grid space: what Explorer offers there. `extraItems` (sort, select all, the
 * folder's path) go between Refresh and Properties.
 */
export function blankItems(showHidden: boolean, h: BlankHandlers, extraItems: MenuItem[] = []): MenuItem[] {
  return [
    { label: "Paste", hint: "Ctrl+V", onSelect: h.onPaste },
    { label: "New folder", hint: "Ctrl+Shift+N", onSelect: h.onNewFolder },
    { label: showHidden ? "Hide hidden files" : "Show hidden files", hint: "Ctrl+H", divider: true, onSelect: h.onToggleHidden },
    { label: "Refresh", hint: "F5", onSelect: h.onRefresh },
    ...extraItems,
    { label: "Properties", divider: true, onSelect: h.onProperties },
  ];
}

export function BlankMenu({
  at,
  showHidden,
  onClose,
  extraItems,
  ...h
}: BlankHandlers & { at: MenuAt; showHidden: boolean; onClose(): void; extraItems?: MenuItem[] }) {
  return <Menu items={blankItems(showHidden, h, extraItems)} at={at} label="Folder actions" onClose={onClose} />;
}
