// The film player: the engine (libmpv, src-tauri/src/film) draws the picture under the see-through
// page; everything else is Lumen's own controls. MediaPlayer is its webview counterpart.
import { useEffect, useImperativeHandle, useRef, useState } from "react";
import { formatDuration } from "../../grid/duration";
import { keepDisplayAwake } from "../../lib/api";
import { createSeeker, shotLabel } from "../capture";
import type { PlayerProps } from "../MediaPlayer";
import { delayLabel } from "../player/cues";
import { FLAT } from "../player/equalizer";
import GoToDialog from "../player/GoToDialog";
import Osd, { useOsd } from "../player/Osd";
import PlayerControls from "../player/PlayerControls";
import SettingsPanel from "../player/SettingsPanel";
import SkipIntro from "../player/SkipIntro";
import { sessionSound, usableDelay, type SoundSettings } from "../player/sound";
import { storeSoundPrefs } from "../player/soundPrefs";
import { storedSoundLanguage } from "../player/storedLanguage";
import { positionLabel } from "../player/time";
import { SPEECH_KEY } from "../player/speechApi";
import { SpeechLayer, SpeechNote, SpeechSettings, useSpeech, useSpeechOption } from "../player/speech";
import { usePicture } from "../player/usePicture";
import { usePlayerActions } from "../player/usePlayerActions";
import { useResume } from "../player/useResume";
import { useVolume } from "../player/useVolume";
import TvSection, { TvNote } from "../tv/TvSection";
import { useTv } from "../tv/useTv";
import { filmMatchRate, filmPower, filmRestoreRate, type AfterFilm, type Area } from "./filmApi";
import { FilmMedia } from "./FilmMedia";
import { filmPrefs, storeFilmPrefs, type FilmPrefs } from "./filmPrefs";
import { NO_EXTRAS, PictureTools, ScreenAndAfter, SecondSubtitles, SoundOutput, type PictureExtras } from "./FilmSettings";
import { enginePlace, engineVolume, nextQuarter } from "./place";
import { chaptersOf } from "./tracks";
import { useFilmTracks } from "./useFilmTracks";

export const FILM_SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4, 8];
/** Seconds to change one's mind before the computer sleeps or shuts down. */
const COUNTDOWN_S = 30;
/** The controls' height; in movie mode subtitles stay above them. */
const CONTROLS_PX = 56;

/** Kept from film to film until Lumen closes. */
const session: { sharpen: number; after: AfterFilm } = { sharpen: 0, after: "nothing" };

const areaOf = (el: HTMLElement): Area => {
  const r = el.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  const [x, y] = [Math.round(r.left * dpr), Math.round(r.top * dpr)];
  return { x, y, width: Math.round(r.right * dpr) - x, height: Math.round(r.bottom * dpr) - y };
};

interface Props extends PlayerProps {
  /** Lumen fills the screen (movie mode included). */
  fullscreen: boolean;
  /** The engine can't play this file. */
  onFailed(): void;
}

