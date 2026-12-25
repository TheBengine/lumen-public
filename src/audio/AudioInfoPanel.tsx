import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { audioInfo, audioSpectrum } from "../lib/api";
import { spectrumUrl } from "../lib/mediaUrl";
import type { AudioInfo, Entry } from "../lib/types";
import { CloseIcon } from "../topbar/icons";
import { useMediaProbe } from "../viewer/player/useMediaProbe";
import { audioInfoSections, withProbe } from "./audioInfoSections";
import { hzPosition, hzText } from "./audioModel";
import TagEditor from "./TagEditor";
import { useAnalysis } from "./useAnalysis";

/** CSS px height of the spectrogram. */
const SPECTRUM_H = 140;
const TICKS = [100, 1000, 10_000];

/**
 * The spectrogram (Rust draws it; asked for once the waveform is read, so the two never decode at
 * once) with frequency marks and the highest frequency the sound reaches.
 */
function Spectrum({ entry }: { entry: Entry }) {
  const [info, setInfo] = useState<{ cutoffHz: number | null; topHz: number; bottomHz: number } | null>(null);
  const [failed, setFailed] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => setWidth(box.current?.clientWidth ?? 0), []);
  useEffect(() => {
    let live = true;
    audioSpectrum(entry.path).then(
      (i) => live && setInfo(i),
      (e) => {
        console.error("audio_spectrum failed", entry.path, e);
        if (live) setFailed(true);
      },
    );
    return () => {
      live = false;
    };
  }, [entry.path]);
  const dpr = window.devicePixelRatio || 1;
  const reaches = info?.cutoffHz ? `Sound reaches ${hzText(info.cutoffHz)} of ${hzText(info.topHz)}.` : "No sound to measure.";
  return (
    <section className="info-section">
      <h3>Spectrum</h3>
      <div className="spectrum" ref={box} style={{ height: SPECTRUM_H }}>
        {info && width > 0 && (
          <>
            <img
              src={spectrumUrl(entry.path, width * dpr, SPECTRUM_H * dpr, entry.modifiedMs)}
              alt={`Spectrum over time. ${reaches}`}
              draggable={false}
              onError={() => setFailed(true)}
            />
            {TICKS.filter((hz) => hz < info.topHz).map((hz) => (
              <span key={hz} className="spectrum-tick" style={{ top: `${hzPosition(hz, info.bottomHz, info.topHz)}%` }} aria-hidden="true">
                {hzText(hz)}
              </span>
            ))}
          </>
        )}
      </div>
      <p className={failed ? "error" : "info-muted"}>{failed ? "Couldn't measure the spectrum." : info ? reaches : "Measuring…"}</p>
    </section>
  );
}

interface Props {
  entry: Entry;
  onClose(): void;
}

/**
 * The viewer's details of a sound (I): format, every tag, loudness and ReplayGain, lyrics; with
 * FFmpeg also each sound track and the chapters.
 */
export default function AudioInfoPanel({ entry, onClose }: Props) {
  const [info, setInfo] = useState<{ path: string; value: AudioInfo | null } | null>(null);
  const { analysis, percent, failed } = useAnalysis(entry.path);
  const probe = useMediaProbe(entry);
  // Read again after the tags were changed here.
  const [reads, setReads] = useState(0);
  useEffect(() => {
    let live = true;
    audioInfo(entry.path).then(
      (value) => live && setInfo({ path: entry.path, value }),
      (e) => {
        console.error("audio_info failed", entry.path, e);
        if (live) setInfo({ path: entry.path, value: null });
      },
    );
    return () => {
      live = false;
    };
  }, [entry.path, reads]);
  const mine = info && info.path === entry.path ? info : null;
  const sections = withProbe(audioInfoSections(mine?.value ?? null, analysis, entry.size), probe.state === "ready" ? probe.probe : null);
  const lyrics = mine?.value?.tags?.lyrics ?? null;

  return (
    <aside className="info-panel" aria-label="Sound info" onMouseMove={(e) => e.stopPropagation()}>
      <div className="info-head">
        <h2>Info</h2>
        <button type="button" className="btn icon" aria-label="Close info (I)" onClick={onClose}>
          <CloseIcon />
        </button>
      </div>
      <p className="info-name" title={entry.path}>
        {entry.name}
      </p>
      {!mine && <p className="info-muted">Reading…</p>}
      {mine && mine.value === null && !analysis && <p className="error">Couldn't read this file's details.</p>}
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
      {mine && mine.value && <TagEditor key={entry.path} entry={entry} tags={mine.value.tags ?? null} onSaved={() => setReads((n) => n + 1)} />}
      {!analysis && !failed && mine && <p className="info-muted">Measuring loudness… {percent} %</p>}
      {analysis && <Spectrum entry={entry} />}
      {lyrics && (
        <section className="info-section">
          <h3>Lyrics</h3>
          <p className="info-lyrics">{lyrics}</p>
        </section>
      )}
    </aside>
  );
}
