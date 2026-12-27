import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { errorText } from "../app/messages";
import { baseName } from "../app/shellRules";
import Dialog from "../fileops/Dialog";
import { thumbStore } from "../grid/thumbStore";
import { requestThumbs } from "../lib/api";
import { thumbUrl } from "../lib/mediaUrl";
import { closePhotoMap, nextMapId, openPhotoMap, photoMapMarkers, photoMapPhotos, tileUrl, type MapMarker, type MapSummary, type MarkerPhotos } from "./mapApi";
import { clampView, covers, fitView, loadedParent, markerArea, MAX_ZOOM, minZoom, panBy, placeOn, summaryText, TILE, tileKey, tilesOn, zoomBy, type MapBounds, type MapSize, type MapView } from "./mapModel";
import "./map.css";

interface Props {
  /** The open folder. */
  folder: string;
  onClose(): void;
  onMessage(text: string, error?: boolean): void;
  /** Shows a photo in the viewer (it may be in a subfolder). */
  onOpenPhoto(path: string): void;
}

const PAN_KEYS: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
/** A press that moves less than this is a click. */
const DRAG_PX = 4;

function Thumb({ path }: { path: string }) {
  const subscribe = useCallback((l: () => void) => thumbStore.subscribe(l, path), [path]);
  const ready = useSyncExternalStore(subscribe, () => thumbStore.get(path).ready);
  return ready > 0 ? <img src={thumbUrl(path, ready)} alt="" draggable={false} /> : null;
}

/** Asks for the thumbnails that are not known to be ready. */
function wantThumbs(paths: string[]) {
  const missing = paths.filter((p) => thumbStore.get(p).ready === 0);
  if (missing.length > 0) requestThumbs(missing).catch((e) => console.error("request_thumbs failed", e));
}

const isCancelled = (e: unknown) => !!e && typeof e === "object" && (e as { message?: string }).message === "cancelled";
const photosText = (n: number) => `${n} ${n === 1 ? "photo" : "photos"}`;

/** ⋯ > Photos on map: the photos of the open folder where they were taken. Rust reads and groups them; nothing is stored. */
export default function PhotoMap({ folder, onClose, onMessage, onOpenPhoto }: Props) {
  const [recursive, setRecursive] = useState(true);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [found, setFound] = useState<{ id: number; summary: MapSummary } | null>(null);
  const [failed, setFailed] = useState(false);
  const messageRef = useRef(onMessage);
  messageRef.current = onMessage;

  useEffect(() => {
    const id = nextMapId();
    let live = true;
    setFound(null);
    setFailed(false);
    setProgress(null);
    const unlisten = listen<{ done: number; total: number }>("photo-map-progress", (e) => live && setProgress(e.payload));
    unlisten
      .then(() => openPhotoMap(id, folder, recursive))
      .then(
        (summary) => live && setFound({ id, summary }),
        (e) => {
          if (!live || isCancelled(e)) return;
          console.error("photo_map_open failed", e);
          setFailed(true);
          messageRef.current(errorText(e, "read where the photos were taken"), true);
        },
      );
    return () => {
      live = false;
      unlisten.then((stop) => stop()).catch((e) => console.error("listening for the photo map failed", e));
      closePhotoMap(id).catch((e) => console.error("photo_map_close failed", e));
    };
  }, [folder, recursive]);

  const status = found
    ? summaryText(found.summary)
    : failed
      ? "The photos could not be read."
      : progress
        ? `Reading ${progress.done} of ${progress.total} photos…`
        : "Looking for photos…";
  return (
    <Dialog title="Photos on map" className="photo-map" onEscape={onClose}>
      <div className="map-bar">
        <label className="dialog-check">
          <input type="checkbox" checked={recursive} onChange={(e) => setRecursive(e.target.checked)} />
          Include subfolders
        </label>
        <span className="dup-status" role="status">
          {status}
        </span>
        <button type="button" className="btn map-close" onClick={onClose}>
          Close
        </button>
      </div>
      {found?.summary.bounds ? (
        <MapArea key={found.id} id={found.id} bounds={found.summary.bounds} onMessage={onMessage} onOpenPhoto={onOpenPhoto} />
      ) : (
        <div className="map-empty" aria-busy={!found && !failed} />
      )}
    </Dialog>
  );
}

interface AreaProps {
  id: number;
  bounds: MapBounds;
  onMessage(text: string, error?: boolean): void;
  onOpenPhoto(path: string): void;
}

