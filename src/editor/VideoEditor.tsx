import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { errorText } from "../app/messages";
import Waveform from "../audio/Waveform";
import {
  analyzeAudio,
  cancelAnalysis,
  cancelVideo,
  cancelVideoExport,
  exportVideo,
  getEditSettings,
  onVideoExportProgress,
  onVideoProgress,
  prepareVideo,
  saveVideoFrame,
  updateEditSettings,
  videoEditProbe,
  videoKeyframe,
  videoStrip,
  type VideoEditProbe,
} from "../lib/api";
import { fileUrl, videoUrl } from "../lib/mediaUrl";
import type { AudioAnalysis, Entry } from "../lib/types";
import { BackIcon, BrokenImageIcon, CameraIcon, CutOutIcon, PauseIcon, PlayIcon, SplitIcon } from "../topbar/icons";
import { createSeeker, observeFrame, shotLabel } from "../viewer/capture";
import { isVideoPlayable } from "../viewer/imageSource";
import CropFrame from "./CropFrame";
import EditPanel, { keepFocus } from "./EditPanel";
import { constrainCrop, flip, orientedSize, rotateBy } from "./geometry";
import GlPreview, { WEBGL2_UNAVAILABLE, type PreviewLayout } from "./GlPreview";
import { createHistory } from "./history";
import { defaultRecipe, type Recipe } from "./recipe";
import type { RecipeChange } from "./useEditSession";
import Slider from "./Slider";
import { AtPlayhead, createPlayhead } from "./video/playhead";
import TimeField from "./video/TimeField";
import TrimBar from "./video/TrimBar";
import { nextShuttle, videoKeyAction, type KeyTarget } from "./video/videoKeys";
import {
  canBeLossless,
  copiesPicture,
  cleanParts,
  clock,
  clockMs,
  DEFAULT_SOUND,
  endMark,
  estimateBytes,
  frameTime,
  isVideoUnchanged,
  keepOnlyAt,
  MAX_FADE_S,
  MAX_GIF_SECONDS,
  MAX_VOLUME_DB,
  partAt,
  playJump,
  removeAt,
  savedLength,
  setPartEdge,
  sizeText,
  SPEEDS,
  splitAt,
  startMark,
  stepFrame,
  videoEdit,
  type OutputOptions,
  type SoundShape,
  type Trim,
} from "./videoEdit";

interface Props {
  entry: Entry;
  /** Leaves the editor; `newPath` is the file that replaced the original. */
  onClose(newPath?: string): void;
  onMessage(text: string, error?: boolean): void;
  /** Saving started (true) or ended (false): the editor must not be closed meanwhile. */
  onBusy?(busy: boolean): void;
}

/** What undo and redo step through. The output options (size, limit, quality) are not part of it. */
interface VideoState {
  recipe: Recipe;
  parts: Trim[];
  mute: boolean;
  speed: number;
  sound: SoundShape;
}

const initialState = (): VideoState => ({
  recipe: defaultRecipe(),
  parts: [{ start: 0, end: Infinity }],
  mute: false,
  speed: 1,
  sound: DEFAULT_SOUND,
});

const dbText = (v: number) => (v === 0 ? "0 dB" : `${v > 0 ? "+" : "−"}${Math.abs(v).toFixed(1)} dB`);
const secText = (v: number) => (v === 0 ? "Off" : `${v.toFixed(1)} s`);

/** Longer side of the saved picture. */
const SIZES: [string, number | null][] = [
  ["Original", null],
  ["1080p", 1920],
  ["720p", 1280],
  ["480p", 854],
];
/** Longer side of a GIF, and its frame rates. */
const GIF_EDGES = [320, 480, 640, 800];
const GIF_RATES = [10, 15, 20, 30];
const LIMITS: [string, number | null][] = [
  ["No limit", null],
  ["10 MB", 10e6],
  ["25 MB", 25e6],
  ["50 MB", 50e6],
  ["100 MB", 100e6],
];

/** Pixels of one timeline thumbnail (twice the lane's 64 x 28 for sharp high-DPI screens). */
const STRIP_TILE = [128, 56] as const;