export default function FilmPlayer({ entry, handle, onBackgroundClick, onToggleFullscreen, onEnded, onPlaying, movie = false, onPrev, onNext, alwaysOnTop, onAlwaysOnTop, onLayoutChange, fullscreen, onFailed }: Props) {
  const [media] = useState(() => new FilmMedia());
  const mediaRef = useRef(media);
  const { text: osdText, show: osd } = useOsd();
  const [playing, setPlaying] = useState(false);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [fps, setFps] = useState<number | null>(null);
  const [shown, setShown] = useState(false);
  const [speed, setSpeed] = useState(1);

  const tv = useTv(entry.path, {
    now: () => seeker.target(),
    pause: () => media.pause(),
    back: (t) => seekHere(t),
    audio: () => Math.max(0, sounds.findIndex((s) => s.key === (sound || sounds[0]?.key))),
    subtitles: () => subtitles.forTv(),
  });
  const onTv = tv.status;
  const vol = useVolume(osd, false, tv.volume);

  const seeker = useRef(createSeeker(() => media)).current;
  const seekHere = (t: number) => {
    seeker.seek(t);
    setTime(t);
  };
  const seekTo = (t: number) => (onTv ? tv.seek(t) : seekHere(t));
  const resume = useResume(entry.path, true, mediaRef, seekHere);
  const { sounds, sound, soundStream, chooseSound, subtitles } = useFilmTracks(media, entry.path, osd, useSpeechOption());
  const speech = useSpeech({ path: entry.path, on: subtitles.first === SPEECH_KEY, stream: soundStream, time, delayMs: subtitles.delayMs, osd });
  const chapters = chaptersOf(media.chapters, duration);

  // --- settings that last ---
  const [prefs, setPrefs] = useState(filmPrefs);
  const changePrefs = (change: Partial<FilmPrefs>) => setPrefs(storeFilmPrefs(change));
  const [after, setAfterState] = useState<AfterFilm>(session.after);
  const setAfter = (a: AfterFilm) => {
    session.after = a;
    setAfterState(a);
  };

  // --- picture ---
  const [stage, setStage] = useState<HTMLDivElement | null>(null);
  const [extras, setExtras] = useState<PictureExtras>({ ...NO_EXTRAS, sharpen: session.sharpen });
  const changeExtras = (change: Partial<PictureExtras>) => {
    if (change.sharpen !== undefined) session.sharpen = change.sharpen;
    if (change.quarter !== undefined) osd(`Turned ${change.quarter}°`);
    setExtras((x) => ({ ...x, ...change }));
  };
  const picture = usePicture(stage, media, null, osd, extras.quarter);
  const { box, view, mode, adjust } = picture;
  useEffect(() => {
    if (!box) return;
    for (const [name, value] of enginePlace(view, box, mode, extras.quarter)) media.set(name, value);
  }, [media, box, view, mode, extras.quarter]);
  useEffect(() => {
    media.set("video-rotate", String(extras.quarter));
    media.set("deinterlace", extras.deinterlace);
  }, [media, extras.quarter, extras.deinterlace]);
  useEffect(() => media.picture(extras.sharpen / 100, extras.mirror), [media, extras.sharpen, extras.mirror]);
  useEffect(() => {
    media.set("brightness", String(adjust.brightness));
    media.set("contrast", String(adjust.contrast));
    media.set("saturation", String(adjust.saturation));
  }, [media, adjust]);
  const lift = movie && view.h > 0 ? 100 * (1 - CONTROLS_PX / view.h) : 100;
  useEffect(() => media.set("sub-pos", lift.toFixed(1)), [media, lift]);

  // --- sound ---
  const [effects, setEffects] = useState(sessionSound);
  const [delayMs, setDelayMs] = useState(0);
  const changeSound = ({ delayMs: delay, ...rest }: Partial<SoundSettings>) => {
    if (delay !== undefined) {
      const d = usableDelay(delay, true);
      setDelayMs(d);
      osd(`Audio delay ${delayLabel(d)}`);
    }
    if (Object.keys(rest).length === 0) return;
    const next = { ...effects, ...rest };
    Object.assign(sessionSound, next);
    if (rest.eq) storeSoundPrefs({ eq: rest.eq });
    setEffects(next);
    if (rest.boost !== undefined) osd(`Volume boost ${Math.round(rest.boost * 100)} %`);
    if (rest.night !== undefined) osd(rest.night ? "Night mode on" : "Night mode off");
    if (rest.voice !== undefined) osd(rest.voice ? "Voice boost on" : "Voice boost off");
  };
  useEffect(() => {
    media.set("volume", engineVolume(vol.own));
    media.set("mute", vol.ownMuted ? "yes" : "no");
  }, [media, vol.own, vol.ownMuted]);
  useEffect(() => media.set("audio-delay", String(delayMs / 1000)), [media, delayMs]);
  // Filters need decoded sound: they are off while the receiver decodes.
  useEffect(
    () => media.sound(prefs.passthrough ? { boost: 1, night: false, voice: false, eq: FLAT } : effects),
    [media, effects, prefs.passthrough],
  );
  useEffect(() => {
    media.set("audio-device", prefs.device);
    media.set("audio-spdif", prefs.passthrough ? "ac3,eac3,dts-hd,truehd" : "");
    media.set("audio-exclusive", prefs.exclusive ? "yes" : "no");
  }, [media, prefs.device, prefs.passthrough, prefs.exclusive]);

  // A video starts over when it ends, but not a film in movie mode or one something waits for.
  const loops = !movie && after === "nothing";
  useEffect(() => media.set("loop-file", loops ? "inf" : "no"), [media, loops]);

  // --- keys, wheel, A-B repeat, dialogs ---
  const actions = usePlayerActions({
    media: () => media,
    now: () => onTv?.time ?? seeker.target(),
    seekTo,
    osd,
    isVideo: true,
    chapters,
    speeds: FILM_SPEEDS,
    speed,
    setSpeed: (s) => {
      media.playbackRate = s;
      setSpeed(s);
    },
    stepFrame: (dir) => void (onTv ?? media.step(dir > 0)),
    changeSubDelay: subtitles.changeDelay,
    cycleAspect: picture.cycleAspect,
    rotate: (dir) => changeExtras({ quarter: nextQuarter(extras.quarter, dir) }),
    onLayoutChange,
    volume: vol,
  });
  const paused = () => (onTv ? onTv.state === "paused" : media.paused);
  const toggle = () => {
    if (onTv) tv.toggle();
    else if (media.paused) void media.play();
    else media.pause();
  };

  // --- the countdown after the film ---
  const [left, setLeft] = useState<number | null>(null);
  useEffect(() => {
    if (left === null || after === "nothing") return;
    const id = window.setTimeout(() => {
      if (left > 1) return setLeft(left - 1);
      setLeft(null);
      // Once: waking the computer again must not send it back to sleep after the next film.
      session.after = "nothing";
      setAfterState("nothing");
      filmPower(after).catch((e) => {
        console.error("film_power failed", after, e);
        osd(after === "sleep" ? "The computer could not go to sleep" : "The computer could not be shut down");
      });
    }, 1000);
    return () => window.clearTimeout(id);
  }, [left, after, osd]);

  // --- the engine's events ---
  const on = {
    loadedmetadata: () => resume.loaded(media),
    canplay: () => setShown(true),
    seeked: () => {
      seeker.seeked();
      setTime(seeker.target());
    },
    timeupdate: () => {
      resume.track(media);
      const back = actions.loopBack(media.currentTime);
      if (back !== null) seekHere(back);
      else setTime(seeker.target());
    },
    durationchange: () => setDuration(media.duration),
    fps: () => setFps(media.fps),
    play: () => {
      setPlaying(true);
      onPlaying?.(true);
    },
    pause: () => {
      setPlaying(false);
      onPlaying?.(false);
    },
    ended: () => {
      if (after !== "nothing") setLeft(COUNTDOWN_S);
      else if (movie) onEnded?.();
    },
    error: onFailed,
    key: (e: Event) => {
      const key = (e as CustomEvent<string>).detail;
      if (key === "next") onNext?.();
      else if (key === "prev") onPrev?.();
      else if (key === "play" ? paused() : key === "pause" ? !paused() : key === "toggle") toggle();
    },
  };
  const latest = useRef(on);
  latest.current = on;
  useEffect(() => {
    const names = Object.keys(latest.current) as (keyof typeof on)[];
    const run = (e: Event) => latest.current[e.type as keyof typeof on](e);
    for (const n of names) media.addEventListener(n, run);
    return () => {
      for (const n of names) media.removeEventListener(n, run);
    };
  }, [media]);

  // Opening comes after the effects above: what they set goes along with it.
  useEffect(() => {
    if (!stage) return;
    media.set("aid", "auto");
    media.set("alang", storedSoundLanguage() ?? "");
    media.open(entry.path, areaOf(stage));
    let last = "";
    const place = () => {
      const area = areaOf(stage);
      const key = JSON.stringify(area);
      if (key === last) return;
      last = key;
      media.place(area);
    };
    const ro = new ResizeObserver(place);
    ro.observe(stage);
    return () => {
      ro.disconnect();
      media.close();
    };
  }, [media, stage, entry.path]);

  // The page lets the picture through once there is one (app.css, "film engine").
  useEffect(() => {
    if (!shown) return;
    const page = document.documentElement;
    page.classList.add("film-on");
    return () => page.classList.remove("film-on");
  }, [shown]);

  useEffect(() => {
    if (!playing) return;
    const keep = (on: boolean) => keepDisplayAwake(on).catch((e) => console.error("keep_display_awake failed", e));
    void keep(true);
    return () => void keep(false);
  }, [playing]);

  // --- the screen's refresh rate ---
  const matching = prefs.matchRate && fullscreen && fps !== null;
  useEffect(() => {
    if (!matching) return;
    filmMatchRate(fps).then(
      (hz) => hz !== null && osd(`Screen: ${hz} Hz`),
      (e) => {
        console.error("film_match_rate failed", e);
        osd("The screen's refresh rate could not be changed");
      },
    );
    return () => void filmRestoreRate().catch((e) => console.error("film_restore_rate failed", e));
  }, [matching, fps, osd]);

  useImperativeHandle(handle, () => ({
    toggle,
    act: actions.act,
    capture: () => {
      if (!shown) return null;
      const label = shotLabel(media.currentTime);
      return media.capture().then((png) => ({ png, label }));
    },
    chapter: actions.chapter,
    escape: () => {
      if (left !== null) {
        setLeft(null);
        return true;
      }
      return actions.escape();
    },
  }));

  return (
    <div
      className={movie ? "media-player film movie" : "media-player film"}
      onClick={(e) => {
        if (e.target === e.currentTarget) onBackgroundClick();
      }}
      onWheel={vol.onWheel}
    >
      <div
        className="video-stage"
        ref={setStage}
        onClick={(e) => {
          if (e.target === e.currentTarget) onBackgroundClick();
        }}
      >
        <div
          className={`film-surface${picture.canPan ? " pannable" : ""}`}
          style={box ? { left: box.left, top: box.top, width: box.width, height: box.height } : undefined}
          {...picture.handlers}
          onClick={() => {
            if (!picture.consumeDrag()) toggle();
          }}
          onDoubleClick={onToggleFullscreen}
        />
        <SpeechLayer speech={speech} size={subtitles.size} />
      </div>
      <Osd text={osdText} />
      <SkipIntro path={entry.path} time={onTv?.time ?? time} duration={duration} onSkip={seekTo} />
      <div className="player-notes">
        <TvNote tv={tv} />
        <SpeechNote speech={speech} />
        {resume.resumedAt !== null && (
          <div className="resume-note" role="status">
            Resumed at {formatDuration(resume.resumedAt)}
            <button
              type="button"
              className="btn"
              onClick={() => {
                seekTo(0);
                resume.dismiss();
              }}
            >
              Start over
            </button>
          </div>
        )}
        {left !== null && (
          <div className="resume-note" role="alert">
            {after === "sleep" ? "The computer goes to sleep" : "The computer shuts down"} in {left} s
            <button type="button" className="btn" autoFocus onClick={() => setLeft(null)}>
              Cancel
            </button>
          </div>
        )}
      </div>
      {actions.settingsOpen && (
        <SettingsPanel
          isVideo
          sound={{ ...effects, delayMs }}
          onSound={changeSound}
          sidecar
          subtitles={subtitles}
          picture={{
            ...picture,
            reset: () => {
              setExtras(NO_EXTRAS);
              session.sharpen = 0;
              picture.reset();
            },
          }}
          alwaysOnTop={alwaysOnTop}
          onAlwaysOnTop={onAlwaysOnTop}
          film={{
            sound: <SoundOutput list={() => media.get("audio-device-list")} prefs={prefs} onPrefs={changePrefs} />,
            subtitles: (
              <>
                <SecondSubtitles options={subtitles.options.filter((o) => o.key !== SPEECH_KEY)} value={subtitles.second} first={subtitles.first} onPick={subtitles.chooseSecond} />
                <SpeechSettings speech={speech} />
              </>
            ),
            picture: <PictureTools value={extras} onChange={changeExtras} />,
            after: <ScreenAndAfter prefs={prefs} onPrefs={changePrefs} after={after} onAfter={setAfter} />,
          }}
          tv={<TvSection tv={tv} speech={subtitles.first === SPEECH_KEY} />}
          onContactSheet={() => actions.contactSheet(entry.path)}
          onClose={() => actions.setSettingsOpen(false)}
        />
      )}
      {actions.goToOpen && (
        <GoToDialog
          time={onTv?.time ?? time}
          duration={duration}
          onGo={(t) => {
            seekTo(t);
            osd(positionLabel(t));
          }}
          onClose={() => actions.setGoToOpen(false)}
        />
      )}
      <PlayerControls
        over={movie}
        playing={onTv ? !paused() : playing}
        onToggle={toggle}
        time={onTv?.time ?? time}
        duration={duration}
        onSeek={seekTo}
        chapters={chapters}
        ab={actions.ab}
        previewPath={entry.path}
        volume={vol.volume}
        muted={vol.muted}
        onVolume={vol.slide}
        onMute={vol.toggleMute}
        subtitles={subtitles.options}
        subtitle={subtitles.first}
        onSubtitle={subtitles.choose}
        tracks={sounds}
        track={sound}
        onTrack={chooseSound}
        speeds={FILM_SPEEDS}
        speed={speed}
        onSpeed={actions.changeSpeed}
        settingsOpen={actions.settingsOpen}
        onSettings={() => actions.setSettingsOpen((o) => !o)}
      />
    </div>
  );
}
