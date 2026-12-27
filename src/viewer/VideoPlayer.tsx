// Which player a file gets: films and sound play in the film engine when it is there, and in the
// webview when it isn't, is turned off, or can't play the file.
import { useState } from "react";
import { AddonDownload } from "../addons/AddonControl";
import { useAddon } from "../addons/useAddon";
import { FILM_ENGINE, useFilmEngine } from "./film/engine";
import FilmPlayer from "./film/FilmPlayer";
import { filmPrefs, storeFilmPrefs } from "./film/filmPrefs";
import MusicPlayer from "./music/MusicPlayer";
import MediaPlayer, { type PlayerProps } from "./MediaPlayer";

/** Offers the film engine over the simpler player, until it is installed or turned down. */
function EngineOffer() {
  const { status } = useAddon(FILM_ENGINE);
  const [open, setOpen] = useState(() => filmPrefs().offer);
  if (!open || !status) return null;
  return (
    <div className="engine-offer resume-note" role="status">
      {status.installed ? "The film engine is ready. It plays the next video you open." : "Films look and sound better with Lumen's film engine."}
      <AddonDownload id={FILM_ENGINE} name="the film engine" />
      {!status.downloading && (
        <button
          type="button"
          className="btn"
          onClick={() => {
            storeFilmPrefs({ offer: false });
            setOpen(false);
          }}
        >
          {status.installed ? "OK" : "Not now"}
        </button>
      )}
    </div>
  );
}

export default function VideoPlayer({ fullscreen, ...props }: PlayerProps & { fullscreen: boolean }) {
  const engine = useFilmEngine();
  const [failed, setFailed] = useState(false);
  if (engine === null) return <div className="media-player" aria-busy="true" />;
  const isVideo = props.entry.kind === "video";
  if (engine.on && !failed) {
    const onFailed = () => setFailed(true);
    return isVideo ? <FilmPlayer {...props} fullscreen={fullscreen} onFailed={onFailed} /> : <MusicPlayer {...props} onFailed={onFailed} />;
  }
  return (
    <>
      <MediaPlayer {...props} />
      {isVideo && !engine.installed && <EngineOffer />}
    </>
  );
}