function MapArea({ id, bounds, onMessage, onOpenPhoto }: AreaProps) {
  const el = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState<MapSize | null>(null);
  const [view, setView] = useState<MapView | null>(null);
  const [markers, setMarkers] = useState<{ zoom: number; area: MapBounds; list: MapMarker[] } | null>(null);
  const [chosen, setChosen] = useState<{ zoom: number; marker: number; photos: MarkerPhotos } | null>(null);
  const [tiles, setTiles] = useState<{ loaded: ReadonlySet<string>; failed: ReadonlySet<string>; attempt: number }>({ loaded: new Set(), failed: new Set(), attempt: 0 });
  const [dragging, setDragging] = useState(false);
  const now = useRef({ size, view });
  now.current = { size, view };

  // The map follows its own size; the first one decides the view that shows every photo.
  useLayoutEffect(() => {
    const box = el.current;
    if (!box) return;
    const measure = () => {
      const next = { width: box.clientWidth, height: box.clientHeight };
      if (next.width === 0 || next.height === 0) return;
      setSize(next);
      setView((v) => (v ? clampView(v, next) : fitView(bounds, next)));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(box);
    return () => ro.disconnect();
  }, [bounds]);

  // The wheel zooms at the pointer. Not passive, so nothing behind the map scrolls.
  useEffect(() => {
    const box = el.current;
    if (!box) return;
    let pending = 0;
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      e.stopPropagation();
      // Touchpads send many small deltas, a mouse one of about 100 per notch.
      pending += e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
      const steps = Math.trunc(pending / 80);
      if (steps === 0) return;
      pending = 0;
      const r = box.getBoundingClientRect();
      const { size: s } = now.current;
      if (s) setView((v) => v && zoomBy(v, -Math.sign(steps), s, e.clientX - r.left - s.width / 2, e.clientY - r.top - s.height / 2));
    };
    box.addEventListener("wheel", wheel, { passive: false });
    return () => box.removeEventListener("wheel", wheel);
  }, []);

  // Markers of the area around the screen, asked for again when the screen leaves it.
  const have = !!markers && !!view && !!size && markers.zoom === view.zoom && covers(markers.area, view, size);
  const wanted = useRef(0);
  useEffect(() => {
    if (have || !view || !size) return;
    const request = ++wanted.current;
    const area = markerArea(view, size);
    photoMapMarkers(id, view.zoom, area).then(
      (list) => {
        if (request !== wanted.current) return;
        wantThumbs(list.map((m) => m.path));
        setMarkers({ zoom: view.zoom, area, list });
      },
      (e) => {
        if (isCancelled(e)) return;
        console.error("photo_map_markers failed", e);
        onMessage(errorText(e, "place the photos"), true);
      },
    );
  }, [have, view, size, id, onMessage]);
  useEffect(() => () => void wanted.current++, []);

  const choose = (m: MapMarker, zoom: number) =>
    photoMapPhotos(id, zoom, m.id).then(
      (photos) => {
        wantThumbs(photos.paths);
        setChosen({ zoom, marker: m.id, photos });
      },
      (e) => {
        if (isCancelled(e)) return;
        console.error("photo_map_photos failed", e);
        onMessage(errorText(e, "list the photos"), true);
      },
    );

  const drag = useRef<{ x: number; y: number; moved: boolean } | null>(null);
  const zoomStep = (steps: number) => size && setView((v) => v && zoomBy(v, steps, size));
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.ctrlKey || e.altKey || e.metaKey || !size) return;
    const pan = PAN_KEYS[e.key];
    if (pan) setView((v) => v && panBy(v, pan[0] * 80, pan[1] * 80, size));
    else if (e.key === "+" || e.key === "=") zoomStep(1);
    else if (e.key === "-") zoomStep(-1);
    else if (e.key === "0") setView(fitView(bounds, size));
    else return;
    e.preventDefault();
  };

  const onScreen = view && size ? tilesOn(view, size) : [];
  const offline = onScreen.some((t) => tiles.failed.has(tileKey(t.z, t.x, t.y)));
  const settle = (key: string, ok: boolean) =>
    setTiles((t) => {
      const [loaded, failed] = [new Set(t.loaded), new Set(t.failed)];
      if (ok) loaded.add(key);
      else failed.add(key);
      return { ...t, loaded, failed };
    });
  // Zooming in on a pile taken at one spot would only show the same pile.
  const spread = chosen && size && view ? fitView(chosen.photos.bounds, size) : null;
  const canPart = !!chosen && !!spread && !!view && spread.zoom > view.zoom && (chosen.photos.bounds.right > chosen.photos.bounds.left || chosen.photos.bounds.bottom > chosen.photos.bounds.top);
  return (
    <>
      <div
        ref={el}
        className={dragging ? "map-area dragging" : "map-area"}
        role="group"
        aria-label="Map. Arrow keys move it, plus and minus zoom, 0 shows every photo."
        tabIndex={0}
        onKeyDown={onKeyDown}
        onPointerDown={(e) => {
          if (e.button !== 0 || (e.target as Element).closest("button, a")) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          drag.current = { x: e.clientX, y: e.clientY, moved: false };
        }}
        onPointerMove={(e) => {
          const d = drag.current;
          if (!d || !size) return;
          const [dx, dy] = [e.clientX - d.x, e.clientY - d.y];
          if (!d.moved && Math.hypot(dx, dy) < DRAG_PX) return;
          drag.current = { x: e.clientX, y: e.clientY, moved: true };
          setDragging(true);
          setView((v) => v && panBy(v, -dx, -dy, size));
        }}
        onLostPointerCapture={() => {
          drag.current = null;
          setDragging(false);
        }}
        onDoubleClick={(e) => {
          if (!size || (e.target as Element).closest("button, a")) return;
          const r = e.currentTarget.getBoundingClientRect();
          setView((v) => v && zoomBy(v, 1, size, e.clientX - r.left - size.width / 2, e.clientY - r.top - size.height / 2));
        }}
      >
        <div className="map-tiles" aria-hidden="true">
          {onScreen.map((t) => {
            const key = tileKey(t.z, t.x, t.y);
            const parent = tiles.loaded.has(key) ? null : loadedParent(t, tiles.loaded);
            return (
              <div key={key} className="map-tile" style={{ transform: `translate(${t.left}px, ${t.top}px)` }}>
                {parent && <img src={tileUrl(parent.key)} alt="" draggable={false} style={{ width: TILE * parent.scale, height: TILE * parent.scale, left: parent.left, top: parent.top }} />}
                {!tiles.failed.has(key) && (
                  <img src={tileUrl(key, tiles.attempt)} alt="" draggable={false} className={tiles.loaded.has(key) ? undefined : "waiting"} onLoad={() => settle(key, true)} onError={() => settle(key, false)} />
                )}
              </div>
            );
          })}
        </div>
        {view &&
          size &&
          markers?.zoom === view.zoom &&
          markers.list.map((m) => {
            const at = placeOn(view, size, m.x, m.y);
            if (at.left < -24 || at.top < -24 || at.left > size.width + 24 || at.top > size.height + 24) return null;
            const on = chosen?.zoom === view.zoom && chosen.marker === m.id;
            return (
              <button
                key={`${view.zoom}-${m.id}`}
                type="button"
                className="map-marker"
                aria-pressed={on}
                aria-label={m.count === 1 ? baseName(m.path) : `${photosText(m.count)}, newest ${baseName(m.path)}`}
                style={{ transform: `translate(${at.left - 24}px, ${at.top - 24}px)` }}
                onClick={() => void choose(m, view.zoom)}
              >
                <Thumb path={m.path} />
                {m.count > 1 && <span className="map-count">{m.count}</span>}
              </button>
            );
          })}
        <div className="map-zoom">
          <button type="button" className="btn icon" aria-label="Zoom in" title="Zoom in (+)" disabled={!view || view.zoom >= MAX_ZOOM} onClick={() => zoomStep(1)}>
            +
          </button>
          <button type="button" className="btn icon" aria-label="Zoom out" title="Zoom out (-)" disabled={!view || !size || view.zoom <= minZoom(size)} onClick={() => zoomStep(-1)}>
            −
          </button>
        </div>
        {offline && (
          <p className="map-note" role="status">
            The map could not be loaded.
            <button type="button" className="btn" onClick={() => setTiles((t) => ({ loaded: t.loaded, failed: new Set(), attempt: t.attempt + 1 }))}>
              Try again
            </button>
          </p>
        )}
        <button type="button" className="map-credit" onClick={() => openUrl("https://www.openstreetmap.org/copyright").catch((e) => onMessage(`Couldn't open the page: ${String(e)}`, true))}>
          © OpenStreetMap contributors
        </button>
      </div>
      {chosen && (
        <section className="map-photos" aria-label="Photos taken here">
          <div className="map-photos-head">
            <span>
              {photosText(chosen.photos.total)}
              {chosen.photos.total > chosen.photos.paths.length ? `, the newest ${chosen.photos.paths.length} shown` : ""}
            </span>
            {canPart && (
              <button type="button" className="btn" onClick={() => setView(spread)}>
                Zoom to them
              </button>
            )}
          </div>
          <ul className="map-strip">
            {chosen.photos.paths.map((p) => (
              <li key={p}>
                <button type="button" title={p} aria-label={`Open ${baseName(p)}`} onClick={() => onOpenPhoto(p)}>
                  <Thumb path={p} />
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );
}
