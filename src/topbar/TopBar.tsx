import { MAX_TILE, MIN_TILE, tileSize } from "../app/layout";
import { useEffect, useRef, useState, type Ref } from "react";
import { splitPath } from "../app/paths";
import { isSearchPath, queryLabel, queryOf } from "../library/searchView";
import type { Filter, RatingFilter, SortKey, TagCount, ViewState } from "../lib/types";
import { BackIcon, FolderIcon, MoreIcon, PanesIcon, PrivateIcon, SidebarIcon, SortAscIcon, SortDescIcon, UpIcon } from "./icons";
import Menu, { type MenuAt, type MenuItem } from "../fileops/Menu";
import AddressBar from "./AddressBar";

export interface TopBarProps {
  folder: string;
  viewState: ViewState;
  query: string;
  onNavigate(path: string): void;
  onBack(): void;
  onUp(): void;
  onPick(): void;
  onQuery(q: string): void;
  /** Enter or ↓ in the name search: select the first match and move to the grid. */
  onSubmitSearch(): void;
  onViewState(patch: Partial<ViewState>): void;
  canBack: boolean;
  canUp: boolean;
  markMode: boolean;
  onToggleMarkMode(): void;
  /** Private mode: the window is black in screenshots, recordings and screen sharing. */
  privateWindow: boolean;
  onTogglePrivate(): void;
  /** Hidden files and folders are listed. */
  showHidden: boolean;
  onToggleHidden(): void;
  /** Image tiles show their names all the time. */
  showNames: boolean;
  onToggleNames(): void;
  /** ⋯ → Split by date: date headings in the grid. */
  splitDatesMenu: MenuItem;
  /** Opens Windows' Default apps page on Lumen. */
  onSetDefault(): void;
  onShowShortcuts(): void;
  /** Opens Settings (Ctrl+,). */
  onSettings(): void;
  /** Duplicate photos in the open folder. */
  onFindDuplicates(): void;
  /** The photos of the open folder on a map; without it (off in Settings) there is no menu item. */
  onPhotoMap?(): void;
  /** Whether Delete asks before moving files to the Recycle Bin (null: not known yet). */
  askBeforeDelete?: boolean | null;
  onToggleAskBeforeDelete?(): void;
  /** ⋯ → File history: the journal of moves, copies, renames and deletes. */
  onFileHistory?(): void;
  /**
   * The editor is open: folder navigation (Back, Up, Open, the breadcrumb) and the Edit chip are
   * off. Changing folders would switch the allowed folder under the editor (its last store would
   * be refused) and the chip would toggle a mark mode nobody can see. Leave the editor first.
   */
  locked?: boolean;
  /** Lets the global Ctrl+F shortcut focus the search box. */
  searchRef?: Ref<HTMLInputElement>;
  /** A library search is shown: the breadcrumb reads "Search: <label>". */
  searchLabel?: string | null;
  /** Opens "Search library" (Ctrl+Shift+F). */
  onSearchLibrary(): void;
  /** The breadcrumb is a text field (Ctrl+L, Alt+D, F4). */
  editingAddress: boolean;
  /** `refocus`: the grid takes the keyboard focus back (the bar closed with Esc or Enter). */
  onEditAddress(editing: boolean, refocus?: boolean): void;
  /** Goes to a typed address; false when nothing is there. */
  onSubmitAddress(text: string): Promise<boolean>;
  /** The folders behind Back, newest first (the Back button's right-click menu). */
  backMenu(): { path: string; steps: number }[];
  onBackTo(steps: number): void;
  /** The places sidebar is shown (Ctrl+B). */
  sidebarOpen: boolean;
  onToggleSidebar(): void;
  isPinned(path: string): boolean;
  /** Tags of the open folder's files for the tag filter; null in a search view. */
  folderTags: TagCount[] | null;
  /** Asks for the folder's tags again (when the tag list is opened). */
  onRefreshTags(): void;
  /** Pins or unpins a folder in the sidebar (Ctrl+D for the open one). */
  onTogglePin(path: string): void;
  /** Opens a folder in a new tab behind this one (middle-click on a path segment, and its menu). */
  onOpenInNewTab?(path: string): void;
  /** The tab shows two folders side by side (F3). Without `onToggleSplit` there is no button. */
  split?: boolean;
  /** The window is wide enough for two panes. */
  canSplit?: boolean;
  onToggleSplit?(): void;
}

