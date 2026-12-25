import { useEffect, useRef, useState } from "react";
import Menu, { type MenuAt, type MenuItem } from "../fileops/Menu";
import type { Places } from "../lib/api";
import { AudioIcon, ClockIcon, DownloadIcon, DriveIcon, FolderIcon, PictureIcon, PinIcon, PlayIcon } from "../topbar/icons";
import { driveLabel, driveSpace, isCurrent, isPinned, recentPlaces } from "./placesModel";

interface Props {
  data: Places;
  recent: string[];
  /** The open folder (null for a search view). */
  folder: string | null;
  onNavigate(path: string): void;
  onPin(path: string): void;
  onUnpin(path: string): void;
  onMovePin(path: string, by: -1 | 1): void;
  /** Takes a folder off the recent folders; its row leaves at once. */
  onForgetRecent(path: string): void;
  /** Opens a folder in a new tab behind this one (middle-click on a row, and its menu). */
  onOpenInNewTab?(path: string): void;
}

const KNOWN_ICONS: Record<string, React.ReactNode> = {
  Pictures: <PictureIcon />,
  Videos: <PlayIcon />,
  Music: <AudioIcon />,
  Downloads: <DownloadIcon />,
};

/** Arrow keys, Home and End move between the rows (one Tab stop for the whole column). */
function moveFocus(nav: HTMLElement, key: string): boolean {
  const rows = [...nav.querySelectorAll<HTMLButtonElement>("button.place")];
  if (rows.length === 0) return false;
  const at = rows.indexOf(document.activeElement as HTMLButtonElement);
  let next: number;
  if (key === "ArrowDown") next = Math.min(rows.length - 1, at + 1);
  else if (key === "ArrowUp") next = Math.max(0, at - 1);
  else if (key === "Home") next = 0;
  else if (key === "End") next = rows.length - 1;
  else return false;
  rows[next].focus();
  return true;
}

/**
 * The places column left of the grid: pinned folders, Windows' own folders, drives and recent
 * folders. Every row is also a drop target for moving (Ctrl: copying) dragged files there.
 */
