import { useEffect, useRef, useState } from "react";
import { tvSearch, type Tv } from "./tvApi";
import type { TvControl } from "./useTv";

const reason = (error: string) => (error === "ffmpeg_missing" ? "The TV can't play this file as it is, and converting it needs FFmpeg." : error);

/** "TV" in the player's settings. `speech`: the subtitles are the ones Lumen makes from the speech. Lumen looks for televisions only when the button is pressed. */
export default function TvSection({ tv, speech = false }: { tv: TvControl; speech?: boolean }) {
  const [found, setFound] = useState<Tv[] | "searching" | "failed" | null>(null);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => void (live.current = false);
  }, []);
  const search = () => {
    setFound("searching");
    tvSearch().then(
      (list) => live.current && setFound(list),
      (e) => {
        console.error("tv_search failed", e);
        if (live.current) setFound("failed");
      },
    );
  };
  const twice = (t: Tv) => Array.isArray(found) && found.some((o) => o !== t && o.name === t.name);
  return (
    <div className="settings-section">
      <h3>TV</h3>
      {tv.status ? (
        <>
          <div className="settings-row">
            <span>Playing on {tv.status.tv}</span>
            <span className="settings-buttons">
              <button type="button" className="btn" onClick={tv.stop}>
                Stop
              </button>
            </span>
          </div>
          {tv.status.converting && <p className="settings-hint">Converted on the way: jumping takes a moment.</p>}
          {(tv.status.withoutSubtitles || speech) && <p className="settings-hint">These subtitles can't be sent to this TV.</p>}
        </>
      ) : (
        <>
          <button type="button" className="btn settings-reset" disabled={found === "searching"} onClick={search}>
            {found === "searching" ? "Looking for TVs…" : found === null ? "Play on a TV…" : "Look again"}
          </button>
          {Array.isArray(found) && found.length > 0 && (
            <div className="settings-chips" role="group" aria-label="TVs">
              {found.map((t) => (
                <button key={t.id} type="button" className="chip" onClick={() => void tv.start(t)}>
                  {twice(t) ? `${t.name} (${t.kind})` : t.name}
                </button>
              ))}
            </div>
          )}
          <p className="settings-hint" role="status">
            {found === "failed"
              ? "The search failed."
              : Array.isArray(found) && found.length === 0
                ? "No TV answered. It has to be on, and on the same network as this computer."
                : Array.isArray(found)
                  ? "The TV fetches the film from this computer. Windows may ask whether Lumen may use the network."
                  : "Chromecast and smart TVs on your network."}
          </p>
        </>
      )}
      {tv.error && (
        <p className="error" role="alert">
          {reason(tv.error)}
        </p>
      )}
    </div>
  );
}

/** Over the picture while the film plays on a television. */
export function TvNote({ tv }: { tv: TvControl }) {
  if (!tv.status) return null;
  return (
    <div className="resume-note" role="status">
      {tv.status.state === "loading" ? "Starting on" : "Playing on"} {tv.status.tv}
      <button type="button" className="btn" onClick={tv.stop}>
        Stop
      </button>
    </div>
  );
}
