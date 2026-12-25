import { useEffect, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { forgetRecent, recentFoldersInfo, resolveDropped, startPlaces, type Place, type PlaceKind, type RecentFolder } from "../lib/shellApi";
import type { LaunchTarget } from "../lib/types";
import { errorText } from "../app/messages";
import Menu, { type MenuAt } from "../fileops/Menu";
import { announcePlacesChange, onPlacesChange } from "../places/placesEvents";
import ContinueWatching from "./ContinueWatching";
import { AudioIcon, BrokenImageIcon, CloseIcon, FilmIcon, FolderIcon } from "../topbar/icons";

interface Props {
  onPick(): void;
  onOpen(path: string): void;
  /** A file or folder dropped from Explorer. */
  onLaunch(target: LaunchTarget): void;
  onSettings(): void;
  onMessage(text: string, error?: boolean): void;
}

const Svg = ({ children }: { children: React.ReactNode }) => (
  <svg className="icon-svg" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
    {children}
  </svg>
);
const DriveIcon = () => (
  <Svg>
    <path d="M2 9.5h12v3.5H2zM2 9.5 3.75 3h8.5L14 9.5M11.5 11.25h.01" />
  </Svg>
);
const DownloadIcon = () => (
  <Svg>
    <path d="M8 2.5v8M4.5 7 8 10.5 11.5 7M3 13.5h10" />
  </Svg>
);
const DesktopIcon = () => (
  <Svg>
    <path d="M2 3h12v8H2zM6 13.5h4M8 11v2.5" />
  </Svg>
);
const NetworkIcon = () => (
  <Svg>
    <path d="M4.5 2.5h7v5h-7zM8 7.5v3M2.5 12.5h11M8 10.5v2" />
  </Svg>
);
const CameraIcon = () => (
  <Svg>
    <path d="M2 5h2.5l1.25-1.75h4.5L11.5 5H14v8H2z" />
    <circle cx="8" cy="8.75" r="2.25" />
  </Svg>
);

const PLACE_ICON: Record<PlaceKind, () => React.ReactElement> = {
  pictures: BrokenImageIcon,
  camera: CameraIcon,
  videos: FilmIcon,
  music: AudioIcon,
  downloads: DownloadIcon,
  desktop: DesktopIcon,
  drive: DriveIcon,
  network: NetworkIcon,
};

export default function StartScreen({ onPick, onOpen, onLaunch, onSettings, onMessage }: Props) {
  const [recent, setRecent] = useState<RecentFolder[]>([]);
  const [places, setPlaces] = useState<Place[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ row: RecentFolder; at: MenuAt } | null>(null);

  useEffect(() => {
    let live = true;
    const loadRecent = () =>
      recentFoldersInfo().then(
        (r) => live && setRecent(r),
        (e) => {
          console.error("recent_folders_info failed", e);
          if (live) setError(errorText(e, "load recent folders"));
        },
      );
    void loadRecent();
    startPlaces().then(
      (p) => live && setPlaces(p),
      (e) => console.error("start_places failed", e),
    );
    // Recent folders removed here or cleared in Settings: the list is read again.
    const stop = onPlacesChange((c) => {
      if (c.kind === "recent") void loadRecent();
    });
    return () => {
      live = false;
      stop();
    };
  }, []);

  // A folder (or a file) dropped from Explorer opens.
  const cb = useRef({ onLaunch, onMessage });
  cb.current = { onLaunch, onMessage };
  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const p = event.payload;
        if (p.type !== "drop" || p.paths.length === 0) return;
        resolveDropped(p.paths[0]).then(
          (t) => (t ? cb.current.onLaunch(t) : cb.current.onMessage("That can't be opened.", true)),
          (e) => {
            console.error("resolve_dropped failed", e);
            cb.current.onMessage(errorText(e, "open what was dropped"), true);
          },
        );
      })
      .then(
        (u) => (live ? (unlisten = u) : u()),
        (e) => console.error("listening for file drops failed", e),
      );
    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  // The row that was removed took the focus with it: the same button of the row that takes its
  // place gets it (Open folder when the list is empty), so the keys go on working.
  const listRef = useRef<HTMLUListElement>(null);
  const pickRef = useRef<HTMLButtonElement>(null);
  const leaving = useRef<{ path: string; index: number; button: string } | null>(null);
  useEffect(() => {
    const gone = leaving.current;
    leaving.current = null;
    if (!gone || recent.some((r) => r.path === gone.path)) return;
    const buttons = [...(listRef.current?.querySelectorAll<HTMLButtonElement>(gone.button) ?? [])];
    (buttons[Math.min(gone.index, buttons.length - 1)] ?? pickRef.current)?.focus();
  });

  /** Takes `path` off the recent folders; `button` is the row's button the request came from. */
  const forget = (path: string, button: "button.recent-open" | "button.recent-forget") => {
    leaving.current = { path, index: recent.findIndex((r) => r.path === path), button };
    setRecent((r) => r.filter((x) => x.path !== path));
    forgetRecent(path)
      .catch((e) => {
        console.error("forget_recent failed", e);
        onMessage(errorText(e, "remove the folder from the list"), true);
      })
      // Also after a failure: the row comes back when the folder is still recent.
      .then(() => announcePlacesChange({ kind: "recent" }));
  };

  return (
    <main className="start">
      <div className="start-head">
        <h1>Lumen</h1>
        <p className="lead">Open a folder to browse its photos, videos and audio, or drop one here.</p>
      </div>
      <div className="start-actions">
        <button ref={pickRef} className="btn start-open" type="button" onClick={onPick}>
          <FolderIcon />
          Open folder
        </button>
        <button className="btn" type="button" onClick={onSettings}>
          Settings
        </button>
      </div>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <ContinueWatching onLaunch={onLaunch} onMessage={onMessage} />
      {places.length > 0 && (
        <section className="start-section" aria-labelledby="places-h">
          <h2 id="places-h">Places</h2>
          <ul className="start-places">
            {places.map((p) => {
              const Icon = PLACE_ICON[p.kind];
              return (
                <li key={p.path}>
                  <button type="button" className="start-place" title={p.path} onClick={() => onOpen(p.path)}>
                    <Icon />
                    <span>{p.label}</span>
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {recent.length > 0 && (
        <section className="start-section" aria-labelledby="recent-h">
          <h2 id="recent-h">Recent folders</h2>
          <ul ref={listRef} className="recent-list">
            {recent.map((r) => {
              const missing = r.exists === false;
              return (
                <li
                  key={r.path}
                  className={missing ? "recent-row missing" : "recent-row"}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    setMenu({ row: r, at: { x: e.clientX, y: e.clientY } });
                  }}
                >
                  <button
                    type="button"
                    className="recent-open"
                    title={r.path}
                    onClick={() => onOpen(r.path)}
                    onKeyDown={(e) => {
                      if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
                        e.preventDefault();
                        const b = e.currentTarget.getBoundingClientRect();
                        setMenu({ row: r, at: { x: b.left + 16, y: b.bottom } });
                      }
                    }}
                  >
                    <span className="recent-name">{r.name}</span>
                    <span className="recent-parent">{missing ? `Not found · ${r.parent ?? r.path}` : (r.parent ?? "")}</span>
                  </button>
                  <button type="button" className="btn icon recent-forget" aria-label={`Remove ${r.name} from recent`} title="Remove from recent" onClick={() => forget(r.path, "button.recent-forget")}>
                    <CloseIcon />
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {menu && (
        <Menu
          label={menu.row.name}
          at={menu.at}
          onClose={() => setMenu(null)}
          items={[
            { label: "Open", onSelect: () => onOpen(menu.row.path) },
            { label: "Remove from recent", onSelect: () => forget(menu.row.path, "button.recent-open"), divider: true },
          ]}
        />
      )}
    </main>
  );
}