export default function Sidebar({ data, recent, folder, onNavigate, onPin, onUnpin, onMovePin, onForgetRecent, onOpenInNewTab }: Props) {
  const [menu, setMenu] = useState<{ path: string; at: MenuAt; recent: boolean } | null>(null);
  const [focusPath, setFocusPath] = useState<string | null>(null);
  const recentList = recentPlaces(recent, folder, data.pinned);
  const allPaths = [...data.pinned.map((p) => p.path), ...data.known.map((p) => p.path), ...data.drives.map((d) => d.path), ...recentList.map((p) => p.path)];
  // The row Tab lands on: the last one focused, else the open folder, else the first.
  const tabStop = (focusPath && allPaths.includes(focusPath) ? focusPath : allPaths.find((p) => isCurrent(p, folder))) ?? allPaths[0];

  // A Recent row that was removed took the focus with it: the row that takes its place gets it
  // (the last row of the column when Recent is gone), so the keys go on working.
  const navRef = useRef<HTMLElement>(null);
  const recentRef = useRef<HTMLUListElement>(null);
  const leaving = useRef<{ path: string; index: number } | null>(null);
  useEffect(() => {
    const gone = leaving.current;
    leaving.current = null;
    if (!gone || recentList.some((p) => p.path === gone.path)) return;
    const rows = (within: HTMLElement | null) => [...(within?.querySelectorAll<HTMLButtonElement>("button.place") ?? [])];
    const left = rows(recentRef.current);
    const next = left.length > 0 ? left[Math.min(gone.index, left.length - 1)] : rows(navRef.current).pop();
    next?.focus();
  });
  const forgetRecent = (path: string) => {
    leaving.current = { path, index: recentList.findIndex((p) => p.path === path) };
    onForgetRecent(path);
  };

  const openMenu = (path: string, at: MenuAt, inRecent: boolean) => setMenu({ path, at, recent: inRecent });
  const row = (path: string, label: string, icon: React.ReactNode, title?: string, inRecent = false) => {
    const current = isCurrent(path, folder);
    return (
      <li key={path}>
        <button
          type="button"
          className="place"
          aria-current={current ? "location" : undefined}
          title={title ?? path}
          tabIndex={path === tabStop ? 0 : -1}
          data-drop-path={path}
          onFocus={() => setFocusPath(path)}
          onClick={current ? undefined : () => onNavigate(path)}
          onMouseDown={(e) => {
            // No autoscroll cursor on a middle-click: it opens the folder in a new tab.
            if (e.button === 1) e.preventDefault();
          }}
          onAuxClick={(e) => {
            if (e.button === 1) onOpenInNewTab?.(path);
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            openMenu(path, { x: e.clientX, y: e.clientY }, inRecent);
          }}
          onKeyDown={(e) => {
            if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
              e.preventDefault();
              const r = e.currentTarget.getBoundingClientRect();
              openMenu(path, { x: r.left + 16, y: r.bottom }, inRecent);
            }
          }}
        >
          {icon}
          <span className="place-label">{label}</span>
        </button>
      </li>
    );
  };

  const menuItems = (path: string): MenuItem[] => {
    const pinIndex = data.pinned.findIndex((p) => p.path === path);
    const open: MenuItem = { label: "Open", onSelect: () => onNavigate(path), disabled: isCurrent(path, folder) };
    const newTab: MenuItem[] = onOpenInNewTab ? [{ label: "Open in new tab", onSelect: () => onOpenInNewTab(path) }] : [];
    if (pinIndex < 0) return [open, ...newTab, { label: "Pin to sidebar", hint: "Ctrl+D", onSelect: () => onPin(path), divider: true, disabled: isPinned(data.pinned, path) }];
    return [
      open,
      ...newTab,
      { label: "Move up", onSelect: () => onMovePin(path, -1), disabled: pinIndex <= 0, divider: true },
      { label: "Move down", onSelect: () => onMovePin(path, 1), disabled: pinIndex >= data.pinned.length - 1 },
      { label: "Unpin", onSelect: () => onUnpin(path), divider: true },
    ];
  };

  return (
    <nav
      ref={navRef}
      className="places"
      aria-label="Places"
      onKeyDown={(e) => {
        if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
        if (moveFocus(e.currentTarget, e.key)) e.preventDefault();
      }}
    >
      {data.pinned.length > 0 && (
        <section aria-labelledby="places-pinned">
          <h2 id="places-pinned">Pinned</h2>
          <ul>{data.pinned.map((p) => row(p.path, p.label, <PinIcon />))}</ul>
        </section>
      )}
      {data.known.length > 0 && (
        <section aria-labelledby="places-known">
          <h2 id="places-known">Folders</h2>
          <ul>{data.known.map((p) => row(p.path, p.label, KNOWN_ICONS[p.label] ?? <FolderIcon />))}</ul>
        </section>
      )}
      {data.drives.length > 0 && (
        <section aria-labelledby="places-drives">
          <h2 id="places-drives">Drives</h2>
          <ul>
            {data.drives.map((d) => {
              const space = driveSpace(d);
              return row(d.path, driveLabel(d), <DriveIcon />, space ? `${d.path}\n${space}` : d.path);
            })}
          </ul>
        </section>
      )}
      {recentList.length > 0 && (
        <section aria-labelledby="places-recent">
          <h2 id="places-recent">Recent</h2>
          <ul ref={recentRef}>{recentList.map((p) => row(p.path, p.label, <ClockIcon />, undefined, true))}</ul>
        </section>
      )}
      {menu && (
        <Menu
          label="Place"
          at={menu.at}
          onClose={() => setMenu(null)}
          items={menu.recent ? [...menuItems(menu.path), { label: "Remove from recent", onSelect: () => forgetRecent(menu.path), divider: true }] : menuItems(menu.path)}
        />
      )}
    </nav>
  );
}
