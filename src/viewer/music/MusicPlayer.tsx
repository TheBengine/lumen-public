// The sound player in the film engine: the next sound is queued in it and follows without a pause.
// MediaPlayer is its webview counterpart. Remount per file; the running sound is handed over.
import { useEffect, useImperativeHandle, useRef, useState } from "react";
import AudioArt from "../../audio/AudioArt";
import { createSeeker } from "../capture";
import { FILM_SPEEDS } from "../film/FilmPlayer";
import { filmPrefs, storeFilmPrefs, type FilmPrefs } from "../film/filmPrefs";
import { SoundOutput } from "../film/FilmSettings";
import { engineVolume } from "../film/place";
import { chaptersOf } from "../film/tracks";
import type { PlayerProps } from "../MediaPlayer";
import GoToDialog from "../player/GoToDialog";
import Osd, { useOsd } from "../player/Osd";
import PlayerControls from "../player/PlayerControls";
import SettingsPanel from "../player/SettingsPanel";
import { sessionSound, type SoundSettings } from "../player/sound";
import { useSoundHold } from "../player/soundHold";
import { soundPrefs, storeSoundPrefs } from "../player/soundPrefs";
import { positionLabel } from "../player/time";
import { usePlayerActions } from "../player/usePlayerActions";
import { useSoundGain } from "../player/useSoundGain";
import { useVolume } from "../player/useVolume";
import { musicDevices } from "./musicApi";
import { arrived, MusicMedia } from "./MusicMedia";

interface Props extends PlayerProps {
  /** The engine can't play this file. */
  onFailed(): void;
}

