import { useEffect, useId, useState } from "react";
import Dialog from "../fileops/Dialog";
import { getEditSettings, getViewerPrefs, setViewerPrefs, updateEditSettings } from "../lib/api";
import {
  aboutInfo,
  cacheUsage,
  clearCache,
  getShellSettings,
  setStartupMode,
  type AboutInfo,
  type CacheKind,
  type CacheUsage,
  type StartupMode,
} from "../lib/shellApi";
import type { EditSettings } from "../lib/types";
import { errorText } from "./messages";
import type { Notify } from "./notifications";
import { bytesText } from "../viewer/photoInfo";
import { thumbStore } from "../grid/thumbStore";
import PlacesSettings from "../places/PlacesSettings";
import AddonControl from "../addons/AddonControl";
import { SPEECH } from "../viewer/player/speechApi";
import { FILM_ENGINE } from "../viewer/film/engine";
import { filmPrefs, storeFilmPrefs } from "../viewer/film/filmPrefs";
import { getSkipIntro, setSkipIntro } from "../viewer/player/introApi";
import { getHoverPreview, hoverScrub, setHoverPreview } from "../grid/hoverStrips";

const formatBytes = (n: number) => (n === 0 ? "0 KB" : bytesText(n));

type Section = "general" | "places" | "viewer" | "editing" | "privacy" | "storage" | "about";
const SECTIONS: { id: Section; label: string }[] = [
  { id: "general", label: "General" },
  { id: "places", label: "Places" },
  { id: "viewer", label: "Viewer" },
  { id: "editing", label: "Editing" },
  { id: "privacy", label: "Privacy" },
  { id: "storage", label: "Storage" },
  { id: "about", label: "About" },
];

const CACHES: { kind: CacheKind; label: string; cap: string }[] = [
  { kind: "thumbs", label: "Thumbnails", cap: "encrypted, up to 1 GB" },
  { kind: "videoPreviews", label: "Video previews", cap: "encrypted, up to 256 MB" },
  { kind: "videos", label: "Converted videos", cap: "up to 8 GB" },
  { kind: "sounds", label: "Sound copies", cap: "up to 4 GB" },
  { kind: "soundTracks", label: "Film sound tracks", cap: "up to 8 GB" },
  { kind: "map", label: "Map pictures", cap: "up to 100 MB" },
];

interface Props {
  showHidden: boolean;
  onToggleHidden(): void;
  privateWindow: boolean;
  onTogglePrivate(): void;
  /** "Photos on map" is offered in the ⋯ menu. */
  photoMap: boolean;
  onPhotoMap(on: boolean): void;
  onSetDefault(): void;
  onShowLog(): void;
  notify: Notify;
  onClose(): void;
}

/** Ctrl+, : every setting in one place, by section. */
export default function SettingsDialog(p: Props) {
  const [section, setSection] = useState<Section>("general");
  const panelId = useId();
  return (
    <Dialog title="Settings" onEscape={p.onClose} className="settings">
      <div className="settings-body">
        <nav className="settings-nav" aria-label="Settings sections">
          {SECTIONS.map((s) => (
            <button
              key={s.id}
              type="button"
              className="settings-tab"
              aria-current={section === s.id ? "page" : undefined}
              aria-controls={panelId}
              onClick={() => setSection(s.id)}
            >
              {s.label}
            </button>
          ))}
        </nav>
        <section id={panelId} className="settings-panel" aria-label={SECTIONS.find((s) => s.id === section)!.label}>
          {section === "general" && <General {...p} />}
          {section === "places" && <PlacesSettings notify={p.notify} />}
          {section === "viewer" && (
            <>
              <Viewer notify={p.notify} />
              <SkipIntroSetting notify={p.notify} />
            </>
          )}
          {section === "editing" && <Editing notify={p.notify} />}
          {section === "privacy" && <Privacy {...p} />}
          {section === "storage" && <Storage notify={p.notify} />}
          {section === "about" && <About onShowLog={p.onShowLog} />}
        </section>
      </div>
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={p.onClose}>
          Close
        </button>
      </div>
    </Dialog>
  );
}

