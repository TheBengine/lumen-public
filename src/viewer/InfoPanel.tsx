import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { imageHistogram, photoInfo, type ImageHistogram, type PhotoInfo } from "../lib/api";
import type { Entry } from "../lib/types";
import { ChevronRightIcon, CloseIcon } from "../topbar/icons";
import { keepFocus } from "./keepFocus";
import { clippedText, infoRows } from "./photoInfo";

interface Props {
  entry: Entry;
  onClose(): void;
  onMessage(text: string, error?: boolean): void;
}

/** Red, green, blue and brightness of the photo, counted and shaped in Rust; drawn here. */
function HistogramView({ entry }: { entry: Entry }) {
  const [h, setH] = useState<ImageHistogram | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let live = true;
    setH(null);
    setFailed(false);
    imageHistogram(entry.path).then(
      (v) => live && setH(v),
      (e) => {
        console.error("image_histogram failed", entry.path, e);
        if (live) setFailed(true);
      },
    );
    return () => {
      live = false;
    };
  }, [entry.path, entry.modifiedMs]);
  if (failed) return null;
  const clipped = h
    ? [clippedText(h.shadowsClipped) && `shadows ${clippedText(h.shadowsClipped)}`, clippedText(h.highlightsClipped) && `highlights ${clippedText(h.highlightsClipped)}`].filter(Boolean)
    : [];
  return (
    <figure className="info-histogram">
      <svg viewBox="0 0 256 64" preserveAspectRatio="none" role="img" aria-label={h ? "Histogram of red, green, blue and brightness" : "Histogram loading"}>
        {h && (
          <>
            <path className="hist-red" d={h.red} />
            <path className="hist-green" d={h.green} />
            <path className="hist-blue" d={h.blue} />
            <path className="hist-luma" d={h.luma} />
          </>
        )}
      </svg>
      {clipped.length > 0 && <figcaption className="info-muted">Clipped: {clipped.join(", ")}</figcaption>}
    </figure>
  );
}

/** The viewer's photo details (I): histogram, date, size, colour, camera, lens, exposure, place, credits, all tags. */
export default function InfoPanel({ entry, onClose, onMessage }: Props) {
  const [info, setInfo] = useState<PhotoInfo | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let live = true;
    setInfo(null);
    setFailed(false);
    photoInfo(entry.path).then(
      (i) => live && setInfo(i),
      (e) => {
        console.error("photo_info failed", entry.path, e);
        if (live) setFailed(true);
      },
    );
    return () => {
      live = false;
    };
  }, [entry.path]);

  const rows = info ? infoRows(info, entry.modifiedMs) : [];
  const place = info && info.latitude !== null && info.longitude !== null ? [info.latitude, info.longitude] : null;
  return (
    <aside className="info-panel" aria-label="Photo info" onMouseMove={(e) => e.stopPropagation()}>
      <div className="info-head">
        <h2>Info</h2>
        <button type="button" className="btn icon" aria-label="Close info (I)" onMouseDown={keepFocus} onClick={onClose}>
          <CloseIcon />
        </button>
      </div>
      <p className="info-name" title={entry.path}>
        {entry.name}
      </p>
      <HistogramView entry={entry} />
      {failed && <p className="error">Couldn't read this file's details.</p>}
      {!info && !failed && <p className="info-muted">Reading…</p>}
      {info && (
        <dl className="info-rows">
          {rows.map((r) => (
            <div key={r.label}>
              <dt>{r.label}</dt>
              <dd>{r.value}</dd>
            </div>
          ))}
        </dl>
      )}
      {info && !info.camera && !info.exposure && !info.taken && <p className="info-muted">No camera details in this file.</p>}
      {place && (
        <button
          type="button"
          className="btn"
          onMouseDown={keepFocus}
          onClick={() =>
            openUrl(`https://www.openstreetmap.org/?mlat=${place[0]}&mlon=${place[1]}#map=15/${place[0]}/${place[1]}`).catch((e) => {
              console.error("open map failed", e);
              onMessage(`Couldn't open the map: ${String(e)}`, true);
            })
          }
        >
          Show on map
        </button>
      )}
      {info && info.details.length > 0 && (
        <details className="info-details">
          <summary onMouseDown={keepFocus}>
            <ChevronRightIcon />
            All details ({info.details.length})
          </summary>
          <dl className="info-rows">
            {info.details.map((d, i) => (
              <div key={`${d.label}-${i}`}>
                <dt>{d.label}</dt>
                <dd>{d.value}</dd>
              </div>
            ))}
          </dl>
        </details>
      )}
    </aside>
  );
}
