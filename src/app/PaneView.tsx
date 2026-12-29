import { useMemo, type PointerEvent as ReactPointerEvent } from "react";
import { dateSections } from "../grid/dateSections";
import Grid from "../grid/Grid";
import MarkBar from "../grid/MarkBar";
import { markedText } from "../grid/status";
import { realFolder } from "../library/searchView";
import type { DateSplit } from "../lib/types";
import type { FileAction } from "./fileKeys";
import { baseName } from "./shellRules";
import type { Pane } from "./usePane";

interface Props {
  pane: Pane;
  /** The pane the top bar, the keys, the status line and Paste act on. */
  active: boolean;
  /** Shown beside another pane: it gets a header naming its folder. */
  split: boolean;
  side: "left" | "right";
  /** A press or keyboard focus inside the pane makes it the active one. */
  onActivate(): void;
  onOpenFile(index: number): void;
  /** Middle-click on a folder tile. */
  onOpenInNewTab(path: string): void;
  onMessage(text: string, error?: boolean): void;
  onFileAction(action: FileAction): void;
  onContextMenu(path: string, x: number, y: number): void;
  onBlankContextMenu(x: number, y: number): void;
  onTilePress(path: string, e: ReactPointerEvent): void;
  /** The file being renamed (only the active pane shows the field). */
  renamingPath: string | null;
  onRename(path: string, newName: string): Promise<string | null>;
  onRenameCancel(): void;
  showNames: boolean;
  /** Date headings in a folder sorted by a date. */
  splitDates: DateSplit;
  /** Edit the marked images. */
  onEditMarked(): void;
}

/** The folder tile under a mouse event, if any (folder tiles are the grid's drop targets). */
function folderTileAt(target: EventTarget | null): string | null {
  const tile = (target as HTMLElement | null)?.closest?.<HTMLElement>(".tile.folder[data-drop-path]");
  return tile?.dataset.dropPath ?? null;
}

/**
 * One folder pane on screen: its grid and its mark bar (and, beside another pane, a header with
 * its folder). Everything it shows comes from its `usePane`; file actions are the tab's.
 */
export default function PaneView(p: Props) {
  const { pane } = p;
  const { listing, viewState, items, markControls, taken } = pane;
  const sort = viewState?.sort ?? "name";
  const sections = useMemo(
    () => dateSections(items.files, sort, p.splitDates, taken.get),
    // The dates themselves are read through `taken.get`; `version` says when there are new ones.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [items.files, sort, p.splitDates, taken.version],
  );
  if (!listing || !viewState) {
    // The other pane of a split whose folder is still being listed (or could not be).
    return <section className="pane" data-side={p.side} aria-busy="true" />;
  }
  const folder = realFolder(listing.path);
  const name = pane.searchLabel ? `Search: ${pane.searchLabel}` : baseName(listing.path) || listing.path;
  const cancelMarks = () => {
    markControls.reset();
    pane.gridHandle.current?.focus();
  };
  return (
    <section
      className={`pane${p.active ? " active" : ""}`}
      data-side={p.side}
      aria-label={p.split ? `${p.side === "left" ? "Left" : "Right"} pane: ${name}` : undefined}
      aria-current={p.split && p.active ? "true" : undefined}
      // Dragged files dropped anywhere in the pane go into its folder (its folder tiles still take
      // their own). Alone, the pane is "here" for files from Explorer (useExplorerDrop).
      data-drop-path={folder ?? undefined}
      data-drop-self={folder && !p.split ? "" : undefined}
      onPointerDownCapture={p.active ? undefined : p.onActivate}
      onFocusCapture={p.active ? undefined : p.onActivate}
      onMouseDown={(e) => {
        // No autoscroll cursor on a middle-click.
        if (e.button === 1) e.preventDefault();
      }}
      onAuxClick={(e) => {
        if (e.button !== 1) return;
        const path = folderTileAt(e.target);
        if (path !== null) p.onOpenInNewTab(path);
      }}
    >
      {p.split && (
        <header className="pane-head" title={folder ?? name}>
          <span className="pane-name">{name}</span>
        </header>
      )}
      {pane.away ? (
        // Nothing of the folder's path is there (its drive is unplugged): the pane keeps its place
        // and lists the folder again when it is back (usePane's `away`).
        <div className="pane-away" role="status">
          <p className="pane-away-title">{name} is not available</p>
          <p className="pane-away-path">{pane.away}</p>
          <p className="pane-away-hint">It shows here again when its drive or folder is back.</p>
          <button type="button" className="btn" onClick={pane.recheckAway}>
            Try again
          </button>
        </div>
      ) : (
        <Grid
          key={listing.path}
          viewId={pane.view}
          autoFocus={p.active}
          items={items}
          sections={sections}
          viewState={viewState}
          onOpenFile={p.onOpenFile}
          onOpenFolder={(path) => void pane.openTo(path, "push")}
          onSelect={pane.onSelectPath}
          onScroll={(offset) => pane.onScrollOffset(listing.path, offset)}
          onMessage={p.onMessage}
          markMode={markControls.markMode}
          marks={markControls.marks}
          edited={pane.editedPaths}
          onMark={markControls.mark}
          onMarkAll={markControls.markAll}
          onMarkRange={markControls.extend}
          onToggleMarkMode={markControls.toggleMode}
          onExitMarkMode={markControls.reset}
          onFileAction={p.onFileAction}
          onContextMenu={p.onContextMenu}
          onBlankContextMenu={folder ? p.onBlankContextMenu : undefined}
          onTilePress={p.onTilePress}
          renamingPath={p.active ? p.renamingPath : null}
          onRename={p.onRename}
          onRenameCancel={p.onRenameCancel}
          showNames={p.showNames}
          handleRef={pane.gridHandle}
          band={{ start: markControls.bandStart, update: markControls.band, cancel: markControls.bandCancel }}
        />
      )}
      {markControls.markMode && (
        <MarkBar label={markedText(pane.markedVisible.length, pane.markedBytes, pane.markedFolders)} editCount={pane.markedImages.length} onEdit={p.onEditMarked} onCancel={cancelMarks} />
      )}
    </section>
  );
}
