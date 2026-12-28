import { useVirtualizer } from "@tanstack/react-virtual";
import { Fragment, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type Ref } from "react";
import { anchoredScrollTop, columnsFor, contentHeight, GAP, HEADING, resizedOffset, restoreOffset, rowCells, rowOf, rowsPerPage, rowTop, rowTotal, sectionRows, tileSize, tilesTop, zoomAnchor, type Geometry } from "../app/layout";
import { fileKeyAction, type FileAction } from "../app/fileKeys";
import { norm } from "../app/paths";
import { DRAG_THRESHOLD_PX } from "../fileops/dragTargets";
import { mediaInfo, setVisibleThumbs } from "../lib/api";
import { wantsSharpThumb } from "../lib/mediaUrl";
import { followIndex, moveSelection, NAV_KEYS, type NavKey } from "../lib/gridNav";
import type { Entry, FolderEntry, ViewState } from "../lib/types";
import { bandCells, bandRect, edgeScroll, type Point } from "./band";
import type { Section } from "./dateSections";
import { infoStore } from "./infoStore";
import type { BandBase } from "./useMarks";
import { clickAction, type Marks } from "./marks";
import Tile from "./Tile";
import { thumbOf, thumbStore } from "./thumbStore";

export interface GridProps {
  /** The folder view this grid belongs to (a pane): its thumbnail requests are that view's own. */
  viewId: string;
  /** False: the grid does not take the keyboard when it first shows (the other pane of two). */
  autoFocus?: boolean;
  items: { folders: FolderEntry[]; files: Entry[] };
  /** Date headings between the files (see dateSections.ts); none: one unbroken grid. */
  sections?: readonly Section[];
  viewState: ViewState;
  onOpenFile(index: number): void;
  onOpenFolder(path: string): void;
  onSelect(path: string): void;
  onScroll(offset: number): void;
  /** Transient status text (for example a failed Store link). */
  onMessage(text: string, error?: boolean): void;
  markMode: boolean;
  marks: Marks;
  /** Images with a stored edit not saved since its last change (a small dot on the tile). */
  edited: ReadonlySet<string>;
  onMark(path: string, mods: { shift: boolean; ctrl: boolean }): void;
  /** Ctrl+A: marks every file (entering mark mode). */
  onMarkAll(): void;
  /** Shift + arrow keys: marks the files from the range's start (else `from`) to `to`. */
  onMarkRange(from: string, to: string): void;
  onToggleMarkMode(): void;
  onExitMarkMode(): void;
  /** A rating, reject, tag or other file key; the app applies it to the target set. */
  onFileAction(action: FileAction): void;
  /** Right-click on a file or folder tile at window point (x, y). */
  onContextMenu(path: string, x: number, y: number): void;
  /** Right-click on empty grid space (Paste, New folder, …). */
  onBlankContextMenu?(x: number, y: number): void;
  /** A press on a file or folder tile that may become a drag. */
  onTilePress(path: string, e: React.PointerEvent): void;
  /** The file whose name is being edited (`F2`), or null. */
  renamingPath: string | null;
  onRename(path: string, newName: string): Promise<string | null>;
  onRenameCancel(): void;
  /** Image tiles show their names all the time, not only on hover. */
  showNames?: boolean;
  /** Lets the app return keyboard focus to the grid after using a button elsewhere. */
  handleRef?: Ref<GridHandle>;
  /**
   * Rubber band dragged from the space between tiles: `start` when it begins, `update` with the
   * files under it (Ctrl: added to the marks before it), `cancel` (Esc) puts the marks back.
   */
  band?: { start(): BandBase; update(base: BandBase, paths: string[], additive: boolean): void; cancel(base: BandBase): void };
}

/** Thumbnail and info requests follow scrolling at most this often (with a trailing call). */
const REQUEST_THROTTLE_MS = 100;
const SCROLL_REPORT_MS = 150;
/** Pointer travel (px) before a press beside the tiles becomes a rubber band. */
const BAND_START_PX = 4;
/** Media info is asked for in chunks this big. */
const INFO_CHUNK = 200;

