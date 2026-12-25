import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { audioInfo } from "../lib/api";
import { coverUrl, thumbUrl } from "../lib/mediaUrl";
import type { AudioInfo, Entry } from "../lib/types";
import { AudioIcon } from "../topbar/icons";
import { bylineText, describeAudio, trackText } from "./audioModel";
import { useAnalysis } from "./useAnalysis";
import Waveform from "./Waveform";

interface Props {
  entry: Entry;
  time: number;
  duration: number;
  onSeek(time: number): void;
}

/** The largest the cover box gets (CSS px), see `.audio-cover`. */
const COVER_MAX = 420;

/**
 * The listening view of a sound: cover, title, artist, album and year, track, format and a
 * waveform to seek in (drawn while the sound is read).
 */
export default function AudioArt({ entry, time, duration, onSeek }: Props) {
  const [info, setInfo] = useState<AudioInfo | null>(null);
  const { analysis, partial } = useAnalysis(entry.path);
  // The cover from Rust (embedded or the folder's picture) at the box's real pixel size, then the
  // shell thumbnail, then the icon.
  const [cover, setCover] = useState<"cover" | "thumb" | "none">("cover");
  const coverBox = useRef<HTMLDivElement>(null);
  const [edge, setEdge] = useState(COVER_MAX);
  useLayoutEffect(() => {
    const w = coverBox.current?.clientWidth ?? 0;
    // Steps of 64 px, so a window resize does not fetch a new cover for every pixel.
    if (w > 0) setEdge(Math.ceil((w * (window.devicePixelRatio || 1)) / 64) * 64);
  }, []);

  useEffect(() => {
    let live = true;
    audioInfo(entry.path).then(
      (i) => live && setInfo(i),
      (e) => console.error("audio_info failed", entry.path, e),
    );
    return () => {
      live = false;
    };
    // A new version of the file (tags edited in the info panel) is read again.
  }, [entry.path, entry.modifiedMs]);

  const shown = info ?? analysis?.info ?? null;
  const title = shown?.title ?? entry.name.replace(/\.[^.]+$/, "");
  const byline = shown ? bylineText(shown) : "";
  const track = trackText(info?.tags);

  return (
    <div className="audio-art">
      <div className="audio-cover" ref={coverBox}>
        {cover === "none" ? (
          <AudioIcon />
        ) : (
          <img
            key={cover}
            src={cover === "cover" ? coverUrl(entry.path, edge, entry.modifiedMs) : thumbUrl(entry.path, entry.modifiedMs)}
            alt=""
            draggable={false}
            onError={() => setCover((c) => (c === "cover" ? "thumb" : "none"))}
          />
        )}
      </div>
      <div className="audio-meta">
        <h2 className="audio-title" title={entry.name}>
          {title}
        </h2>
        {byline && <p className="audio-byline">{byline}</p>}
        {track && <p className="audio-format">{track}</p>}
        {shown && (
          <p className="audio-format">
            {describeAudio(shown)}
            {shown.lossless ? " · Lossless" : ""}
          </p>
        )}
      </div>
      <Waveform
        path={entry.path}
        analysis={analysis}
        partial={partial}
        duration={duration || analysis?.duration || 0}
        time={time}
        onSeek={onSeek}
        label="Seek"
      />
    </div>
  );
}