/** "1:20" for a time left. */
const leftText = (s: number) => {
  const t = Math.max(1, Math.round(s));
  const h = Math.floor(t / 3600);
  const m = Math.floor(t / 60) % 60;
  const ss = String(t % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
};

const keyTarget = (t: EventTarget | null): KeyTarget | null => {
  const el = t as HTMLElement | null;
  if (!el || typeof el.tagName !== "string") return null;
  return {
    tagName: el.tagName,
    type: (el as HTMLInputElement).type,
    role: el.getAttribute?.("role") ?? null,
  };
};

/** WebView2 has requestVideoFrameCallback; a webview without it falls back to `timeupdate`. */
const hasFrameCallback = (v: HTMLVideoElement) => "requestVideoFrameCallback" in v;

/**
 * Edits one video: kept parts (trim, split, cut out), the same crop/rotate/borders/light & colour
 * as images, mute and speed, with undo. The preview is the playing video drawn through the image
 * editor's WebGL view, playing only the kept parts; saving runs in the backend and writes an MP4 (a
 * copy in the edit subfolder, or in the original's place), losslessly when only cut and turned.
 */
export default function VideoEditor({ entry, onClose, onMessage, onBusy }: Props) {
  const video = useRef<HTMLVideoElement | null>(null);
  const [el, setEl] = useState<HTMLVideoElement | null>(null);
  const [size, setSize] = useState<[number, number] | null>(null);
  const [duration, setDuration] = useState(0);
  // The playhead's time is not React state: see `Playhead`. The editor itself draws again only
  // when the playhead is in another part than the one it last drew (`shownPart`).
  const playhead = useRef(createPlayhead()).current;
  const [, drawAgain] = useReducer((n: number) => n + 1, 0);
  const shownPart = useRef(0);
  const [playing, setPlaying] = useState(false);
  const [layout, setLayout] = useState<PreviewLayout | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [saving, setSaving] = useState<{
    percent: number;
    etaS: number | null;
  } | null>(null);
  const [grabbing, setGrabbing] = useState(false);
  const [replace, setReplace] = useState(false);
  const subfolder = useRef("Redigeret");
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // --- the edit, with undo ---
  const hist = useRef(createHistory<VideoState>(initialState()));
  const cur = useRef<VideoState>(hist.current.current());
  const [st, setSt] = useState<VideoState>(cur.current);
  const [, setHistoryTick] = useState(0);
  /** Shows `next` without an undo step (a drag in progress). */
  const live = useCallback((next: VideoState) => {
    cur.current = next;
    setSt(next);
  }, []);
  /** Makes what is shown one undo step, if it changed. */
  const commit = useCallback(() => {
    if (cur.current === hist.current.current()) return;
    hist.current.push(cur.current);
    setHistoryTick((n) => n + 1);
  }, []);
  const apply = useCallback(
    (next: VideoState) => {
      live(next);
      commit();
    },
    [live, commit],
  );
  const undo = useCallback(() => {
    const v = hist.current.undo();
    if (v) live(v);
    setHistoryTick((n) => n + 1);
  }, [live]);
  const redo = useCallback(() => {
    const v = hist.current.redo();
    if (v) live(v);
    setHistoryTick((n) => n + 1);
  }, [live]);
  const { recipe, mute, speed, sound } = st;
  const parts = cleanParts(st.parts, duration);

  // --- output options ---
  const [maxEdge, setMaxEdge] = useState<number | null>(null);
  const [targetBytes, setTargetBytes] = useState<number | null>(null);
  const [wantLossless, setWantLossless] = useState(true);
  const [format, setFormat] = useState<"mp4" | "gif">("mp4");
  const [gifEdge, setGifEdge] = useState(480);
  const [gifFps, setGifFps] = useState(15);
  const isGif = format === "gif";

  // --- what the video allows: frame rate, HDR, sound, lossless ---
  const [probe, setProbe] = useState<VideoEditProbe | null>(null);
  const [measuredFrame, setMeasuredFrame] = useState<number | null>(null);
  useEffect(() => {
    let alive = true;
    videoEditProbe(entry.path).then(
      (p) => alive && setProbe(p),
      (e) => console.error("video_edit_probe failed", entry.path, e),
    );
    return () => {
      alive = false;
    };
  }, [entry.path]);
  const fps = probe?.fps ?? (measuredFrame ? 1 / measuredFrame : null);
  const frame = fps ? 1 / fps : 1 / 30;

  // --- the sound's waveform under the timeline ---
  const [analysis, setAnalysis] = useState<AudioAnalysis | null>(null);
  useEffect(() => {
    if (probe?.sound !== "ok") return;
    let alive = true;
    let done = false;
    const path = entry.path;
    analyzeAudio(path).then(
      (a) => {
        done = true;
        if (alive) setAnalysis(a);
      },
      (e) => {
        done = true;
        console.error("analyze_audio failed for the video", path, e);
      },
    );
    return () => {
      alive = false;
      // Leaving before the sound is read through: the reading stops instead of going on over the
      // whole film behind a save or the next video.
      if (!done) cancelAnalysis(path).catch((e: unknown) => console.error("cancel_analysis failed", path, e));
    };
  }, [probe?.sound, entry.path]);

  // --- frames along the timeline (made in Rust; one request per 64 px of lane) ---
  const [laneWidth, setLaneWidth] = useState(0);
  const [strip, setStrip] = useState<string | null>(null);
  const stripCount = laneWidth > 0 ? Math.max(4, Math.min(48, Math.round(laneWidth / 64))) : 0;
  const stripReady = !!size && duration > 0 && !problem;
  useEffect(() => {
    if (!stripReady || stripCount === 0) return;
    let alive = true;
    let url: string | null = null;
    videoStrip(entry.path, stripCount, STRIP_TILE[0], STRIP_TILE[1]).then(
      (bytes) => {
        if (!alive) return;
        url = URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" }));
        setStrip(url);
      },
      (e) => {
        if (e && typeof e === "object" && (e as { message?: string }).message === "cancelled") return; // a newer one runs
        console.error("video_strip failed", entry.path, e);
      },
    );
    return () => {
      alive = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [stripReady, stripCount, entry.path]);

  // --- the video to preview: the file itself, or its converted copy when the webview can't play it ---
  const [source, setSource] = useState<"native" | "converting" | "converted">(isVideoPlayable(entry.ext) ? "native" : "converting");
  const [percent, setPercent] = useState(0);
  /** The size and the length are known. */
  const onMetadata = useCallback((v: HTMLVideoElement) => {
    // The WebGL upload reads the element's width and height.
    v.width = v.videoWidth;
    v.height = v.videoHeight;
    setSize([v.videoWidth, v.videoHeight]);
    setDuration(Number.isFinite(v.duration) ? v.duration : 0);
  }, []);
  const onMediaError = useCallback(() => {
    console.error("video editor: media error", entry.path, video.current?.error);
    if (source === "native") setSource("converting");
    else setProblem("This video can't be read, so it can't be edited.");
  }, [entry.path, source]);
  // A video starts to load when its element is made, but its events reach the handlers only
  // once the element is on the page. One that loaded (or failed) before that is read here.
  useEffect(() => {
    if (!el) return;
    if (el.error) onMediaError();
    else if (el.readyState >= HTMLMediaElement.HAVE_METADATA) onMetadata(el);
  }, [el, onMetadata, onMediaError]);
  useEffect(() => {
    if (source !== "converting") return;
    let alive = true;
    let unlisten: (() => void) | undefined;
    onVideoProgress((e) => {
      if (alive && e.path === entry.path) setPercent(e.percent);
    }).then(
      (u) => (alive ? (unlisten = u) : u()),
      (e) => console.error("video progress listener failed", e),
    );
    prepareVideo(entry.path).then(
      () => alive && setSource("converted"),
      (e) => {
        if (!alive) return;
        console.error("prepare_video failed", entry.path, e);
        setProblem("This video can't be read, so it can't be edited.");
      },
    );
    return () => {
      alive = false;
      unlisten?.();
      cancelVideo(entry.path).catch((e) => console.error("cancel_video failed", entry.path, e));
    };
  }, [source, entry.path]);

  useEffect(() => {
    let alive = true;
    getEditSettings().then(
      (s) => {
        if (!alive) return;
        setReplace(s.replaceOriginal);
        subfolder.current = s.outputSubfolder;
      },
      (e) => console.error("get_edit_settings failed", e),
    );
    return () => {
      alive = false;
    };
  }, []);
  const chooseReplace = (value: boolean) => {
    setReplace(value);
    updateEditSettings({ replaceOriginal: value }).catch((e) => {
      console.error("set_edit_settings failed", e);
      onMessage(errorText(e, "save the setting"), true);
      setReplace(!value);
    });
  };

  const out: OutputOptions = {
    maxEdge,
    targetBytes,
    lossless: false,
    gif: isGif ? { edge: gifEdge, fps: gifFps } : null,
  };
  const reencoded = videoEdit(recipe, parts, duration, mute, speed, out, sound);
  // The picture is copied; the sound is copied too, or encoded again when it changes or is not AAC.
  const losslessPossible = !isGif && !!probe?.losslessVideo && canBeLossless(reencoded);
  const lossless = losslessPossible && wantLossless;
  const edit = lossless ? { ...reencoded, lossless: true } : reencoded;
  /** The picture is not re-encoded (also without the lossless choice, from the first frame). */
  const copied = copiesPicture(edit, !!probe?.losslessVideo);
  const soundEncoded = copied && !edit.mute && probe?.sound === "ok" && (!probe.losslessSound || edit.volumeDb !== 0 || edit.fadeIn > 0 || edit.fadeOut > 0);
  const unchanged = isVideoUnchanged(edit);
  /** Nothing that undo covers has changed (the output options are not part of it). */
  const pristine = parts.length === 1 && isVideoUnchanged(videoEdit(recipe, parts, duration, mute, speed, undefined, sound));
  const ready = !!size && duration > 0 && !problem;

  // A lossless cut is copied from the key frame at or before the start. The saved video is shown
  // from the start itself; what lies between the two stays in the file, hidden.
  const [keyStart, setKeyStart] = useState<number | null>(null);
  useEffect(() => {
    setKeyStart(null);
    if (!lossless || edit.start <= 0) return;
    let alive = true;
    const at = edit.start;
    const timer = window.setTimeout(() => {
      videoKeyframe(entry.path, at, 0).then(
        (k) => alive && setKeyStart(k),
        (e) => console.error("video_keyframe failed", entry.path, e),
      );
    }, 250);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [lossless, edit.start, entry.path]);

  // --- recipe changes from the panel and the crop frame ---
  const recipeOf = (c: RecipeChange, r: Recipe) => (typeof c === "function" ? c(r) : c);
  const onLive = useCallback((c: RecipeChange) => live({ ...cur.current, recipe: recipeOf(c, cur.current.recipe) }), [live]);
  const onChange = useCallback((c: RecipeChange) => apply({ ...cur.current, recipe: recipeOf(c, cur.current.recipe) }), [apply]);

  // --- playback of the kept parts ---
  const [shuttle, setShuttle] = useState(1);
  const state = useRef({ parts, frame, duration });
  state.current = { parts, frame, duration };
  const setTime = useCallback(
    (t: number) => {
      playhead.set(t);
      // Against what is on screen, not the last index set: the parts change under the playhead.
      if (partAt(state.current.parts, t) !== shownPart.current) drawAgain();
    },
    [playhead],
  );
  useEffect(() => {
    const v = video.current;
    if (!v) return;
    v.playbackRate = speed * shuttle;
    // The preview's pitch does what the saved sound's does.
    v.preservesPitch = sound.keepPitch;
    v.muted = mute;
    // A quieter sound is heard quieter; the element can't play louder than the file.
    v.volume = Math.min(1, 10 ** (sound.volumeDb / 20));
  }, [speed, shuttle, mute, sound.volumeDb, sound.keepPitch, el]);
  // Seeks never queue up (see createSeeker): scrubbing and held frame steps stay responsive.
  const seeker = useRef(createSeeker(() => video.current)).current;
  const seek = useCallback(
    (to: number) => {
      const t = Math.max(0, Math.min(to, state.current.duration || to));
      seeker.seek(t);
      setTime(t);
    },
    [seeker, setTime],
  );
  const play = useCallback(() => {
    const v = video.current;
    if (!v) return;
    const { parts: ps, frame: f } = state.current;
    const jump = playJump(ps, seeker.target(), f / 2);
    if (jump !== null) seek(jump);
    v.play().catch((e) => {
      if (e instanceof DOMException && e.name === "AbortError") return;
      console.error("play failed", entry.path, e);
    });
  }, [entry.path, seek, seeker]);
  const pause = useCallback(() => {
    video.current?.pause();
    setShuttle(1);
  }, []);
  const toggle = useCallback(() => {
    const v = video.current;
    if (!v) return;
    if (!v.paused) return pause();
    setShuttle(1);
    play();
  }, [pause, play]);
  // While playing: the playhead follows every shown frame, and the end of a part goes on to the
  // next one (or back to the first), within a frame of the mark.
  useEffect(() => {
    const v = el;
    if (!v || !hasFrameCallback(v)) return;
    let id = 0;
    let last: number | null = null;
    let best: number | null = null;
    const tick = (_now: number, meta: { mediaTime: number }) => {
      const t = meta.mediaTime;
      if (last !== null) {
        const measured = observeFrame(best, last, t);
        if (measured !== best && measured !== null && measured > 0) {
          best = measured;
          setMeasuredFrame(measured);
        }
      }
      last = t;
      if (!v.paused && !v.seeking) {
        const { parts: ps, frame: f } = state.current;
        const jump = playJump(ps, t, f / 2);
        if (jump !== null) seeker.seek(jump);
        else setTime(t);
      }
      id = v.requestVideoFrameCallback(tick);
    };
    id = v.requestVideoFrameCallback(tick);
    return () => v.cancelVideoFrameCallback(id);
  }, [el, seeker, setTime]);
  const onTimeUpdate = () => {
    const v = video.current;
    if (!v || hasFrameCallback(v)) return; // the frame callback does this, more often
    if (!v.paused) {
      const { parts: ps, frame: f } = state.current;
      const jump = playJump(ps, v.currentTime, f / 2);
      if (jump !== null) seeker.seek(jump);
    }
    setTime(seeker.target());
  };
  const onSeeked = () => {
    seeker.seeked();
    setTime(seeker.target());
  };
  const onEnded = () => {
    // The last part runs to the end of the video: start over at the first part.
    const first = state.current.parts[0];
    seek(first ? first.start : 0);
    video.current?.play().catch((e) => {
      if (e instanceof DOMException && e.name === "AbortError") return;
      console.error("play failed", entry.path, e);
    });
  };

  // --- marks and parts ---
  const setParts = (next: Trim[] | null, push = true) => {
    if (!next) return false;
    (push ? apply : live)({ ...cur.current, parts: next });
    return true;
  };
  const mark = (edge: "start" | "end") => {
    const t = seeker.target();
    const at = edge === "start" ? startMark(t, fps) : endMark(t, fps, duration);
    setParts(setPartEdge(parts, partAt(parts, t), edge, at, duration));
  };
  const typedEdge = (i: number, edge: "start" | "end", t: number) => {
    const at = edge === "start" ? startMark(t, fps) : endMark(t, fps, duration);
    const next = setPartEdge(parts, i, edge, at, duration);
    setParts(next);
    seek(edge === "start" ? next[i].start : Math.max(next[i].start, next[i].end - frame / 2));
  };
  const split = () => {
    const at = startMark(seeker.target(), fps);
    if (!setParts(splitAt(parts, at))) onMessage("Move to a frame inside a kept part, away from its ends, to split it");
  };
  const cutOut = () => {
    if (parts.length < 2) return onMessage("Split the video first (S), then cut out a part");
    if (!setParts(removeAt(parts, seeker.target()))) onMessage("Move into the part to cut out");
  };
  const keepOnly = () => {
    if (!setParts(keepOnlyAt(parts, seeker.target()))) onMessage("Move into the part to keep");
  };
  const currentIndex = partAt(parts, playhead.get());
  shownPart.current = currentIndex;
  const currentPart = parts[currentIndex] ?? { start: 0, end: duration };

  // Release the file when leaving.
  useEffect(() => {
    const v = video.current;
    return () => {
      if (!v) return;
      v.pause();
      v.removeAttribute("src");
      v.load();
    };
  }, []);

  // --- saving ---
  const savingRef = useRef(false);
  const busyRef = useRef(onBusy);
  busyRef.current = onBusy;
  const save = useCallback(() => {
    if (savingRef.current) return;
    savingRef.current = true;
    busyRef.current?.(true);
    setSaving({ percent: 0, etaS: null });
    video.current?.pause();
    let unlisten: (() => void) | undefined;
    const done = () => {
      unlisten?.();
      savingRef.current = false;
      busyRef.current?.(false);
      if (mounted.current) setSaving(null);
    };
    onVideoExportProgress((e) => {
      if (e.path === entry.path && savingRef.current && mounted.current) setSaving({ percent: e.percent, etaS: e.etaS });
    })
      .then((u) => {
        unlisten = u;
        return exportVideo(entry.path, edit, replace);
      })
      .then(
        (outcome) => {
          done();
          if (!mounted.current) return; // left while saving: the export was cancelled or finished unseen
          const silent = outcome.soundLeftOut ? " without sound: Windows can't convert this sound track" : "";
          // Asked for lossless, but a cut-out piece lay between two key frames.
          const encoded = outcome.reencoded ? " (re-encoded: a cut-out piece had no key frame in it)" : "";
          if (edit.gif) onMessage(`Saved the GIF to ${subfolder.current}`);
          else if (outcome.replaced) {
            onMessage(
              silent ? `Replaced the original video${silent}` : "Replaced the original video; the old version is in the Recycle Bin",
            );
            onClose(outcome.output); // the file under the editor is a new one now
          } else onMessage(silent ? `Saved the video to ${subfolder.current}${silent}` : `Saved the video to ${subfolder.current}${encoded}`);
        },
        (e) => {
          done();
          if (!mounted.current) return;
          const cancelled = e && typeof e === "object" && (e as { message?: string }).message === "cancelled";
          if (cancelled) return onMessage("Saving was cancelled");
          console.error("export_video failed", entry.path, e);
          onMessage(errorText(e, "save the video"), true);
        },
      );
  }, [edit, entry.path, onClose, onMessage, replace]);
  const cancel = () => {
    cancelVideoExport().catch((e) => {
      console.error("cancel_video_export failed", e);
      onMessage(errorText(e, "cancel saving"), true);
    });
  };
  // Leaving the editor while it saves stops the export.
  useEffect(
    () => () => {
      if (!savingRef.current) return;
      cancelVideoExport().catch((e) => console.error("cancel_video_export on leaving failed", e));
      busyRef.current?.(false);
    },
    [],
  );

  const saveFrame = useCallback(() => {
    if (grabbing) return;
    const t = seeker.target();
    setGrabbing(true);
    saveVideoFrame(entry.path, t, cur.current.recipe, shotLabel(t)).then(
      () => {
        if (!mounted.current) return;
        setGrabbing(false);
        onMessage("Saved the frame to Screenshots");
      },
      (e) => {
        console.error("save_video_frame failed", entry.path, e);
        if (!mounted.current) return;
        setGrabbing(false);
        onMessage(errorText(e, "save the frame"), true);
      },
    );
  }, [entry.path, grabbing, onMessage, seeker]);

  const keyframe = (dir: -1 | 1) => {
    pause();
    videoKeyframe(entry.path, seeker.target(), dir).then(
      (k) => {
        if (!mounted.current) return;
        if (k === null) onMessage(dir < 0 ? "No key frame before this one" : "No key frame after this one");
        else seek(frameTime(Math.round(k * (fps ?? 30)), fps ?? 30));
      },
      (e) => {
        console.error("video_keyframe failed", entry.path, e);
        if (mounted.current) onMessage(errorText(e, "find the key frame"), true);
      },
    );
  };

  // --- keys (see video/videoKeys.ts) ---
  const gifLong = isGif && ready && savedLength(edit, duration) > MAX_GIF_SECONDS + 0.05;
  const handlers = {
    toggle,
    pause,
    play,
    seek,
    save,
    saveFrame,
    mark,
    split,
    cutOut,
    keepOnly,
    keyframe,
    undo,
    redo,
    onClose,
    ready,
    unchanged,
    duration,
    frame,
    fps,
    parts,
    shuttle,
    gifTooLong: gifLong,
  };
  const keys = useRef(handlers);
  keys.current = handlers;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const a = videoKeyAction(e, keyTarget(e.target));
      if (!a) return;
      const k = keys.current;
      e.preventDefault();
      if (a.type === "close") {
        if (!savingRef.current) k.onClose();
        return;
      }
      if (savingRef.current || !k.ready) return;
      const v = video.current;
      const t = seeker.target();
      switch (a.type) {
        case "toggle":
          return k.toggle();
        case "pause":
          return k.pause();
        case "shuttle":
          if (!v || v.paused) {
            setShuttle(1);
            return k.play();
          }
          return setShuttle(nextShuttle(k.shuttle));
        case "frame":
          v?.pause();
          return k.seek(stepFrame(t, a.dir, k.fps ?? 1 / k.frame, k.duration));
        case "keyframe":
          return k.keyframe(a.dir);
        case "jump":
          return k.seek(t + a.seconds);
        case "goto": {
          const p = k.parts[partAt(k.parts, t)];
          if (a.to === "start") return k.seek(0);
          if (a.to === "end") return k.seek(Math.max(0, k.duration - k.frame / 2));
          if (!p) return;
          return k.seek(a.to === "markStart" ? p.start : Math.max(p.start, p.end - k.frame / 2));
        }
        case "mark":
          return k.mark(a.edge);
        case "rotate":
          return apply({
            ...cur.current,
            recipe: rotateBy(cur.current.recipe, a.deg),
          });
        case "flip":
          return apply({
            ...cur.current,
            recipe: flip(cur.current.recipe, a.axis),
          });
        case "undo":
          return k.undo();
        case "redo":
          return k.redo();
        case "save":
          if (!k.unchanged && !k.gifTooLong) k.save();
          return;
        case "saveFrame":
          return k.saveFrame();
        case "split":
          return k.split();
        case "removeSegment":
          return k.cutOut();
        case "keepSegment":
          return k.keepOnly();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [apply, seeker]);

  const [wp, hp] = size ? orientedSize(recipe.rotate, size[0], size[1]) : [1, 1];
  const aspect = recipe.aspect.type === "free" ? null : recipe.aspect.type === "original" ? wp / hp : recipe.aspect.w / recipe.aspect.h;
  const src = source === "converted" ? videoUrl(entry.path, entry.modifiedMs) : fileUrl(entry.path, entry.modifiedMs);
  const busy = saving !== null;
  const stageMessage =
    problem ?? (source === "converting" ? `Converting ${entry.ext.toUpperCase()} for editing… ${percent} %` : !ready ? "Loading…" : null);
  const off = !ready || busy;
  const noSound = probe?.sound === "none";
  const badSound = probe?.sound === "unsupported";
  const estimate = ready ? estimateBytes(edit, duration, entry.size, copied) : null;
  const blurOnChange = (e: { currentTarget: HTMLElement }) => e.currentTarget.blur();
  const h = hist.current;

  const length = ready ? savedLength(edit, duration) : 0;
  const gifTooLong = isGif && length > MAX_GIF_SECONDS + 0.05;
  const notes: string[] = [];
  if (replace && !isGif) notes.push("The original goes to the Recycle Bin.");
  if (isGif) notes.push(`Saved as a looping GIF without sound in ${subfolder.current}${ready ? `, ${clock(length)} long` : ""}.`);
  else notes.push(`Saved as MP4${ready ? `, ${clock(length)} long` : ""}${estimate ? `, ${estimate.atMost ? "at most" : "about"} ${sizeText(estimate.bytes)}` : ""}.`);
  if (gifTooLong) notes.push(`A GIF can be at most ${MAX_GIF_SECONDS} seconds long: keep a shorter part or a higher speed.`);
  if (parts.length > 1) notes.push(`${parts.length} parts are joined.`);
  if (lossless && keyStart !== null && keyStart < edit.start - 0.001)
    notes.push(
      `Starts on the exact frame. The ${(edit.start - keyStart).toFixed(1)} s before it, back to the key frame, stay hidden in the file; some players, such as Windows' own, show them.`,
    );
  if (lossless && parts.length > 1) notes.push("Each part after the first starts at the key frame at or before it.");
  if (copied && !lossless) notes.push("The picture is copied as it is, without re-encoding.");
  if (soundEncoded) notes.push("Only the sound is encoded again.");
  if (speed !== 1 && !mute && !noSound && !isGif && !sound.keepPitch) notes.push("The sound's pitch follows the speed.");
  if (badSound && !mute && !isGif) notes.push("Windows can't convert this sound, so the video is saved without it.");
  if (probe?.hdr)
    notes.push(
      copied ? `${probe.hdr} video: the picture is copied as it is.` : `${probe.hdr} video: the saved copy is SDR and may look flatter.`,
    );

  return (
    <main className="app-main editor video-editor" data-slot="video-editor">
      <div className="editor-bar">
        <button type="button" className="btn" onClick={() => onClose()} disabled={busy} title="Back (Esc)" {...keepFocus}>
          <BackIcon />
          Back
        </button>
        <span className="editor-name" title={entry.path}>
          {entry.name}
        </span>
        <div className="editor-tools">
          <button type="button" className="btn" disabled={off || !h.canUndo()} onClick={undo} title="Undo (Ctrl+Z)" {...keepFocus}>
            Undo
          </button>
          <button type="button" className="btn" disabled={off || !h.canRedo()} onClick={redo} title="Redo (Ctrl+Y)" {...keepFocus}>
            Redo
          </button>
          <button
            type="button"
            className="btn"
            disabled={off || pristine}
            onClick={() => apply(initialState())}
            title="Undo all changes (Ctrl+Z brings them back)"
            {...keepFocus}
          >
            Reset
          </button>
        </div>
      </div>

      <div className="editor-stage">
        {source !== "converting" && (
          <video
            ref={(v) => {
              video.current = v;
              setEl(v);
            }}
            className="video-editor-source"
            src={src}
            crossOrigin="anonymous"
            playsInline
            preload="auto"
            onLoadedMetadata={(e) => onMetadata(e.currentTarget)}
            onDurationChange={(e) => setDuration(Number.isFinite(e.currentTarget.duration) ? e.currentTarget.duration : 0)}
            onPlay={() => setPlaying(true)}
            onPause={() => setPlaying(false)}
            onTimeUpdate={onTimeUpdate}
            onSeeked={onSeeked}
            onEnded={onEnded}
            onError={onMediaError}
          />
        )}
        {el && size && !problem && (
          <GlPreview
            src={src}
            video={el}
            sourceSize={size}
            recipe={recipe}
            onError={(m) => setProblem(m === WEBGL2_UNAVAILABLE ? `${WEBGL2_UNAVAILABLE} Editing is turned off.` : m)}
            onLayout={setLayout}
          />
        )}
        {ready && !busy && recipe.mode.type === "crop" && layout && (
          <CropFrame
            crop={constrainCrop(recipe.crop, wp, hp, recipe.straighten)}
            aspect={aspect}
            layout={layout}
            orientedSize={[wp, hp]}
            straighten={recipe.straighten}
            onChange={(crop) => live({ ...cur.current, recipe: { ...cur.current.recipe, crop } })}
            onCommit={commit}
          />
        )}
        {stageMessage && (
          <div className={problem ? "stage-message blocking" : "stage-message"} role={problem ? "alert" : "status"}>
            {problem && <BrokenImageIcon />}
            <p className={problem ? "error" : undefined}>{stageMessage}</p>
          </div>
        )}
      </div>

      <aside className="editor-panel" aria-label="Edit">
        <EditPanel recipe={recipe} size={size} disabled={off} onLive={onLive} onCommit={commit} onChange={onChange} />
        <section className="save-bar" aria-label="Sound, speed and save">
          <label className="field-row">
            <span>Sound</span>
            <select
              className="select"
              value={noSound ? "none" : badSound ? "bad" : mute ? "off" : "on"}
              disabled={off || noSound || badSound}
              onChange={(e) => {
                apply({ ...cur.current, mute: e.target.value === "off" });
                blurOnChange(e);
              }}
            >
              {noSound && <option value="none">No sound</option>}
              {badSound && <option value="bad">Can't be kept</option>}
              <option value="on">Keep</option>
              <option value="off">Remove</option>
            </select>
          </label>
          {!mute && !noSound && !badSound && !isGif && (
            <>
              <Slider
                label="Volume"
                value={sound.volumeDb}
                min={-MAX_VOLUME_DB}
                max={MAX_VOLUME_DB}
                step={0.5}
                format={dbText}
                onLive={(v) =>
                  live({
                    ...cur.current,
                    sound: { ...cur.current.sound, volumeDb: v },
                  })
                }
                onCommit={commit}
                resetTo={0}
                detent={0.75}
                disabled={off}
              />
              <Slider
                label="Fade in"
                value={sound.fadeIn}
                min={0}
                max={MAX_FADE_S}
                step={0.1}
                format={secText}
                onLive={(v) =>
                  live({
                    ...cur.current,
                    sound: { ...cur.current.sound, fadeIn: v },
                  })
                }
                onCommit={commit}
                resetTo={0}
                disabled={off}
              />
              <Slider
                label="Fade out"
                value={sound.fadeOut}
                min={0}
                max={MAX_FADE_S}
                step={0.1}
                format={secText}
                onLive={(v) =>
                  live({
                    ...cur.current,
                    sound: { ...cur.current.sound, fadeOut: v },
                  })
                }
                onCommit={commit}
                resetTo={0}
                disabled={off}
              />
            </>
          )}
          <label className="field-row">
            <span>Speed</span>
            <select
              className="select"
              value={speed}
              disabled={off}
              onChange={(e) => {
                apply({ ...cur.current, speed: Number(e.target.value) });
                blurOnChange(e);
              }}
            >
              {SPEEDS.map((s) => (
                <option key={s} value={s}>
                  {s}x
                </option>
              ))}
            </select>
          </label>
          {speed !== 1 && !mute && !noSound && !badSound && !isGif && (
            <label className="field-row">
              <span>Pitch</span>
              <select
                className="select"
                value={sound.keepPitch ? "keep" : "follow"}
                disabled={off}
                onChange={(e) => {
                  apply({ ...cur.current, sound: { ...cur.current.sound, keepPitch: e.target.value === "keep" } });
                  blurOnChange(e);
                }}
              >
                <option value="keep">Natural</option>
                <option value="follow">Follows the speed</option>
              </select>
            </label>
          )}
          <label className="field-row">
            <span>Format</span>
            <select
              className="select"
              value={format}
              disabled={off}
              onChange={(e) => {
                setFormat(e.target.value === "gif" ? "gif" : "mp4");
                blurOnChange(e);
              }}
            >
              <option value="mp4">MP4 video</option>
              <option value="gif">GIF animation</option>
            </select>
          </label>
          {isGif && (
            <>
              <label className="field-row">
                <span>GIF size</span>
                <select
                  className="select"
                  value={gifEdge}
                  disabled={off}
                  onChange={(e) => {
                    setGifEdge(Number(e.target.value));
                    blurOnChange(e);
                  }}
                >
                  {GIF_EDGES.map((v) => (
                    <option key={v} value={v}>
                      {v} px
                    </option>
                  ))}
                </select>
              </label>
              <label className="field-row">
                <span>Frame rate</span>
                <select
                  className="select"
                  value={gifFps}
                  disabled={off}
                  onChange={(e) => {
                    setGifFps(Number(e.target.value));
                    blurOnChange(e);
                  }}
                >
                  {GIF_RATES.map((v) => (
                    <option key={v} value={v}>
                      {v} fps
                    </option>
                  ))}
                </select>
              </label>
            </>
          )}
          {!isGif && (
            <>
              <label className="field-row">
                <span>Size</span>
                <select
                  className="select"
                  value={maxEdge ?? ""}
                  disabled={off}
                  onChange={(e) => {
                    setMaxEdge(e.target.value === "" ? null : Number(e.target.value));
                    blurOnChange(e);
                  }}
                >
                  {SIZES.map(([label, v]) => (
                    <option key={label} value={v ?? ""}>
                      {label}
                    </option>
                  ))}
                </select>
              </label>
              <label className="field-row">
                <span>File size</span>
                <select
                  className="select"
                  value={targetBytes ?? ""}
                  disabled={off}
                  onChange={(e) => {
                    setTargetBytes(e.target.value === "" ? null : Number(e.target.value));
                    blurOnChange(e);
                  }}
                >
                  {LIMITS.map(([label, v]) => (
                    <option key={label} value={v ?? ""}>
                      {label}
                    </option>
                  ))}
                </select>
              </label>
            </>
          )}
          {probe?.losslessVideo && !isGif && (
            <label className="field-row">
              <span>Quality</span>
              <select
                className="select"
                value={lossless ? "lossless" : "encode"}
                disabled={off || !losslessPossible}
                title={losslessPossible ? undefined : "Lossless saving only cuts and turns the picture; the sound may change"}
                onChange={(e) => {
                  setWantLossless(e.target.value === "lossless");
                  blurOnChange(e);
                }}
              >
                <option value="lossless">Lossless (copies the picture)</option>
                <option value="encode">Re-encode (exact frame)</option>
              </select>
            </label>
          )}
          {!isGif && (
            <label className="field-row">
              <span>Save as</span>
              <select
                className="select"
                value={replace ? "replace" : "copy"}
                disabled={busy}
                onChange={(e) => {
                  chooseReplace(e.target.value === "replace");
                  blurOnChange(e);
                }}
              >
                <option value="copy">Copy in subfolder</option>
                <option value="replace">Replace original</option>
              </select>
            </label>
          )}
          <p className="save-note">{notes.join(" ")}</p>
          {busy ? (
            <div className="save-actions">
              <span className="save-status" role="status">
                Saving… {saving.percent} %{saving.etaS !== null ? ` · about ${leftText(saving.etaS)} left` : ""}
              </span>
              <button type="button" className="btn" onClick={cancel} {...keepFocus}>
                Cancel
              </button>
            </div>
          ) : (
            <div className="save-actions">
              <button
                type="button"
                className="btn"
                disabled={!ready || unchanged || gifTooLong}
                onClick={save}
                title={isGif ? "Save GIF (Ctrl+S)" : "Save video (Ctrl+S)"}
                {...keepFocus}
              >
                {isGif ? "Save GIF" : "Save video"}
              </button>
            </div>
          )}
        </section>
      </aside>

      <div className="video-transport" role="group" aria-label="Playback and parts">
        <div className="transport-row">
          <button
            type="button"
            className="btn icon"
            aria-label={playing ? "Pause" : "Play"}
            title={playing ? "Pause (Space)" : "Play (Space)"}
            disabled={off}
            onClick={toggle}
            {...keepFocus}
          >
            {playing ? <PauseIcon /> : <PlayIcon />}
          </button>
          <div className="trim-column">
            <AtPlayhead playhead={playhead}>
              {(time) => (
                <TrimBar
                  duration={duration}
                  time={time}
                  parts={parts}
                  fps={fps}
                  disabled={off}
                  onSeek={(t) => {
                    video.current?.pause();
                    seek(t);
                  }}
                  onPartsLive={(next) => setParts(next, false)}
                  onPartsCommit={commit}
                  strip={strip}
                  onLaneWidth={setLaneWidth}
                />
              )}
            </AtPlayhead>
            {analysis && !mute && (
              <AtPlayhead playhead={playhead}>
                {(time) => (
                  <Waveform
                    path={entry.path}
                    analysis={analysis}
                    duration={duration}
                    time={time}
                    kept={parts.length > 0 ? parts : undefined}
                    onSeek={seek}
                    label="Sound"
                    disabled={off}
                  />
                )}
              </AtPlayhead>
            )}
          </div>
          <span className="media-time">
            <AtPlayhead playhead={playhead}>{(time) => clockMs(time)}</AtPlayhead>
            {shuttle > 1 && playing ? ` · ${shuttle}x` : ""}
          </span>
        </div>
        <div className="transport-row">
          <span className="part-label">{parts.length > 1 ? `Part ${currentIndex + 1} of ${parts.length}` : "Kept part"}</span>
          <TimeField
            label={parts.length > 1 ? `Start of part ${currentIndex + 1}` : "Start"}
            value={currentPart.start}
            fps={fps}
            disabled={off}
            onEnter={(t) => typedEdge(currentIndex, "start", t)}
          />
          <span aria-hidden="true">–</span>
          <TimeField
            label={parts.length > 1 ? `End of part ${currentIndex + 1}` : "End"}
            value={currentPart.end}
            fps={fps}
            disabled={off}
            onEnter={(t) => typedEdge(currentIndex, "end", t)}
          />
          <button type="button" className="btn" disabled={off} onClick={() => mark("start")} title="Start the part here (I)" {...keepFocus}>
            Start here
          </button>
          <button type="button" className="btn" disabled={off} onClick={() => mark("end")} title="End the part here (O)" {...keepFocus}>
            End here
          </button>
          <button type="button" className="btn" disabled={off} onClick={split} title="Split here (S)" {...keepFocus}>
            <SplitIcon />
            Split
          </button>
          <button
            type="button"
            className="btn"
            disabled={off || parts.length < 2}
            onClick={cutOut}
            title="Cut out this part (Delete; Shift+Delete keeps only this part)"
            {...keepFocus}
          >
            <CutOutIcon />
            Cut out
          </button>
          <span className="transport-spacer" />
          <button
            type="button"
            className="btn"
            disabled={off || grabbing}
            onClick={saveFrame}
            title="Save this frame as an image (Ctrl+E)"
            {...keepFocus}
          >
            <CameraIcon />
            Save frame
          </button>
        </div>
      </div>
    </main>
  );
}
