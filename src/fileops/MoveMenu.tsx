import { folderName } from "./batch";
import Menu, { type MenuAt, type MenuItem } from "./Menu";
import { itemsText } from "./renameModel";

export type TransferKind = "move" | "copy";

export interface MoveHandlers {
  /** Runs the batch into `target`. */
  onTarget(kind: TransferKind, target: string): void;
  /** "Choose folder…": picker, then the batch. */
  onChoose(kind: TransferKind): void;
  onQuickFolders(): void;
  /** "New folder…" (moves only): a new folder in the open folder, named first. */
  onNewFolder?(): void;
}

/** The 8 most recent targets, then "New folder…" (moves), "Choose folder…" and "Quick folders…". */
export function moveMenuItems(kind: TransferKind, recent: string[], h: MoveHandlers): MenuItem[] {
  const newFolder: MenuItem[] =
    kind === "move" && h.onNewFolder ? [{ label: "New folder…", divider: recent.length > 0, onSelect: h.onNewFolder }] : [];
  return [
    ...recent.slice(0, 8).map((t) => ({ label: folderName(t), hint: t, title: t, onSelect: () => h.onTarget(kind, t) })),
    ...newFolder,
    { label: "Choose folder…", divider: newFolder.length === 0 && recent.length > 0, onSelect: () => h.onChoose(kind) },
    { label: "Quick folders…", onSelect: h.onQuickFolders },
  ];
}

interface Props extends MoveHandlers {
  kind: TransferKind;
  count: number;
  /** How many of the targets are folders. */
  folders?: number;
  recent: string[];
  at: MenuAt;
  onClose(): void;
}

/** `M` (Move to) and `C` (Copy to). */
export default function MoveMenu({ kind, count, folders = 0, recent, at, onClose, ...h }: Props) {
  const label = kind === "move" ? "Move to" : "Copy to";
  return (
    <Menu
      items={moveMenuItems(kind, recent, h)}
      at={at}
      label={label}
      heading={`${label} — ${itemsText(count, folders)}`}
      onClose={onClose}
    />
  );
}
