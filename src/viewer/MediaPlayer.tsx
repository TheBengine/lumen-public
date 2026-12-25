import { useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import type { Ref } from "react";
import { openPath } from "@tauri-apps/plugin-opener";
import type { Entry } from "../lib/types";
import { formatDuration } from "../grid/duration";
import { audioUrl, fileUrl, videoUrl } from "../lib/mediaUrl";
import AudioArt from "../audio/AudioArt";
import { createSeeker, DEFAULT_FRAME_S, frameStepTime, grabPng, observeFrame, onPicture, shotLabel } from "./capture";
import type { Shot } from "./capture";
import type { PlayerAction } from "./keys";
import ViewerError from "./ViewerError";
import { loopTarget, NO_AB, setA, setB, type AB } from "./player/abRepeat";
import { chapterIndexAt, chapterLabel, nextChapterStart, prevChapterStart } from "./player/chapters";
import { delayLabel } from "./player/cues";
import GoToDialog from "./player/GoToDialog";
import Osd, { useOsd } from "./player/Osd";
import PlayerControls, { SPEEDS } from "./player/PlayerControls";
import SettingsPanel from "./player/SettingsPanel";
import { createWheelSteps, DEFAULT_SOUND, stepVolume, usableDelay, VOLUME_STEP, type SoundSettings } from "./player/sound";
import { storedVolume, storeVolume } from "./player/storedVolume";
import { jumpLabel, positionLabel } from "./player/time";
import { useAudioGraph } from "./player/useAudioGraph";
import { useMediaProbe } from "./player/useMediaProbe";
import { useMediaSession } from "./player/useMediaSession";
import { usePicture } from "./player/usePicture";
import { usePlayableSource } from "./player/usePlayableSource";
import { useSoundHold } from "./player/soundHold";
import { useResume } from "./player/useResume";
import { useSidecarSync } from "./player/useSidecarSync";
import { useSoundTracks } from "./player/useSoundTracks";
import { useSubtitles } from "./player/useSubtitles";

export interface PlayerHandle {
  toggle(): void;
  act(action: PlayerAction): void;
  /** The current video frame as a PNG; null for audio or before the first frame. */
  capture(): Promise<Shot> | null;
  /** Page Down / Up within the video's chapters; false when there is no chapter that way. */
  chapter(dir: 1 | -1): boolean;
  /** Esc: closes the player's own settings panel; false when nothing was open. */
  escape(): boolean;
}

/** Boost, night mode and voice boost carry over to the next file for the rest of the session. */
const sessionSound: Omit<SoundSettings, "delayMs"> = { boost: DEFAULT_SOUND.boost, night: DEFAULT_SOUND.night, voice: DEFAULT_SOUND.voice };

/** Video or audio with custom controls. Remount per file. */
interface Props {
  entry: Entry;
  handle: Ref<PlayerHandle>;
  /** A click on the empty area around the video (or the audio art). */
  onBackgroundClick(): void;
  /** A double-click on the video. */
  onToggleFullscreen(): void;
  /** A sound, or a video in movie mode, played to its end (other videos loop). */
  onEnded?(): void;
  /** Playback started (true) or paused or ended (false). */
  onPlaying?(playing: boolean): void;
  /** Movie mode: no loop, controls over the picture, the next video follows. */
  movie?: boolean;
  /** Media keys: previous / next file. */
  onPrev?(): void;
  onNext?(): void;
  alwaysOnTop: boolean;
  onAlwaysOnTop(on: boolean): void;
  /** The player's settings panel opened or closed: what lies under a still pointer changed. */
  onLayoutChange?(): void;
}

export default function MediaPlayer({
  entry,
  handle,
  onBackgroundClick,
  onToggleFullscreen,
  onEnded,
  onPlaying,
  movie = false,
  onPrev,
  onNext,
  alwaysOnTop,
  onAlwaysOnTop,
  onLayoutChange,
}: Props) {
  const media = useRef<HTMLVideoElement & HTMLAudioElement>(null);
  const [el, setEl] = useState<(HTMLVideoElement & HTMLAudioElement) | null>(null);
  const mediaRef = useCallback((node: (HTMLVideoElement & HTMLAudioElement) | null) => {
    media.current = node;
    setEl(node);
  }, []);
  const [playing, setPlaying] = useState(false);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [volume, setVolumeState] = useState(storedVolume);
  const [muted, setMuted] = useState(false);
  const setVolume = (v: number) => {
    setVolumeState(v);
    storeVolume(v);
  };
  const [speed, setSpeed] = useState(1);
  const [error, setError] = useState<string | null>(null);
  const [openError, setOpenError] = useState<string | null>(null);
  const { text: osdText, show: osd } = useOsd();

  const isVideo = entry.kind === "video";
  const { source, percent, retryConverted } = usePlayableSource(entry, () => setError("Can't play this file."));
  const probe = useMediaProbe(entry);
  const chapters = probe.state === "ready" ? probe.probe.chapters : [];

  // Seeks never queue up: a held key or a dragged slider always goes for the newest position.
  const seeker = useRef(createSeeker(() => media.current)).current;
  const seekTo = (t: number) => {
    seeker.seek(t);
    setTime(t);
  };
  const resume = useResume(entry.path, isVideo, media, seekTo);
  // A sound's file rewritten (tags): let go of it meanwhile, then go on from the same moment.
  const hold = useSoundHold({
    path: entry.path,
    enabled: !isVideo,
    modifiedMs: entry.modifiedMs,
    source,
    media,
    now: () => seeker.target(),
    seekTo,
    onFailed: () => setError("Can't play this file."),
  });

  // --- sound tracks, subtitles, picture ---
  const video = isVideo ? el : null;
  const tracks = useSoundTracks({ entry, video, probe, source, enabled: isVideo, osd });
  const subs = useSubtitles({ entry, video, probe, enabled: isVideo, source, osd });
  const [stage, setStage] = useState<HTMLDivElement | null>(null);
  const picture = usePicture(stage, video, probe.state === "ready" ? (probe.probe.video?.displayAspect ?? null) : null, osd);

  // --- sound: volume and mute on whichever element is heard; the Web Audio graph when needed ---
  const [side, setSide] = useState<HTMLAudioElement | null>(null);
  const sidecar = tracks.sidecarUrl !== null ? side : null;
  const [boostEtc, setBoostEtc] = useState(sessionSound);
  const [delayMs, setDelayMs] = useState(0);
  const sound = useMemo<SoundSettings>(() => ({ ...boostEtc, delayMs }), [boostEtc, delayMs]);
  const changeSound = (c: Partial<SoundSettings>) => {
    const { delayMs: delay, ...rest } = c;
    if (delay !== undefined) {
      const d = usableDelay(delay, sidecar !== null);
      setDelayMs(d);
      osd(`Audio delay ${delayLabel(d)}`);
    }
    if (Object.keys(rest).length === 0) return;
    const next = { ...boostEtc, ...rest };
    Object.assign(sessionSound, next);
    setBoostEtc(next);
    if (rest.boost !== undefined) osd(`Volume boost ${Math.round(rest.boost * 100)} %`);
    if (rest.night !== undefined) osd(rest.night ? "Night mode on" : "Night mode off");
    if (rest.voice !== undefined) osd(rest.voice ? "Voice boost on" : "Voice boost off");
  };
  useEffect(() => {
    if (!el) return;
    el.volume = volume;
    el.muted = muted || tracks.ownSoundOff;
  }, [el, volume, muted, tracks.ownSoundOff]);
  useEffect(() => {
    if (!side) return;
    side.volume = volume;
    side.muted = muted;
  }, [side, volume, muted]);
  useAudioGraph(el, sidecar, sound);
  useSidecarSync(video, sidecar, usableDelay(delayMs, true));

  // --- A-B repeat, dialogs ---
  const [ab, setAb] = useState<AB>(NO_AB);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [goToOpen, setGoToOpen] = useState(false);
  const layoutChanged = useRef(onLayoutChange);
  layoutChanged.current = onLayoutChange;
  const settingsShown = useRef(settingsOpen);
  useEffect(() => {
    if (settingsShown.current === settingsOpen) return;
    settingsShown.current = settingsOpen;
    layoutChanged.current?.();
  }, [settingsOpen]);

  const toggle = () => {
    const m = media.current;
    if (!m) return;
    if (m.paused) {
      m.play().catch((e) => {
        if (e instanceof DOMException && e.name === "AbortError") return; // interrupted by pause/unmount
        console.error("play failed", entry.path, e);
        setError("Can't play this file.");
      });
    } else m.pause();
  };
  const frame = useRef<number | null>(null); // measured seconds per frame
  const end = () => {
    const d = media.current?.duration ?? NaN;
    return Number.isFinite(d) ? d : Infinity;
  };
  const seekBy = (s: number) => {
    const to = Math.max(0, Math.min(end(), seeker.target() + s));
    seekTo(to);
    osd(`${jumpLabel(s)} · ${positionLabel(to)}`);
  };
  const changeVolume = (d: number) => {
    const v = stepVolume(volume, d);
    setVolume(v);
    if (muted && d > 0) setMuted(false);
    osd(`Volume ${Math.round(v * 100)} %`);
  };
  const toggleMute = () => {
    setMuted(!muted);
    osd(muted ? `Sound on · ${Math.round(volume * 100)} %` : "Muted");
  };
  const changeSpeed = (s: number) => {
    if (media.current) media.current.playbackRate = s;
    setSpeed(s);
    osd(`Speed ${s}×`);
  };
  const act = (action: PlayerAction) => {
    const m = media.current;
    if (!m) return;
    const at = SPEEDS.indexOf(m.playbackRate);
    const speedIndex = at < 0 ? SPEEDS.indexOf(1) : at;
    const now = seeker.target();
    switch (action) {
      case "framePrev":
      case "frameNext":
        if (!isVideo) return;
        // Pausing also stops a separate sound file (it follows the video's pause).
        m.pause();
        seekTo(frameStepTime(now, action === "frameNext" ? 1 : -1, frame.current ?? DEFAULT_FRAME_S, m.duration));
        return;
      case "seekBack":
        return seekBy(-5);
      case "seekForward":
        return seekBy(5);
      case "seekBackLong":
        return seekBy(-30);
      case "seekForwardLong":
        return seekBy(30);
      case "volumeUp":
        return changeVolume(VOLUME_STEP);
      case "volumeDown":
        return changeVolume(-VOLUME_STEP);
      case "mute":
        return toggleMute();
      case "slower":
        return changeSpeed(SPEEDS[Math.max(0, speedIndex - 1)]);
      case "faster":
        return changeSpeed(SPEEDS[Math.min(SPEEDS.length - 1, speedIndex + 1)]);
      case "speedReset":
        return changeSpeed(1);
      case "restart":
        seekTo(0);
        osd("0:00");
        return;
      case "goTo":
        setGoToOpen(true);
        return;
      case "abA": {
        const next = setA(ab, now);
        setAb(next);
        osd(next.b !== null ? `A-B repeat ${positionLabel(now)} – ${positionLabel(next.b)}` : `A: ${positionLabel(now)}`);
        return;
      }
      case "abB": {
        const next = setB(ab, now);
        if (next === ab) return osd("B must come after A");
        setAb(next);
        osd(`A-B repeat ${positionLabel(next.a ?? 0)} – ${positionLabel(now)}`);
        return;
      }
      case "abClear":
        setAb(NO_AB);
        osd("A-B repeat off");
        return;
      case "subDelayDown":
      case "subDelayUp":
        // Ctrl + F1 / F2. Also with no track on: the OSD says so, the delay waits for the next track.
        if (isVideo) subs.changeDelay(action === "subDelayUp" ? 100 : -100);
        return;
      case "aspect":
        if (isVideo) picture.cycleAspect();
        return;
      case "settings":
        setSettingsOpen((o) => !o);
    }
  };
  const chapter = (dir: 1 | -1) => {
    if (chapters.length === 0) return false;
    const now = seeker.target();
    const to = dir > 0 ? nextChapterStart(chapters, now) : prevChapterStart(chapters, now);
    if (to === null) return false;
    seekTo(to);
    osd(chapterLabel(chapters, chapterIndexAt(chapters, to)));
    return true;
  };
  const capture = () => {
    const m = media.current;
    if (!isVideo || !m || m.videoWidth === 0 || m.readyState < 2) return null;
    const label = shotLabel(m.currentTime);
    return grabPng(m, 0, 0, m.videoWidth, m.videoHeight).then((png) => ({ png, label }));
  };
  useImperativeHandle(handle, () => ({
    toggle,
    act,
    capture,
    chapter,
    escape: () => {
      if (!settingsOpen) return false;
      setSettingsOpen(false);
      return true;
    },
  }));

  useMediaSession({
    title: entry.name,
    media: el,
    time,
    duration,
    rate: speed,
    playing,
    onPrev,
    onNext,
    seekBy,
    seekTo,
    toggle: (play) => {
      if (media.current && media.current.paused === play) toggle();
    },
  });

  // Learn the real frame length from the frames the video presents while it plays.
  useEffect(() => {
    const m = video;
    if (!m || typeof m.requestVideoFrameCallback !== "function") return;
    let last: number | null = null;
    let id = 0;
    const onFrame = (_now: number, meta: VideoFrameCallbackMetadata) => {
      if (last !== null) frame.current = observeFrame(frame.current, last, meta.mediaTime);
      last = meta.mediaTime;
      id = m.requestVideoFrameCallback(onFrame);
    };
    id = m.requestVideoFrameCallback(onFrame);
    return () => m.cancelVideoFrameCallback(id);
  }, [video]);

  // Pause and release the file handle when switching files or closing.
  useEffect(() => {
    const m = media.current;
    return () => {
      if (!m) return;
      m.pause();
      m.removeAttribute("src");
      m.load();
    };
  }, []);

  // The mouse wheel over the player changes the volume (Ctrl + wheel stays the app's zoom).
  const wheelSteps = useRef(createWheelSteps()).current;
  const onWheel = (e: React.WheelEvent) => {
    if (e.ctrlKey) return;
    const t = e.target as HTMLElement;
    if (t.closest("input, select, textarea, .player-settings")) return;
    const steps = wheelSteps(e.deltaY, e.deltaMode);
    if (steps !== 0) changeVolume(steps * VOLUME_STEP);
  };

  if (error || source === "converting") {
    return (
      <div className="media-player">
        <ViewerError text={error ?? `Converting ${entry.ext.toUpperCase()} for playback… ${percent} %`} busy={!error}>
          <button
            type="button"
            className="btn"
            onClick={() =>
              openPath(entry.path).catch((e) => {
                console.error("open in default app failed", entry.path, e);
                setOpenError(`Couldn't open the file: ${String(e)}`);
              })
            }
          >
            Open in default app
          </button>
          {openError && <p className="error">{openError}</p>}
        </ViewerError>
      </div>
    );
  }

  const common = {
    ref: mediaRef,
    src: isVideo
      ? source === "converted"
        ? videoUrl(entry.path, entry.modifiedMs)
        : fileUrl(entry.path)
      : hold.held
        ? undefined
        : (source === "converted" ? audioUrl : fileUrl)(entry.path, hold.version),
    autoPlay: true,
    // A video starts over when it ends; audio stops.
    loop: isVideo && !movie,
    onEnded: () => {
      if (!isVideo || movie) onEnded?.();
    },
    onLoadedMetadata: () => {
      const m = media.current;
      if (!m) return;
      tracks.readNative();
      resume.loaded(m);
      hold.loaded(m);
    },
    crossOrigin: "anonymous" as const,
    onSeeked: () => {
      seeker.seeked();
      setTime(seeker.target());
    },
    onPlay: () => {
      setPlaying(true);
      onPlaying?.(true);
    },
    onPause: () => {
      if (hold.holding.current) return;
      setPlaying(false);
      onPlaying?.(false);
    },
    onTimeUpdate: () => {
      const m = media.current;
      if (!m || hold.holding.current) return;
      resume.track(m);
      const back = m.seeking ? null : loopTarget(ab, m.currentTime);
      if (back !== null) seekTo(back);
      else setTime(seeker.target());
    },
    onDurationChange: () => {
      if (!hold.holding.current) setDuration(media.current?.duration ?? 0);
    },
    onError: () => {
      hold.holding.current = false;
      console.error("media error", entry.path, media.current?.error);
      // A file the webview can't decode gets one try as a converted copy.
      if (!retryConverted()) setError("Can't play this file.");
    },
  };
  const knownDuration = Number.isFinite(duration) ? duration : 0;
  const preparing = tracks.preparing;

  return (
    <div
      className={movie ? "media-player movie" : "media-player"}
      onClick={(e) => {
        if (e.target === e.currentTarget) onBackgroundClick();
      }}
      onWheel={onWheel}
    >
      {isVideo ? (
        <div
          className="video-stage"
          ref={setStage}
          onClick={(e) => {
            if (e.target === e.currentTarget) onBackgroundClick();
          }}
        >
          <video
            {...common}
            className={`${picture.placed ? "placed" : ""}${picture.canPan ? " pannable" : ""}`}
            style={picture.style}
            {...picture.handlers}
            onClick={(e) => {
              if (picture.consumeDrag()) return;
              if (picture.placed) return toggle();
              // Before the picture is placed the element fills the stage: a click on the bars is a background click.
              const v = e.currentTarget;
              const box = v.getBoundingClientRect();
              if (onPicture(e.clientX - box.left, e.clientY - box.top, box.width, box.height, v.videoWidth, v.videoHeight)) toggle();
              else onBackgroundClick();
            }}
            onDoubleClick={onToggleFullscreen}
          />
          <div className={`subtitle-layer size-${subs.size}`} ref={subs.layerRef} />
        </div>
      ) : (
        <>
          <AudioArt entry={entry} time={time} duration={knownDuration} onSeek={seekTo} />
          <audio {...common} />
        </>
      )}
      {tracks.sidecarUrl && (
        <audio
          key={tracks.sidecarUrl}
          ref={setSide}
          src={tracks.sidecarUrl}
          crossOrigin="anonymous"
          preload="auto"
          onError={(e) => {
            console.error("the prepared sound failed to play", tracks.sidecarUrl, e.currentTarget.error);
            tracks.sidecarFailed();
          }}
        />
      )}
      <Osd text={osdText} />
      <div className="player-notes">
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
        {preparing && (
          <div className="player-note" role="status">
            Preparing {preparing.name} sound… {preparing.percent} %
          </div>
        )}
        {subs.loading && (
          <div className="player-note" role="status">
            Loading subtitles…{subs.loading.percent > 0 ? ` ${subs.loading.percent} %` : ""}
          </div>
        )}
        {tracks.note && (
          <div className="player-note" role="status">
            {tracks.note}
          </div>
        )}
      </div>
      {settingsOpen && (
        <SettingsPanel
          isVideo={isVideo}
          sound={sound}
          onSound={changeSound}
          sidecar={sidecar !== null}
          subtitles={{ on: subs.showing, size: subs.size, setSize: subs.setSize, delayMs: subs.delayMs, changeDelay: subs.changeDelay }}
          picture={picture}
          alwaysOnTop={alwaysOnTop}
          onAlwaysOnTop={onAlwaysOnTop}
          onClose={() => setSettingsOpen(false)}
        />
      )}
      {goToOpen && (
        <GoToDialog
          time={time}
          duration={knownDuration}
          onGo={(t) => {
            seekTo(t);
            osd(positionLabel(t));
          }}
          onClose={() => setGoToOpen(false)}
        />
      )}
      <PlayerControls
        over={movie}
        playing={playing}
        onToggle={toggle}
        time={time}
        duration={knownDuration}
        onSeek={seekTo}
        chapters={chapters}
        ab={ab}
        previewPath={isVideo ? entry.path : null}
        volume={volume}
        muted={muted}
        onVolume={(v) => {
          setVolume(v);
          if (muted) setMuted(false);
        }}
        onMute={toggleMute}
        subtitles={subs.options}
        subtitle={subs.selected}
        onSubtitle={subs.choose}
        tracks={tracks.options}
        track={tracks.selected}
        onTrack={(key) => tracks.choose(key)}
        speed={speed}
        onSpeed={changeSpeed}
        settingsOpen={settingsOpen}
        onSettings={() => setSettingsOpen((o) => !o)}
      />
    </div>
  );
}
