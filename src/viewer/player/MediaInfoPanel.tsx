import { useEffect, useState } from "react";
import { videoInfo, type VideoInfo } from "../../lib/api";
import type { Entry } from "../../lib/types";
import { useFilmEngine } from "../film/engine";
import { CloseIcon } from "../../topbar/icons";
import { probeSections, videoInfoSections, type InfoSection } from "./labels";
import { useMediaProbe } from "./useMediaProbe";

/** Whether the screen shows HDR right now (Windows' HDR switch). */
function hdrDisplay(): boolean {
  return typeof window.matchMedia === "function" && window.matchMedia("(dynamic-range: high)").matches;
}

interface Props {
  entry: Entry;
  onClose(): void;
}

/** The viewer's details of a video or sound (I): FFmpeg's reading, else Windows'. */
export default function MediaInfoPanel({ entry, onClose }: Props) {
  const probe = useMediaProbe(entry);
  const film = useFilmEngine()?.on === true && entry.kind === "video";
  const fallback = probe.state === "missing" || probe.state === "failed";
  const [info, setInfo] = useState<{ path: string; value: VideoInfo | null } | null>(null);
  useEffect(() => {
    if (!fallback) return;
    let live = true;
    videoInfo(entry.path).then(
      (value) => live && setInfo({ path: entry.path, value }),
      (e) => {
        console.error("video_info failed", entry.path, e);
        if (live) setInfo({ path: entry.path, value: null });
      },
    );
    return () => {
      live = false;
    };
  }, [fallback, entry.path]);
  const mf = info && info.path === entry.path ? info : null;

  let sections: InfoSection[] = [];
  let hdr: string | null = null;
  let dv5 = false;
  if (probe.state === "ready") {
    sections = probeSections(probe.probe, entry.size, film);
    hdr = probe.probe.video?.hdr ?? null;
    dv5 = probe.probe.video?.dolbyVisionProfile === 5;
  } else if (mf?.value) {
    sections = videoInfoSections(mf.value);
    hdr = mf.value.hdr;
  }
  const reading = probe.state === "loading" || (fallback && !mf);
  const failed = fallback && mf !== null && mf.value === null;

  return (
    <aside className="info-panel" aria-label={entry.kind === "video" ? "Video info" : "Sound info"} onMouseMove={(e) => e.stopPropagation()}>
      <div className="info-head">
        <h2>Info</h2>
        <button type="button" className="btn icon" aria-label="Close info (I)" onClick={onClose}>
          <CloseIcon />
        </button>
      </div>
      <p className="info-name" title={entry.path}>
        {entry.name}
      </p>
      {reading && <p className="info-muted">Reading…</p>}
      {failed && <p className="error">Couldn't read this file's details.</p>}
      {probe.state === "missing" && mf?.value && <p className="info-muted">Install FFmpeg for every sound track, subtitle and chapter.</p>}
      {hdr && !hdrDisplay() && <p className="info-note">HDR video: turn on HDR in Windows display settings for full brightness.</p>}
      {dv5 && !film && <p className="info-note">Dolby Vision profile 5 can't be shown correctly here: colours will look wrong.</p>}
      {sections.map((s) => (
        <section key={s.title} className="info-section">
          <h3>{s.title}</h3>
          <dl className="info-rows">
            {s.rows.map((r, i) => (
              <div key={`${r.label}-${i}`}>
                <dt>{r.label}</dt>
                <dd>{r.value}</dd>
              </div>
            ))}
          </dl>
        </section>
      ))}
    </aside>
  );
}
