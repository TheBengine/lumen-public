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
import { delayLabel } from "./player/cues";
import GoToDialog from "./player/GoToDialog";
import Osd, { useOsd } from "./player/Osd";
import PlayerControls, { SPEEDS } from "./player/PlayerControls";
import SettingsPanel from "./player/SettingsPanel";
import SkipIntro from "./player/SkipIntro";
import { sessionSound, usableDelay, type SoundSettings } from "./player/sound";
import { soundPrefs, storeSoundPrefs } from "./player/soundPrefs";
import { positionLabel } from "./player/time";
import { useAudioGraph } from "./player/useAudioGraph";
import { useMediaProbe } from "./player/useMediaProbe";
import { useMediaSession } from "./player/useMediaSession";
import TvSection, { TvNote } from "./tv/TvSection";
import { useTv } from "./tv/useTv";
import { usePicture } from "./player/usePicture";
import { usePlayableSource } from "./player/usePlayableSource";
import { usePlayerActions } from "./player/usePlayerActions";
import { useSoundHold } from "./player/soundHold";
import { useResume } from "./player/useResume";
import { useSidecarSync } from "./player/useSidecarSync";
import { useSoundGain } from "./player/useSoundGain";
import { useSoundTracks } from "./player/useSoundTracks";
import { SPEECH_KEY } from "./player/speechApi";
import { SpeechLayer, SpeechNote, SpeechSettings, useSpeech, useSpeechOption } from "./player/speech";
import { useSubtitles } from "./player/useSubtitles";
import { useVolume } from "./player/useVolume";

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