function Row({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="settings-row">
      <div className="settings-label">
        <span>{label}</span>
        {hint && <span className="settings-hint">{hint}</span>}
      </div>
      <div className="settings-control">{children}</div>
    </div>
  );
}

function Check({ checked, onChange, label }: { checked: boolean; onChange(v: boolean): void; label: string }) {
  return (
    <label className="settings-check">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      <span>{label}</span>
    </label>
  );
}

function General({ showHidden, onToggleHidden, onSetDefault, notify }: Props) {
  const [startup, setStartup] = useState<StartupMode | null>(null);
  const name = useId();
  useEffect(() => {
    let live = true;
    getShellSettings().then(
      (s) => live && setStartup(s.startup),
      (e) => {
        console.error("get_shell_settings failed", e);
        notify({ text: errorText(e, "load the settings"), kind: "error" });
      },
    );
    return () => {
      live = false;
    };
  }, [notify]);
  const choose = (mode: StartupMode) => {
    const was = startup;
    setStartup(mode);
    setStartupMode(mode).catch((e) => {
      console.error("set_startup_mode failed", e);
      setStartup(was);
      notify({ text: errorText(e, "change the setting"), kind: "error" });
    });
  };
  return (
    <>
      <Row label="When Lumen starts" hint="A file or folder opened from Explorer always opens.">
        <div className="settings-radios" role="radiogroup" aria-label="When Lumen starts">
          {(
            [
              ["lastFolder", "Open the last folder"],
              ["startScreen", "Show the start screen"],
            ] as const
          ).map(([value, label]) => (
            <label key={value} className="settings-check">
              <input type="radio" name={name} checked={startup === value} disabled={startup === null} onChange={() => choose(value)} />
              <span>{label}</span>
            </label>
          ))}
        </div>
      </Row>
      <Row label="Hidden files and folders" hint="Ctrl+H">
        <Check checked={showHidden} onChange={onToggleHidden} label="Show them" />
      </Row>
      <HoverPreview notify={notify} />
      <Row label="Default app" hint="Windows asks you to choose it yourself.">
        <button type="button" className="btn" onClick={onSetDefault}>
          Open Windows settings…
        </button>
      </Row>
    </>
  );
}

/** Whether moving the pointer across a video's thumbnail looks through the video (on unless turned off). */
function HoverPreview({ notify }: { notify: Notify }) {
  const [on, setOn] = useState<boolean | null>(null);
  useEffect(() => {
    let live = true;
    getHoverPreview().then(
      (v) => live && setOn(v),
      (e) => {
        console.error("get_hover_preview failed", e);
        notify({ text: errorText(e, "load the settings"), kind: "error" });
      },
    );
    return () => {
      live = false;
    };
  }, [notify]);
  const change = (v: boolean) => {
    setOn(v);
    setHoverPreview(v).then(
      // The grid follows at once: no restart.
      () => hoverScrub.setEnabled(v),
      (e) => {
        console.error("set_hover_preview failed", e);
        setOn(!v);
        notify({ text: errorText(e, "change the setting"), kind: "error" });
      },
    );
  };
  return (
    <Row label="Video thumbnails" hint="Move the pointer across a video's thumbnail to look through it. No sound.">
      {on !== null && <Check checked={on} onChange={change} label="Preview videos on hover" />}
    </Row>
  );
}