export default function MusicPlayer({ entry, handle, onBackgroundClick, onEnded, onPlaying, onPrev, onNext, next = null, order = null, alwaysOnTop, onAlwaysOnTop, onLayoutChange, onFailed }: Props) {
  const [media] = useState(() => arrived(entry.path) ?? new MusicMedia(entry.path));
  const mediaRef = useRef(media);
  const { text: osdText, show: osd } = useOsd();
  // A sound the engine went on to is already under way.
  const [playing, setPlaying] = useState(!media.paused);
  const [time, setTime] = useState(media.currentTime);
  const [duration, setDuration] = useState(media.duration);
  const [speed, setSpeed] = useState(media.playbackRate);
  const vol = useVolume(osd, media.muted);

  const seeker = useRef(createSeeker(() => media)).current;
  const seekTo = (t: number) => {
    seeker.seek(t);
    setTime(t);
  };
  // The file rewritten (tags): let go of it meanwhile, then go on from the same moment.
  const hold = useSoundHold({ path: entry.path, enabled: true, modifiedMs: entry.modifiedMs, source: "native", media: mediaRef, now: () => seeker.target(), seekTo, onFailed });

  // --- sound ---
  const [prefs, setPrefs] = useState(filmPrefs);
  const changePrefs = (change: Partial<FilmPrefs>) => setPrefs(storeFilmPrefs(change));
  const [effects, setEffects] = useState(sessionSound);
  const changeSound = ({ delayMs: _, ...change }: Partial<SoundSettings>) => {
    const all = { ...effects, ...change };
    Object.assign(sessionSound, all);
    setEffects(all);
    if (change.eq) storeSoundPrefs({ eq: change.eq });
    if (change.boost !== undefined) osd(`Volume boost ${Math.round(change.boost * 100)} %`);
    if (change.night !== undefined) osd(change.night ? "Night mode on" : "Night mode off");
    if (change.voice !== undefined) osd(change.voice ? "Voice boost on" : "Voice boost off");
  };
  const [even, setEven] = useState(() => soundPrefs().even);
  const { gain, waiting } = useSoundGain({ path: entry.path, order, what: "now", on: even, known: media.live ? media.gain : null });
  const follows = next === entry.path ? null : next;
  // Measured only once this sound's own gain is there, so the two don't share the disk.
  const after = useSoundGain({ path: gain === null ? null : follows, order, what: "next", on: even });

  useEffect(() => {
    media.set("volume", engineVolume(vol.volume));
    media.set("mute", vol.muted ? "yes" : "no");
  }, [media, vol.volume, vol.muted]);
  useEffect(() => {
    media.set("audio-device", prefs.device);
    media.set("audio-exclusive", prefs.exclusive ? "yes" : "no");
  }, [media, prefs.device, prefs.exclusive]);
  // Repeat this sound: the engine starts it over, without a pause too.
  useEffect(() => media.set("loop-file", next === entry.path ? "inf" : "no"), [media, next, entry.path]);

  // --- keys, wheel, A-B repeat, dialogs ---
  const chapters = chaptersOf(media.chapters, duration);
  const [, redraw] = useState(0);
  const actions = usePlayerActions({
    media: () => media,
    now: () => seeker.target(),
    seekTo,
    osd,
    isVideo: false,
    settingsStart: media.panel,
    chapters,
    speeds: FILM_SPEEDS,
    speed,
    setSpeed: (s) => {
      media.playbackRate = s;
      setSpeed(s);
    },
    stepFrame: () => {},
    changeSubDelay: () => {},
    cycleAspect: () => {},
    onLayoutChange,
    volume: vol,
  });
  media.panel = actions.settingsOpen;
  const toggle = () => {
    if (media.paused) void media.play();
    else media.pause();
  };

  // --- the engine's events ---
  const on = {
    loadedmetadata: () => hold.loaded(media),
    seeked: () => {
      seeker.seeked();
      setTime(seeker.target());
    },
    timeupdate: () => {
      if (hold.holding.current) return;
      const back = actions.loopBack(media.currentTime);
      if (back !== null) seekTo(back);
      else setTime(seeker.target());
    },
    durationchange: () => setDuration(media.duration),
    chapters: () => redraw((n) => n + 1),
    play: () => {
      setPlaying(true);
      onPlaying?.(true);
    },
    pause: () => {
      if (hold.holding.current) return;
      setPlaying(false);
      onPlaying?.(false);
    },
    // At the end with nothing queued, or gone on to the queued sound: the viewer shows what follows.
    ended: () => onEnded?.(),
    advance: () => onEnded?.(),
    error: onFailed,
    key: (e: Event) => {
      const key = (e as CustomEvent<string>).detail;
      if (key === "next") onNext?.();
      else if (key === "prev") onPrev?.();
      else if (key === "play" ? media.paused : key === "pause" ? !media.paused : key === "toggle") toggle();
    },
  };
  const latest = useRef(on);
  latest.current = on;
  useEffect(() => {
    const names = Object.keys(latest.current) as (keyof typeof on)[];
    const run = (e: Event) => latest.current[e.type as keyof typeof on](e);
    for (const n of names) media.addEventListener(n, run);
    // What a sound taken over told before anyone listened.
    if (media.broken) latest.current.error();
    else if (media.live) {
      setTime(media.currentTime);
      setDuration(media.duration);
      if (!media.paused) latest.current.play();
    }
    return () => {
      for (const n of names) media.removeEventListener(n, run);
    };
  }, [media]);

  // --- opening, after the effects above: what they set goes along with it ---
  const start = useRef({ gain, effects });
  start.current = { gain, effects };
  const held = hold.held || waiting;
  useEffect(() => {
    if (held) return;
    if (media.live) media.claim();
    else media.open(start.current.gain ?? 0, start.current.effects);
  }, [media, held]);
  useEffect(() => () => media.close(), [media]);
  useEffect(() => {
    if (gain !== null && media.live) media.sound(effects, gain);
  }, [media, effects, gain]);
  const nextGain = after.gain ?? gain ?? 0;
  useEffect(() => {
    if (!held) media.queue(follows === null ? null : { path: follows, gain: nextGain });
  }, [media, held, follows, nextGain]);

  useImperativeHandle(handle, () => ({
    toggle,
    act: actions.act,
    capture: () => null,
    chapter: actions.chapter,
    escape: actions.escape,
  }));

  return (
    <div
      className="media-player"
      onClick={(e) => {
        if (e.target === e.currentTarget) onBackgroundClick();
      }}
      onWheel={vol.onWheel}
    >
      <AudioArt entry={entry} time={time} duration={duration > 0 ? duration : 0} onSeek={seekTo} />
      <Osd text={osdText} />
      {actions.settingsOpen && (
        <SettingsPanel
          isVideo={false}
          sound={{ ...effects, delayMs: 0 }}
          onSound={changeSound}
          sidecar={false}
          even={{ on: even, set: (v) => setEven(storeSoundPrefs({ even: v }).even) }}
          alwaysOnTop={alwaysOnTop}
          onAlwaysOnTop={onAlwaysOnTop}
          film={{ sound: <SoundOutput music list={() => musicDevices(media.number)} prefs={prefs} onPrefs={changePrefs} /> }}
          onClose={() => actions.setSettingsOpen(false)}
        />
      )}
      {actions.goToOpen && (
        <GoToDialog
          time={time}
          duration={duration}
          onGo={(t) => {
            seekTo(t);
            osd(positionLabel(t));
          }}
          onClose={() => actions.setGoToOpen(false)}
        />
      )}
      <PlayerControls
        over={false}
        playing={playing}
        onToggle={toggle}
        time={time}
        duration={duration > 0 ? duration : 0}
        onSeek={seekTo}
        chapters={chapters}
        ab={actions.ab}
        previewPath={null}
        volume={vol.volume}
        muted={vol.muted}
        onVolume={vol.slide}
        onMute={vol.toggleMute}
        subtitles={[]}
        subtitle=""
        onSubtitle={() => {}}
        tracks={[]}
        track=""
        onTrack={() => {}}
        speeds={FILM_SPEEDS}
        speed={speed}
        onSpeed={actions.changeSpeed}
        settingsOpen={actions.settingsOpen}
        onSettings={() => actions.setSettingsOpen((o) => !o)}
      />
    </div>
  );
}