export interface PlayerProps {
  entry: Entry;
  handle: Ref<PlayerHandle>;
  /** A click on the empty area around the video (or the audio art). */
  onBackgroundClick(): void;
  /** A double-click on the video. */
  onToggleFullscreen(): void;
  /** A sound, or a video in movie mode, played to its end (other videos loop). */
  onEnded?(): void;
  /** What follows a sound (null: nothing, or not without a wait) and the play order around it (useSoundQueue). */
  next?: string | null;
  order?: string[] | null;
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

/** Video or audio with custom controls, played by the webview. Remount per file. */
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
  order = null,
}: PlayerProps) {
  const media = useRef<HTMLVideoElement & HTMLAudioElement>(null);
  const [el, setEl] = useState<(HTMLVideoElement & HTMLAudioElement) | null>(null);
  const mediaRef = useCallback((node: (HTMLVideoElement & HTMLAudioElement) | null) => {
    media.current = node;
    setEl(node);
  }, []);
  const [playing, setPlaying] = useState(false);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [openError, setOpenError] = useState<string | null>(null);
  const { text: osdText, show: osd } = useOsd();
  const tv = useTv(entry.path, {
    now: () => seeker.target(),
    pause: () => media.current?.pause(),
    back: (t) => seekHere(t),
    audio: () => Math.max(0, tracks.options.findIndex((o) => o.key === tracks.selected)),
    subtitles: () => {
      const key = subs.selected;
      return key === "" || key === SPEECH_KEY ? null : key.startsWith("f:") ? { file: key.slice(2) } : { stream: Number(key.slice(2)) };
    },
  });
  const onTv = tv.status;
  const vol = useVolume(osd, false, tv.volume);
  const { volume, muted } = vol;
  const [speed, setSpeed] = useState(1);

  const isVideo = entry.kind === "video";
  const [even, setEven] = useState(() => soundPrefs().even);
  const loudness = useSoundGain({ path: isVideo ? null : entry.path, order, what: "now", on: even && !isVideo });
  const { source, percent, retryConverted } = usePlayableSource(entry, () => setError("Can't play this file."));
  const probe = useMediaProbe(entry);
  const chapters = probe.state === "ready" ? probe.probe.chapters : [];

  // Seeks never queue up: a held key or a dragged slider always goes for the newest position.
  const seeker = useRef(createSeeker(() => media.current)).current;
  const seekHere = (t: number) => {
    seeker.seek(t);
    setTime(t);
  };
  const seekTo = (t: number) => (onTv ? tv.seek(t) : seekHere(t));
  const resume = useResume(entry.path, isVideo, media, seekHere);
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
  const subs = useSubtitles({ entry, video, probe, enabled: isVideo, source, osd, speech: useSpeechOption() });
  const speech = useSpeech({ path: entry.path, on: isVideo && subs.selected === SPEECH_KEY, stream: tracks.stream, time, delayMs: subs.delayMs, osd });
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
    if (rest.eq) storeSoundPrefs({ eq: rest.eq });
    setBoostEtc(next);
    if (rest.boost !== undefined) osd(`Volume boost ${Math.round(rest.boost * 100)} %`);
    if (rest.night !== undefined) osd(rest.night ? "Night mode on" : "Night mode off");
    if (rest.voice !== undefined) osd(rest.voice ? "Voice boost on" : "Voice boost off");
  };
  useEffect(() => {
    if (!el) return;
    el.volume = vol.own;
    el.muted = vol.ownMuted || tracks.ownSoundOff;
  }, [el, vol.own, vol.ownMuted, tracks.ownSoundOff]);
  useEffect(() => {
    if (!side) return;
    side.volume = vol.own;
    side.muted = vol.ownMuted;
  }, [side, vol.own, vol.ownMuted]);
  useAudioGraph(el, sidecar, sound, loudness.gain ?? 0);
  useSidecarSync(video, sidecar, usableDelay(delayMs, true));

  // --- keys, wheel, A-B repeat, dialogs ---
  const frame = useRef<number | null>(null); // measured seconds per frame
  const toggle = () => {
    if (onTv) return tv.toggle();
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
  const actions = usePlayerActions({
    media: () => media.current,
    now: () => onTv?.time ?? seeker.target(),
    seekTo,
    osd,
    isVideo,
    chapters,
    speeds: SPEEDS,
    speed,
    setSpeed: (s) => {
      if (media.current) media.current.playbackRate = s;
      setSpeed(s);
    },
    stepFrame: (dir) => {
      const m = media.current;
      if (!m || onTv) return;
      // Pausing also stops a separate sound file (it follows the video's pause).
      m.pause();
      seekTo(frameStepTime(seeker.target(), dir, frame.current ?? DEFAULT_FRAME_S, m.duration));
    },
    changeSubDelay: subs.changeDelay,
    cycleAspect: picture.cycleAspect,
    onLayoutChange,
    volume: vol,
  });
  const capture = () => {
    const m = media.current;
    if (!isVideo || !m || m.videoWidth === 0 || m.readyState < 2) return null;
    const label = shotLabel(m.currentTime);
    return grabPng(m, 0, 0, m.videoWidth, m.videoHeight).then((png) => ({ png, label }));
  };
  useImperativeHandle(handle, () => ({
    toggle,
    act: actions.act,
    capture,
    chapter: actions.chapter,
    escape: actions.escape,
  }));

  useMediaSession({
    title: entry.name,
    media: el,
    time: onTv?.time ?? time,
    duration,
    rate: speed,
    playing: onTv ? onTv.state !== "paused" : playing,
    onPrev,
    onNext,
    seekBy: actions.seekBy,
    seekTo,
    toggle: (play) => {
      if (onTv ? (onTv.state === "paused") === play : media.current?.paused === play) toggle();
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
      : hold.held || loudness.waiting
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
      const back = m.seeking ? null : actions.loopBack(m.currentTime);
      if (back !== null) seekHere(back);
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
      onWheel={vol.onWheel}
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
          <SpeechLayer speech={speech} size={subs.size} />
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
      {isVideo && <SkipIntro path={entry.path} time={onTv?.time ?? time} duration={knownDuration} onSkip={seekTo} />}
      <div className="player-notes">
        <TvNote tv={tv} />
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
        <SpeechNote speech={speech} />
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
      {actions.settingsOpen && (
        <SettingsPanel
          isVideo={isVideo}
          sound={sound}
          onSound={changeSound}
          sidecar={sidecar !== null}
          subtitles={{ on: subs.showing, size: subs.size, setSize: subs.setSize, delayMs: subs.delayMs, changeDelay: subs.changeDelay }}
          speech={<SpeechSettings speech={speech} />}
          picture={picture}
          even={isVideo ? undefined : { on: even, set: (on) => setEven(storeSoundPrefs({ even: on }).even) }}
          alwaysOnTop={alwaysOnTop}
          onAlwaysOnTop={onAlwaysOnTop}
          tv={isVideo ? <TvSection tv={tv} speech={subs.selected === SPEECH_KEY} /> : undefined}
          onContactSheet={isVideo ? () => actions.contactSheet(entry.path) : undefined}
          onClose={() => actions.setSettingsOpen(false)}
        />
      )}
      {actions.goToOpen && (
        <GoToDialog
          time={onTv?.time ?? time}
          duration={knownDuration}
          onGo={(t) => {
            seekTo(t);
            osd(positionLabel(t));
          }}
          onClose={() => actions.setGoToOpen(false)}
        />
      )}
      <PlayerControls
        over={movie}
        playing={onTv ? onTv.state !== "paused" : playing}
        onToggle={toggle}
        time={onTv?.time ?? time}
        duration={knownDuration}
        onSeek={seekTo}
        chapters={chapters}
        ab={actions.ab}
        previewPath={isVideo ? entry.path : null}
        volume={volume}
        muted={muted}
        onVolume={vol.slide}
        onMute={vol.toggleMute}
        subtitles={subs.options}
        subtitle={subs.selected}
        onSubtitle={subs.choose}
        tracks={tracks.options}
        track={tracks.selected}
        onTrack={(key) => tracks.choose(key)}
        speed={speed}
        onSpeed={actions.changeSpeed}
        settingsOpen={actions.settingsOpen}
        onSettings={() => actions.setSettingsOpen((o) => !o)}
      />
    </div>
  );
}