function Viewer({ notify }: { notify: Notify }) {
  const [next, setNext] = useState<boolean | null>(null);
  useEffect(() => {
    let live = true;
    getViewerPrefs().then(
      (v) => live && setNext(v.nextAfterRating),
      (e) => {
        console.error("get_viewer_prefs failed", e);
        notify({ text: errorText(e, "load the viewer settings"), kind: "error" });
      },
    );
    return () => {
      live = false;
    };
  }, [notify]);
  const change = (v: boolean) => {
    setNext(v);
    setViewerPrefs({ nextAfterRating: v }).catch((e) => {
      console.error("set_viewer_prefs failed", e);
      setNext(!v);
      notify({ text: errorText(e, "change the setting"), kind: "error" });
    });
  };
  const [engine, setEngine] = useState(() => filmPrefs().engine);
  return (
    <>
      <Row label="Rating in the viewer" hint="Applies the next time the viewer opens.">
        {next !== null && <Check checked={next} onChange={change} label="Go to the next file after rating" />}
      </Row>
      <Row label="Film engine" hint="mpv: Dolby Vision, 12-bit video, disc subtitles, every file type, and music without pauses between songs. Without it a simpler player is used. Applies to the next file you open.">
        <AddonControl id={FILM_ENGINE} name="the film engine">
          <Check checked={engine} onChange={(v) => setEngine(storeFilmPrefs({ engine: v }).engine)} label="Play films and music with the film engine" />
        </AddonControl>
      </Row>
      <Row label="Subtitles from speech" hint="Writes what is said in a film, in the language spoken, on this computer only. Then choose “From the speech” under Subtitles in a film.">
        <AddonControl id={SPEECH} name="subtitles from speech" />
      </Row>
    </>
  );
}

/** Finding a series' intro reads the start of its episodes, so it is off unless turned on. */
function SkipIntroSetting({ notify }: { notify: Notify }) {
  const [on, setOn] = useState<boolean | null>(null);
  useEffect(() => {
    let live = true;
    getSkipIntro().then(
      (v) => live && setOn(v),
      (e) => {
        console.error("get_skip_intro failed", e);
        notify({ text: errorText(e, "load the settings"), kind: "error" });
      },
    );
    return () => {
      live = false;
    };
  }, [notify]);
  const change = (v: boolean) => {
    setOn(v);
    setSkipIntro(v).catch((e) => {
      console.error("set_skip_intro failed", e);
      setOn(!v);
      notify({ text: errorText(e, "change the setting"), kind: "error" });
    });
  };
  return (
    <Row label="Series" hint="Compares the sound of the episodes in the folder (named like S01E02). Nothing is stored. Needs FFmpeg.">
      {on !== null && <Check checked={on} onChange={change} label="Offer to skip the intro" />}
    </Row>
  );
}

function Editing({ notify }: { notify: Notify }) {
  const [s, setS] = useState<EditSettings | null>(null);
  const [folder, setFolder] = useState("");
  const [folderError, setFolderError] = useState<string | null>(null);
  const name = useId();
  useEffect(() => {
    let live = true;
    getEditSettings().then(
      (v) => {
        if (!live) return;
        setS(v);
        setFolder(v.outputSubfolder);
      },
      (e) => {
        console.error("get_edit_settings failed", e);
        notify({ text: errorText(e, "load the edit settings"), kind: "error" });
      },
    );
    return () => {
      live = false;
    };
  }, [notify]);
  const save = (change: Partial<EditSettings>) =>
    updateEditSettings(change).then(
      () => {
        setS((cur) => (cur ? { ...cur, ...change } : cur));
        setFolderError(null);
      },
      (e) => {
        console.error("set_edit_settings failed", e);
        if (change.outputSubfolder !== undefined) setFolderError(errorText(e, "use that folder name"));
        else notify({ text: errorText(e, "change the setting"), kind: "error" });
      },
    );
  if (!s) return null;
  return (
    <>
      <Row label="Saving edits">
        <div className="settings-radios" role="radiogroup" aria-label="Saving edits">
          <label className="settings-check">
            <input type="radio" name={name} checked={!s.replaceOriginal} onChange={() => void save({ replaceOriginal: false })} />
            <span>Copy in a subfolder</span>
          </label>
          <label className="settings-check">
            <input type="radio" name={name} checked={s.replaceOriginal} onChange={() => void save({ replaceOriginal: true })} />
            <span>Replace the original (it goes to the Recycle Bin)</span>
          </label>
        </div>
      </Row>
      <Row label="Subfolder name" hint="Next to each edited file.">
        <div className="settings-field">
          <input
            className="search"
            type="text"
            aria-label="Subfolder name"
            aria-invalid={folderError !== null}
            value={folder}
            onChange={(e) => setFolder(e.target.value)}
            onBlur={() => folder.trim() !== s.outputSubfolder && void save({ outputSubfolder: folder.trim() })}
            onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
          />
          {folderError && <p className="settings-error">{folderError}</p>}
        </div>
      </Row>
    </>
  );
}