type Cell = { type: "folder" | "file"; entry: Entry | FolderEntry };

export interface GridHandle {
  focus(): void;
  /** Scrolls the cell of `path` into view (the list as it is drawn now). */
  reveal(path: string): void;
}

export default function Grid({ viewId, autoFocus, items, sections, viewState, onOpenFile, onOpenFolder, onSelect, onScroll, onMessage, markMode, marks, edited, onMark, onMarkAll, onMarkRange, onToggleMarkMode, onExitMarkMode, onFileAction, onContextMenu, onBlankContextMenu, onTilePress, renamingPath, onRename, onRenameCancel, showNames, handleRef, band }: GridProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });

  const tile = tileSize(viewState.thumbSize);
  const rowHeight = tile + GAP;
  const columns = columnsFor(size.width - 2 * GAP, tile);

  const cells = useMemo<Cell[]>(
    () => [
      ...items.folders.map((entry) => ({ type: "folder" as const, entry })),
      ...items.files.map((entry) => ({ type: "file" as const, entry })),
    ],
    [items],
  );
  // Path -> index, built once per list (selection lookups are O(1), not a scan per key press).
  const indexOf = useMemo(() => {
    const m = new Map<string, number>();
    cells.forEach((c, i) => m.set(norm(c.entry.path), i));
    return m;
  }, [cells]);
  const folderCount = items.folders.length;
  // Folders come first, above the first heading.
  const rows = useMemo(
    () => (sections && sections.length > 0 ? sectionRows(cells.length, sections.map((s) => s.start + folderCount), tile, columns) : undefined),
    [sections, cells.length, folderCount, tile, columns],
  );
  const shape = useMemo<Geometry>(() => ({ tile, columns, rows }), [tile, columns, rows]);
  const rowCount = rowTotal(cells.length, shape);

  const selectedIndex = viewState.selectedPath ? (indexOf.get(norm(viewState.selectedPath)) ?? -1) : -1;

  // --- the selection follows a file that left the list (deleted, moved, filtered out) ---
  const lastSelection = useRef<{ path: string; index: number } | null>(null);
  useEffect(() => {
    const sel = viewState.selectedPath;
    if (selectedIndex >= 0 && sel) {
      lastSelection.current = { path: sel, index: selectedIndex };
      return;
    }
    const last = lastSelection.current;
    // Only a selection that was in the list and vanished moves; a path the list does not have
    // yet (a file just renamed, not yet reported by the watcher) is left alone.
    if (!sel || !last || last.path !== sel) return;
    const next = followIndex(last.index, cells.length);
    lastSelection.current = null;
    if (next >= 0) onSelect(cells[next].entry.path);
  }, [cells, selectedIndex, viewState.selectedPath, onSelect]);

  // --- measure the scroll container before the first paint ---
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const measure = () => setSize({ width: el.clientWidth, height: el.clientHeight });
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const virtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => scrollRef.current,
    estimateSize: (i) => (rows && rows.headings[i] >= 0 ? HEADING + rowHeight : rowHeight),
    overscan: Math.max(2, Math.ceil(size.height / rowHeight)), // about one screen of rows each side
    paddingStart: GAP,
    paddingEnd: GAP,
    initialOffset: viewState.scrollOffset,
  });

  const revealRef = useRef({ indexOf, shape, virtualizer });
  revealRef.current = { indexOf, shape, virtualizer };
  useImperativeHandle(
    handleRef,
    () => ({
      focus: () => scrollRef.current?.focus({ preventScroll: true }),
      reveal: (path: string) => {
        const { indexOf: map, shape: g, virtualizer: v } = revealRef.current;
        const i = map.get(norm(path));
        if (i !== undefined) v.scrollToIndex(rowOf(i, g), { align: "auto" });
      },
    }),
    [],
  );

  /** The saved scroll offset and selection were applied (after the first real layout). */
  const restored = useRef(false);

  // --- keep the same files in view when the tile size, the column count, the headings or the height change ---
  // Leaving the viewer changes the height just after the grid is back: the tab strip returns, and
  // the window leaves fullscreen or the small player. The file just open must stay on screen.
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const geometry = useRef<Geometry & { scrollTop: number; height: number }>({ ...shape, scrollTop: viewState.scrollOffset, height: size.height });
  /** The list as it was last drawn: how many cells, and which one was selected. */
  const drawn = useRef({ count: cells.length, selected: selectedIndex });
  const selectedRef = useRef(selectedIndex);
  selectedRef.current = selectedIndex;
  useLayoutEffect(() => {
    const el = scrollRef.current;
    const prev = geometry.current;
    const selected = selectedRef.current;
    virtualizer.measure();
    if (!el) return;
    const resized = prev.tile !== tile || prev.columns !== columns;
    if (!resized && prev.rows === rows) {
      if (restored.current && prev.height !== size.height) {
        if (selected >= 0) {
          const top = resizedOffset(prev.scrollTop, prev.height, size.height, rowTop(selected, shape), tile);
          if (top !== prev.scrollTop) el.scrollTop = top;
        }
        geometry.current = { ...shape, scrollTop: el.scrollTop, height: size.height };
      }
      return;
    }
    // The pointer is what a zoom keeps still; a resized window or new headings keep the selected file.
    const at = prev.tile === tile ? null : pointer.current;
    const was = drawn.current;
    let anchor = restored.current ? zoomAnchor(prev.scrollTop, prev.height, prev, was.count, was.selected, at) : null;
    const onSelected = at === null && selected >= 0 && anchor?.index === was.selected;
    // The headings alone moved (dates arrived, files came or went): only a selection on screen is held.
    if (!resized && !!prev.rows === !!rows && !onSelected) anchor = null;
    if (anchor && cells.length > 0) {
      // The selected file may sit at another index in the new order.
      const index = onSelected ? selected : Math.min(anchor.index, cells.length - 1);
      const top = anchoredScrollTop({ ...anchor, index }, shape);
      el.scrollTop = onSelected ? restoreOffset(top, size.height, rowTop(selected, shape), tile) : top;
    }
    geometry.current = { ...shape, scrollTop: el.scrollTop, height: size.height };
    // Only the geometry decides; the list and selection are read as they are now.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shape, size.height, virtualizer]);
  useLayoutEffect(() => {
    drawn.current = { count: cells.length, selected: selectedIndex };
  }, [cells.length, selectedIndex]);

  // --- restore scroll offset and selection once, after the first real layout ---
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el || restored.current || size.width <= 0) return;
    restored.current = true;
    // Computed from the saved offset, not from virtualizer state (which lags until the scroll event).
    el.scrollTop =
      selectedIndex >= 0
        ? restoreOffset(viewState.scrollOffset, size.height, rowTop(selectedIndex, shape), tile)
        : viewState.scrollOffset;
    geometry.current = { ...shape, scrollTop: el.scrollTop, height: size.height };
    if (autoFocus !== false) el.focus({ preventScroll: true });
  }, [size.width, size.height, viewState.scrollOffset, selectedIndex, shape, tile]);

  // --- report the scroll offset when scrolling pauses (and on unmount) ---
  const lastOffset = useRef(viewState.scrollOffset);
  const reportTimer = useRef<number | undefined>(undefined);
  const onScrollRef = useRef(onScroll);
  onScrollRef.current = onScroll;
  const handleScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el || !restored.current) return;
    lastOffset.current = el.scrollTop;
    geometry.current.scrollTop = el.scrollTop;
    window.clearTimeout(reportTimer.current);
    reportTimer.current = window.setTimeout(() => onScrollRef.current(lastOffset.current), SCROLL_REPORT_MS);
  }, []);
  useEffect(
    () => () => {
      if (reportTimer.current !== undefined) {
        window.clearTimeout(reportTimer.current);
        onScrollRef.current(lastOffset.current);
      }
    },
    [],
  );

  // --- thumbnails and media info for what is on screen (plus half a screen), while scrolling ---
  const range = virtualizer.range;
  const margin = Math.ceil(size.height / rowHeight / 2);
  // A cleared thumbnail cache (Settings > Storage) asks for the visible thumbs again.
  const thumbClears = useSyncExternalStore(thumbStore.subscribe, thumbStore.clears);
  const firstRow = range ? Math.max(0, range.startIndex - margin) : 0;
  const lastRow = range ? Math.min(rowCount - 1, range.endIndex + margin) : -1;
  const wantedFrom = rowCells(firstRow, shape, cells.length)[0];
  const wantedTo = lastRow < 0 ? -1 : rowCells(lastRow, shape, cells.length)[1] - 1;
  const visibleFrom = range ? rowCells(range.startIndex, shape, cells.length)[0] : 0;
  const visibleTo = range ? rowCells(range.endIndex, shape, cells.length)[1] - 1 : -1;
  const onMessageRef = useRef(onMessage);
  onMessageRef.current = onMessage;
  const request = useRef({ cells, wantedFrom, wantedTo, visibleFrom, visibleTo, viewId });
  request.current = { cells, wantedFrom, wantedTo, visibleFrom, visibleTo, viewId };
  const throttle = useRef<{ timer: number | undefined; last: number }>({ timer: undefined, last: 0 });
  const sendRequests = useCallback(() => {
    const { cells: cs, wantedFrom: from, wantedTo: to, visibleFrom: vFrom, visibleTo: vTo, viewId: view } = request.current;
    throttle.current.last = performance.now();
    if (to < from) return;
    // On screen first, then the margin below, then above.
    const order: number[] = [];
    for (let i = Math.max(from, vFrom); i <= Math.min(to, vTo); i++) order.push(i);
    for (let i = vTo + 1; i <= to; i++) order.push(i);
    for (let i = vFrom - 1; i >= from; i--) order.push(i);
    const thumbs: string[] = [];
    const infos: { path: string; size: number; modifiedMs: number }[] = [];
    for (const i of order) {
      const c = cs[i];
      if (!c) continue;
      const s = thumbOf(c.entry);
      if (!s.ready && !s.error) thumbs.push(c.entry.path);
      if (c.type === "file" && infoStore.wanted(c.entry.path)) {
        const e = c.entry as Entry;
        infos.push({ path: e.path, size: e.size, modifiedMs: e.modifiedMs });
      }
    }
    // Always sent (also empty): work for rows scrolled past falls back to the background.
    setVisibleThumbs(view, thumbs).catch((e) => {
      console.error("set_visible_thumbs failed", e);
      onMessageRef.current("Couldn't request thumbnails.", true);
    });
    for (let k = 0; k < infos.length; k += INFO_CHUNK) {
      const chunk = infos.slice(k, k + INFO_CHUNK);
      const paths = chunk.map((c) => c.path);
      infoStore.asking(paths);
      mediaInfo(chunk).then(
        (list) => infoStore.setMany(list),
        (e) => {
          console.error("media_info failed", e);
          infoStore.failed(paths);
        },
      );
    }
  }, []);
  useEffect(() => {
    const t = throttle.current;
    window.clearTimeout(t.timer);
    const wait = Math.max(0, REQUEST_THROTTLE_MS - (performance.now() - t.last));
    // A trailing call always follows the last change; during a long scroll one goes out every 100 ms.
    t.timer = window.setTimeout(sendRequests, wait);
  }, [cells, wantedFrom, wantedTo, sendRequests, thumbClears]);
  useEffect(() => () => window.clearTimeout(throttle.current.timer), []);

  // --- a tile being renamed (a new folder may appear outside the view) is scrolled into view ---
  const renamingIndex = renamingPath === null ? -1 : cells.findIndex((c) => c.entry.path === renamingPath);
  useEffect(() => {
    if (renamingIndex >= 0) virtualizer.scrollToIndex(rowOf(renamingIndex, shape), { align: "auto" });
  }, [renamingIndex, shape, virtualizer]);

  // --- actions (stable so memoized tiles do not re-render) ---
  const cellsRef = useRef(cells);
  cellsRef.current = cells;
  const select = useCallback((i: number) => onSelect(cellsRef.current[i].entry.path), [onSelect]);
  const open = useCallback(
    (i: number) => {
      const c = cellsRef.current[i];
      if (!c) return;
      if (c.type === "folder") onOpenFolder(c.entry.path);
      else onOpenFile(i - folderCount);
    },
    [onOpenFolder, onOpenFile, folderCount],
  );

  const markModeRef = useRef(markMode);
  markModeRef.current = markMode;
  const activate = useCallback(
    (i: number, mods: { shift: boolean; ctrl: boolean }) => {
      const c = cellsRef.current[i];
      if (!c) return;
      switch (clickAction(c.type, markModeRef.current, mods.ctrl)) {
        case "mark":
          select(i);
          onMark(c.entry.path, mods);
          break;
        case "open":
          open(i);
          break;
        case "none":
          break;
      }
    },
    [select, open, onMark],
  );

  const onContextRef = useRef(onContextMenu);
  onContextRef.current = onContextMenu;
  /** Right-click on a tile: selects it (outside mark mode, or a folder) and opens its menu. */
  const context = useCallback(
    (i: number, x: number, y: number) => {
      const c = cellsRef.current[i];
      if (!c) return;
      if (!markModeRef.current || c.type === "folder") select(i);
      onContextRef.current(c.entry.path, x, y);
    },
    [select],
  );

  const onPressRef = useRef(onTilePress);
  onPressRef.current = onTilePress;
  // --- rubber band: drag from the gaps, the margin or below the last row to mark many files; ---
  // --- with Ctrl held at the press it starts anywhere, also on a tile, and adds to the marks ---
  const bandProps = useRef(band);
  bandProps.current = band;
  const press = useCallback((i: number, e: React.PointerEvent) => {
    // Ctrl + press is a mark (click) or a band (drag, see onPointerDown), never a file drag.
    if (e.button === 0 && e.ctrlKey && bandProps.current) return;
    const c = cellsRef.current[i];
    if (c) onPressRef.current(c.entry.path, e);
  }, []);
  const bandState = useRef<{
    base: BandBase | null;
    start: Point;
    startClient: Point;
    client: Point;
    additive: boolean;
    last: string;
    frame: number;
    /** Pressed on a tile (with Ctrl): a click until it has moved as far as a file drag needs. */
    onTile: boolean;
  } | null>(null);
  /** A press on a tile became a band: the click its release gives must not open or mark a tile. */
  const bandClick = useRef(false);
  const bandEl = useRef<HTMLDivElement>(null);
  const bandGeometry = useRef<Geometry>(shape);
  bandGeometry.current = shape;
  const [banding, setBanding] = useState(false);
  const contentPoint = (client: Point): Point => {
    const el = scrollRef.current!;
    const r = el.getBoundingClientRect();
    return { x: client.x - r.left, y: client.y - r.top + el.scrollTop };
  };
  const updateBand = () => {
    const b = bandState.current;
    const el = scrollRef.current;
    if (!b?.base || !el) return;
    const cur = contentPoint(b.client);
    const r = bandRect(b.start, cur);
    const s = bandEl.current?.style;
    if (s) {
      s.left = `${r.left}px`;
      s.top = `${r.top}px`;
      s.width = `${r.right - r.left}px`;
      s.height = `${r.bottom - r.top}px`;
    }
    const cs = cellsRef.current;
    const hits = bandCells(b.start, cur, bandGeometry.current, cs.length)
      .filter((i) => cs[i].type === "file")
      .map((i) => cs[i].entry.path);
    const key = hits.join("\n");
    if (key === b.last) return;
    b.last = key;
    bandProps.current?.update(b.base, hits, b.additive);
  };
  const updateBandRef = useRef(updateBand);
  updateBandRef.current = updateBand;
  useLayoutEffect(() => {
    if (banding) updateBandRef.current();
  }, [banding]);
  const endBand = (cancel: boolean) => {
    const b = bandState.current;
    if (!b) return;
    cancelAnimationFrame(b.frame);
    bandState.current = null;
    setBanding(false);
    if (cancel && b.base) bandProps.current?.cancel(b.base);
  };
  useEffect(() => () => cancelAnimationFrame(bandState.current?.frame ?? 0), []);
  /** While the band is dragged, the grid scrolls when the pointer nears its top or bottom edge. */
  const bandTick = () => {
    const b = bandState.current;
    const el = scrollRef.current;
    if (!b?.base || !el) return;
    const d = edgeScroll(b.client.y - el.getBoundingClientRect().top, el.clientHeight);
    if (d !== 0) {
      el.scrollTop += d;
      updateBandRef.current();
    }
    b.frame = requestAnimationFrame(bandTickRef.current);
  };
  const bandTickRef = useRef(bandTick);
  bandTickRef.current = bandTick;
  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    bandClick.current = false;
    if (e.button !== 0 || !bandProps.current || cells.length === 0) return;
    const target = e.target as HTMLElement;
    const onTile = target.closest(".tile") !== null;
    // Without Ctrl, tiles open, mark or drag; so does a button inside a tile with it.
    if (onTile && (!e.ctrlKey || target.closest("button"))) return;
    const el = e.currentTarget;
    if (e.clientX - el.getBoundingClientRect().left >= el.clientWidth) return; // the scrollbar
    const client = { x: e.clientX, y: e.clientY };
    bandState.current = { base: null, start: contentPoint(client), startClient: client, client, additive: e.ctrlKey, last: "", frame: 0, onTile };
    // A press on a tile is captured only once it is a band: until then its click belongs to the tile.
    if (!onTile) el.setPointerCapture(e.pointerId);
  };
  const onBandMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const b = bandState.current;
    if (!b) return;
    if (!b.base && (e.buttons & 1) === 0) {
      // The button went up where the grid did not hear it (outside the window, before the band began).
      bandState.current = null;
      return;
    }
    b.client = { x: e.clientX, y: e.clientY };
    if (!b.base) {
      const far = b.onTile ? DRAG_THRESHOLD_PX : BAND_START_PX;
      if (Math.hypot(b.client.x - b.startClient.x, b.client.y - b.startClient.y) < far || !bandProps.current) return;
      if (b.onTile) {
        e.currentTarget.setPointerCapture(e.pointerId);
        bandClick.current = true;
      }
      b.base = bandProps.current.start();
      setBanding(true);
      b.frame = requestAnimationFrame(bandTickRef.current);
    }
    updateBand();
  };

  /** The button is up: the band ends, and the click this release gives (if any) has passed by the next task. */
  const onBandRelease = () => {
    endBand(false);
    if (bandClick.current) window.setTimeout(() => (bandClick.current = false), 0);
  };

  const isField = (t: EventTarget) => {
    const tag = (t as HTMLElement).tagName;
    return tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA";
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape" && bandState.current?.base) {
      e.preventDefault();
      endBand(true);
      return;
    }
    const ctrl = e.ctrlKey || e.metaKey;
    if (ctrl && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "a" && !isField(e.target)) {
      e.preventDefault();
      if (!markMode) onToggleMarkMode();
      onMarkAll();
      return;
    }
    // Ctrl+Space: mark or unmark the selected file.
    if (ctrl && !e.altKey && !e.shiftKey && e.key === " " && !isField(e.target)) {
      e.preventDefault();
      const c = cells[selectedIndex];
      if (c?.type === "file") onMark(c.entry.path, { shift: false, ctrl: true });
      return;
    }
    const fileAction = fileKeyAction(e.nativeEvent, e.target as HTMLElement);
    if (fileAction) {
      e.preventDefault();
      onFileAction(fileAction);
      return;
    }
    if (ctrl || e.altKey) return;
    if (NAV_KEYS.has(e.key)) {
      e.preventDefault();
      const next = moveSelection(selectedIndex, e.key as NavKey, columns, cells.length, rowsPerPage(size.height, tile), rows?.starts);
      if (next < 0) return;
      virtualizer.scrollToIndex(rowOf(next, shape), { align: "auto" });
      // Shift + arrows (Home, End, Page keys) mark the range of files, as in Explorer.
      const from = cells[selectedIndex];
      const to = cells[next];
      if (e.shiftKey && from?.type === "file" && to?.type === "file") onMarkRange(from.entry.path, to.entry.path);
      if (next !== selectedIndex) select(next);
    } else if (e.shiftKey) {
      return;
    } else if (e.key === " " && markMode && cells[selectedIndex]?.type === "file" && !isField(e.target)) {
      // Space marks or unmarks the selected file while marking.
      e.preventDefault();
      onMark(cells[selectedIndex].entry.path, { shift: false, ctrl: true });
    } else if (e.key === "Escape" && markMode) {
      e.preventDefault();
      onExitMarkMode();
    } else if (e.key === "e" || e.key === "E") {
      if (isField(e.target)) return;
      e.preventDefault();
      onToggleMarkMode();
    } else if (e.key === "Enter" && selectedIndex >= 0) {
      e.preventDefault();
      open(selectedIndex);
    }
  };

  const drawnRows = virtualizer.getVirtualItems();
  // Large tiles on a high-DPI screen: images load a sharp thumbnail as well.
  const sharp = wantsSharpThumb(tile, window.devicePixelRatio);
  const activeId =
    selectedIndex >= 0 && drawnRows.some((r) => r.index === rowOf(selectedIndex, shape))
      ? `tile-${selectedIndex}`
      : undefined;

  return (
    <div
      ref={scrollRef}
      className={showNames ? "grid-scroll names" : "grid-scroll"}
      role="listbox"
      aria-label="Folder contents"
      aria-multiselectable={markMode || undefined}
      aria-activedescendant={activeId}
      tabIndex={0}
      onKeyDown={onKeyDown}
      onScroll={() => {
        handleScroll();
        if (bandState.current?.base) updateBand();
      }}
      onPointerDown={onPointerDown}
      onPointerMove={(e) => {
        const r = e.currentTarget.getBoundingClientRect();
        pointer.current = { x: e.clientX - r.left, y: e.clientY - r.top };
        onBandMove(e);
      }}
      onPointerUp={onBandRelease}
      onPointerCancel={onBandRelease}
      onLostPointerCapture={onBandRelease}
      onClickCapture={(e) => {
        if (!bandClick.current) return;
        bandClick.current = false;
        e.stopPropagation();
      }}
      onPointerLeave={() => (pointer.current = null)}
      onContextMenu={(e) => {
        // Tiles handle their own right-click (and prevent the default).
        if (e.defaultPrevented || !onBlankContextMenu) return;
        e.preventDefault();
        onBlankContextMenu(e.clientX, e.clientY);
      }}
    >
      {cells.length === 0 ? (
        <p className="grid-empty">Nothing to show here.</p>
      ) : (
        <div className="grid-inner" style={{ height: contentHeight(cells.length, shape) }}>
          {banding && <div ref={bandEl} className="grid-band" aria-hidden="true" />}
          {drawnRows.map((row) => {
            const [start, end] = rowCells(row.index, shape, cells.length);
            const top = tilesTop(row.index, shape);
            const heading = rows ? rows.headings[row.index] : -1;
            return (
              <Fragment key={row.key}>
                {heading >= 0 && sections && (
                  <div className="grid-heading" role="presentation" style={{ transform: `translateY(${top - HEADING}px)`, height: HEADING }}>
                    {sections[heading].label}
                  </div>
                )}
                <div
                  className="grid-row"
                  style={{
                    transform: `translateY(${top}px)`,
                    height: tile,
                    gridTemplateColumns: `repeat(${columns}, ${tile}px)`,
                  }}
                >
                  {cells.slice(start, end).map((item, k) => (
                    <Tile
                      key={item.entry.path}
                      id={`tile-${start + k}`}
                      index={start + k}
                      entry={item.entry}
                      isFolder={item.type === "folder"}
                      selected={start + k === selectedIndex}
                      marked={marks.set.has(item.entry.path)}
                      edited={edited.has(item.entry.path)}
                      onActivate={activate}
                      onContext={context}
                      onPress={press}
                      renaming={renamingPath !== null && item.entry.path === renamingPath}
                      onRename={onRename}
                      onRenameCancel={onRenameCancel}
                      onMessage={onMessage}
                      sharp={sharp}
                    />
                  ))}
                </div>
              </Fragment>
            );
          })}
        </div>
      )}
    </div>
  );
}