const FILTERS: { value: Filter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "image", label: "Images" },
  { value: "video", label: "Video" },
  { value: "audio", label: "Audio" },
];
const SORTS: { value: SortKey; label: string }[] = [
  { value: "name", label: "Name" },
  { value: "modified", label: "Date modified" },
  { value: "taken", label: "Date taken" },
  { value: "size", label: "Size" },
  { value: "type", label: "Type" },
  { value: "rating", label: "Rating" },
];
const RATING_FILTERS: { value: RatingFilter; label: string }[] = [
  { value: "any", label: "Any rating" },
  { value: "1", label: "★ 1+" },
  { value: "2", label: "★ 2+" },
  { value: "3", label: "★ 3+" },
  { value: "4", label: "★ 4+" },
  { value: "5", label: "★ 5+" },
  { value: "rejected", label: "Rejected" },
  { value: "unrated", label: "Unrated" },
];

export default function TopBar(p: TopBarProps) {
  const { viewState: vs } = p;
  const [moreOpen, setMoreOpen] = useState(false);
  const moreRef = useRef<HTMLButtonElement>(null);
  const moreAt = () => {
    const r = moreRef.current?.getBoundingClientRect();
    return r ? { x: r.left, y: r.bottom + 4 } : null;
  };
  const crumbs = p.searchLabel ? [] : splitPath(p.folder);
  const locked = !!p.locked;
  const lockedTitle = (t: string) => (locked ? `${t} (close the editor first)` : t);
  const crumbsRef = useRef<HTMLOListElement>(null);
  const [menu, setMenu] = useState<{ label: string; at: MenuAt; items: MenuItem[] } | null>(null);
  const lastName = (path: string) => path.replace(/\\+$/, "").split("\\").pop() || path;
  const openBackMenu = (at: MenuAt) => {
    const list = p.backMenu();
    if (locked || list.length === 0) return;
    setMenu({
      label: "Recent locations",
      at,
      items: list.map((h) => ({ ...(isSearchPath(h.path) ? { label: `Search: ${queryLabel(queryOf(h.path))}` } : { label: lastName(h.path), title: h.path }), onSelect: () => p.onBackTo(h.steps) })),
    });
  };
  const openCrumbMenu = (path: string, at: MenuAt) =>
    setMenu({
      label: "Folder",
      at,
      items: [
        ...(p.onOpenInNewTab && !locked ? [{ label: "Open in new tab", onSelect: () => p.onOpenInNewTab?.(path) }] : []),
        p.isPinned(path)
          ? { label: "Unpin from sidebar", onSelect: () => p.onTogglePin(path) }
          : { label: "Pin to sidebar", onSelect: () => p.onTogglePin(path) },
        { label: "Edit address", hint: "Ctrl+L", onSelect: () => p.onEditAddress(true), disabled: locked, divider: true },
      ],
    });

  // Keep the deepest segment visible when the path is wider than the bar.
  // The current folder (the end of the path) stays in view, also when the bar's width changes.
  useEffect(() => {
    const el = crumbsRef.current;
    if (!el) return;
    const toEnd = () => (el.scrollLeft = el.scrollWidth);
    toEnd();
    const ro = new ResizeObserver(toEnd);
    ro.observe(el);
    return () => ro.disconnect();
  }, [p.folder, p.searchLabel, p.editingAddress]);

  return (
    <header className="topbar">
      <div className="topbar-group">
        <button
          className="btn icon"
          type="button"
          aria-label="Back"
          title={lockedTitle("Back (right-click: recent locations)")}
          disabled={locked || !p.canBack}
          onClick={p.onBack}
          onContextMenu={(e) => {
            e.preventDefault();
            openBackMenu({ x: e.clientX, y: e.clientY });
          }}
        >
          <BackIcon />
        </button>
        <button
          className="btn icon"
          type="button"
          aria-label="Up one folder"
          title={lockedTitle("Up one folder")}
          disabled={locked || !p.canUp}
          onClick={p.onUp}
        >
          <UpIcon />
        </button>
        <button
          className="btn icon"
          type="button"
          aria-label="Places sidebar"
          aria-pressed={p.sidebarOpen}
          title="Places sidebar (Ctrl+B)"
          onClick={p.onToggleSidebar}
        >
          <SidebarIcon />
        </button>
        {p.onToggleSplit && (
          <button
            className="btn icon"
            type="button"
            aria-label="Two folders side by side"
            aria-pressed={!!p.split}
            title={
              locked
                ? lockedTitle("Two folders side by side")
                : p.split
                  ? "Close the other pane (F3)"
                  : p.canSplit
                    ? "Two folders side by side (F3)"
                    : "Two folders side by side: the window is too narrow"
            }
            disabled={locked || (!p.split && !p.canSplit)}
            onClick={p.onToggleSplit}
          >
            <PanesIcon />
          </button>
        )}
        <button className="btn" type="button" aria-label="Open folder" title={lockedTitle("Open folder")} disabled={locked} onClick={p.onPick}>
          <FolderIcon />
          Open
        </button>
        <button
          className="btn"
          type="button"
          title={lockedTitle("Search folders, and rated, tagged and edited files (Ctrl+Shift+F)")}
          disabled={locked}
          onClick={p.onSearchLibrary}
        >
          Search library
        </button>
        <button
          className="btn icon"
          type="button"
          aria-label="Private mode"
          aria-pressed={p.privateWindow}
          title="Private mode: screenshots, recordings and screen sharing show a black window (Ctrl+Shift+P)"
          onClick={p.onTogglePrivate}
        >
          <PrivateIcon />
        </button>
        <button
          ref={moreRef}
          className="btn icon"
          type="button"
          aria-label="More"
          aria-haspopup="menu"
          aria-expanded={moreOpen}
          title="More"
          onClick={() => setMoreOpen((o) => !o)}
        >
          <MoreIcon />
        </button>
        {moreOpen && (
          <Menu
            label="More"
            at={moreAt()}
            onClose={() => setMoreOpen(false)}
            items={[
              { label: "Find duplicates…", onSelect: p.onFindDuplicates, disabled: locked || !!p.searchLabel },
              ...(p.onPhotoMap ? [{ label: "Photos on map…", onSelect: p.onPhotoMap, disabled: locked || !!p.searchLabel }] : []),
              ...(p.onFileHistory ? [{ label: "File history…", onSelect: p.onFileHistory, disabled: locked }] : []),
              { label: "Set Lumen as default app…", onSelect: p.onSetDefault, divider: true },
              { label: p.showHidden ? "Hide hidden files" : "Show hidden files", hint: "Ctrl+H", onSelect: p.onToggleHidden, divider: true },
              { label: p.showNames ? "Show names on hover" : "Always show names", onSelect: p.onToggleNames },
              p.splitDatesMenu,
              ...(p.onToggleAskBeforeDelete && p.askBeforeDelete != null
                ? [{ label: p.askBeforeDelete ? "Delete without asking" : "Ask before deleting", onSelect: p.onToggleAskBeforeDelete }]
                : []),
              { label: "Keyboard shortcuts", hint: "?", onSelect: p.onShowShortcuts, divider: true },
              { label: "Settings…", hint: "Ctrl+,", onSelect: p.onSettings },
            ]}
          />
        )}
      </div>

      {p.editingAddress && !p.searchLabel ? (
        <AddressBar folder={p.folder} onSubmit={p.onSubmitAddress} onClose={(byKey) => p.onEditAddress(false, byKey)} />
      ) : (
      <nav
        className="breadcrumb"
        aria-label="Folder path"
        title={locked || p.searchLabel ? undefined : "Click beside the path to type an address (Ctrl+L)"}
        onClick={(e) => {
          // A click on the empty part of the bar (not on a segment) edits the address, as in Explorer.
          if (!locked && !p.searchLabel && (e.target === e.currentTarget || e.target === crumbsRef.current)) p.onEditAddress(true);
        }}
      >
        <ol ref={crumbsRef}>
          {p.searchLabel && (
            <li>
              <span className="crumb" aria-current="location">
                Search: {p.searchLabel}
              </span>
            </li>
          )}
          {crumbs.map((c, i) => {
            const last = i === crumbs.length - 1;
            return (
              <li key={c.path}>
                <button
                  className="crumb"
                  type="button"
                  aria-current={last ? "location" : undefined}
                  disabled={locked && !last}
                  data-drop-path={locked ? undefined : c.path}
                  onClick={last || locked ? undefined : () => p.onNavigate(c.path)}
                  onMouseDown={(e) => {
                    // No autoscroll cursor on a middle-click: it opens the folder in a new tab.
                    if (e.button === 1) e.preventDefault();
                  }}
                  onAuxClick={(e) => {
                    if (e.button === 1 && !locked) p.onOpenInNewTab?.(c.path);
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    openCrumbMenu(c.path, { x: e.clientX, y: e.clientY });
                  }}
                >
                  {c.label}
                </button>
              </li>
            );
          })}
        </ol>
      </nav>
      )}
      {menu && <Menu label={menu.label} at={menu.at} items={menu.items} onClose={() => setMenu(null)} />}

      <input
        ref={p.searchRef}
        className="search"
        type="search"
        placeholder="Search names (Ctrl+F)"
        aria-label="Search names"
        value={p.query}
        onChange={(e) => p.onQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            p.onQuery("");
            e.currentTarget.blur();
          } else if ((e.key === "Enter" || e.key === "ArrowDown") && !e.altKey && !e.ctrlKey && !e.shiftKey) {
            e.preventDefault();
            p.onSubmitSearch();
          }
        }}
      />

      <div className="topbar-break" aria-hidden="true" />

      <div className="topbar-group" role="group" aria-label="Filter by type">
        {FILTERS.map((f) => (
          <button
            key={f.value}
            className="chip"
            type="button"
            aria-pressed={vs.filter === f.value}
            onClick={() => p.onViewState({ filter: f.value })}
          >
            {f.label}
          </button>
        ))}
      </div>

      <select
        className="select"
        aria-label="Filter by rating"
        value={vs.ratingFilter}
        onChange={(e) => p.onViewState({ ratingFilter: e.target.value as RatingFilter })}
      >
        {RATING_FILTERS.map((r) => (
          <option key={r.value} value={r.value}>
            {r.label}
          </option>
        ))}
      </select>

      {p.folderTags && (p.folderTags.length > 0 || vs.tagFilter) && (
        <select
          className="select"
          aria-label="Filter by tag"
          value={vs.tagFilter ?? ""}
          onFocus={p.onRefreshTags}
          onChange={(e) => p.onViewState({ tagFilter: e.target.value === "" ? null : e.target.value })}
        >
          <option value="">Any tag</option>
          {vs.tagFilter && !p.folderTags.some((t) => t.name.toLowerCase() === vs.tagFilter!.toLowerCase()) && (
            <option value={vs.tagFilter}>{vs.tagFilter}</option>
          )}
          {p.folderTags.map((t) => (
            <option key={t.name} value={t.name}>
              {`${t.name} (${t.count})`}
            </option>
          ))}
        </select>
      )}

      <div className="topbar-group topbar-view">
        <select
          className="select"
          aria-label="Sort by"
          value={vs.sort}
          onChange={(e) => p.onViewState({ sort: e.target.value as SortKey })}
        >
          {SORTS.map((s) => (
            <option key={s.value} value={s.value}>
              {s.label}
            </option>
          ))}
        </select>
        <button
          className="btn icon"
          type="button"
          aria-label={vs.sortDesc ? "Sort descending" : "Sort ascending"}
          title={vs.sortDesc ? "Descending (click for ascending)" : "Ascending (click for descending)"}
          onClick={() => p.onViewState({ sortDesc: !vs.sortDesc })}
        >
          {vs.sortDesc ? <SortDescIcon /> : <SortAscIcon />}
        </button>
      </div>

      <button
        className="chip"
        type="button"
        aria-pressed={p.markMode}
        title={lockedTitle("Mark images to edit (E)")}
        disabled={locked}
        onClick={p.onToggleMarkMode}
      >
        Edit
      </button>

      <label className="size-slider">
        <span>Size</span>
        <input
          type="range"
          min={MIN_TILE}
          max={MAX_TILE}
          step={1}
          value={tileSize(vs.thumbSize)}
          aria-label="Thumbnail size"
          title="Thumbnail size (Ctrl + mouse wheel)"
          aria-valuetext={`${tileSize(vs.thumbSize)} pixels`}
          onChange={(e) => p.onViewState({ thumbSize: Number(e.target.value) })}
          onPointerUp={(e) => e.currentTarget.blur()}
        />
      </label>
    </header>
  );
}