function Privacy({ privateWindow, onTogglePrivate, photoMap, onPhotoMap }: Props) {
  return (
    <>
      <Row label="Private mode" hint="Screenshots, recordings and screen sharing show Lumen as a black window. Ctrl+Shift+P">
        <Check checked={privateWindow} onChange={onTogglePrivate} label="On" />
      </Row>
      <Row
        label="Photos on map"
        hint="Adds a map of the open folder's photos to the ⋯ menu. The map comes from OpenStreetMap on the internet, which can see the area you look at. Your photos and their places never leave this computer, and Lumen does not remember them."
      >
        <Check checked={photoMap} onChange={onPhotoMap} label="On" />
      </Row>
    </>
  );
}

function Storage({ notify }: { notify: Notify }) {
  const [usage, setUsage] = useState<CacheUsage | null>(null);
  const [busy, setBusy] = useState<CacheKind | null>(null);
  const load = () =>
    cacheUsage().then(setUsage, (e) => {
      console.error("cache_usage failed", e);
      notify({ text: errorText(e, "measure the caches"), kind: "error" });
    });
  useEffect(() => {
    void load();
    // Measured once when the section opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const clear = (kind: CacheKind, label: string) => {
    setBusy(kind);
    clearCache(kind)
      .then(
        (freed) => {
          // The grid and filmstrip still hold the deleted thumbs as ready: forget them, so the
          // visible ones are made again instead of failing to load.
          if (kind === "thumbs") thumbStore.clear();
          // The strips the grid showed are gone from disk: they are asked for again.
          if (kind === "videoPreviews") hoverScrub.forget();
          notify({ text: `${label}: freed ${formatBytes(freed)}` });
        },
        (e) => {
          console.error("clear_cache failed", e);
          notify({ text: errorText(e, `clear ${label.toLowerCase()}`), kind: "error" });
        },
      )
      .finally(() => {
        setBusy(null);
        void load();
      });
  };
  return (
    <>
      <p className="settings-hint">Lumen keeps these in its own folder and removes the oldest at start. Clearing never touches your files.</p>
      {CACHES.map((c) => (
        <Row key={c.kind} label={c.label} hint={c.cap}>
          <span className="settings-size">{usage ? formatBytes(usage[c.kind]) : "…"}</span>
          <button type="button" className="btn" disabled={busy !== null || !usage || usage[c.kind] === 0} onClick={() => clear(c.kind, c.label)}>
            {busy === c.kind ? "Clearing…" : "Clear"}
          </button>
        </Row>
      ))}
    </>
  );
}

function About({ onShowLog }: { onShowLog(): void }) {
  const [info, setInfo] = useState<AboutInfo | null>(null);
  useEffect(() => {
    let live = true;
    aboutInfo().then(
      (i) => live && setInfo(i),
      (e) => console.error("about_info failed", e),
    );
    return () => {
      live = false;
    };
  }, []);
  return (
    <>
      <Row label="Lumen">{info?.version ?? "…"}</Row>
      <Row label="WebView2">{info ? (info.webview ?? "Unknown") : "…"}</Row>
      <Row label="Windows">{info ? (info.windows ?? "Unknown") : "…"}</Row>
      <Row label="FFmpeg">{info ? (info.ffmpeg ?? "Not found (Dolby and DTS sound need it)") : "…"}</Row>
      <Row label="Film engine" hint="mpv and FFmpeg, free software under the LGPL 2.1 or later.">
        {info ? (info.filmEngine ?? "Not installed (Settings, Viewer)") : "…"}
      </Row>
      <Row label="Log file" hint="Useful when reporting a problem.">
        <button type="button" className="btn" onClick={onShowLog} disabled={info !== null && info.logPath === null}>
          Open log folder
        </button>
      </Row>
    </>
  );
}
