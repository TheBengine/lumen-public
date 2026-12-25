import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../app/messages";
import {
  audioNormalizeGain,
  audioSilenceBounds,
  cancelAudio,
  cancelVideoExport,
  exportAudio,
  ffmpegStatus,
  getEditSettings,
  onAudioExportProgress,
  onAudioProgress,
  prepareAudio,
  updateEditSettings,
} from "../lib/api";
import { audioUrl, fileUrl } from "../lib/mediaUrl";
import type { AudioFormat, AudioNormalizeInfo, AudioOutput, Entry } from "../lib/types";
import { BackIcon, BrokenImageIcon, PauseIcon, PlayIcon, ZoomInIcon, ZoomOutIcon } from "../topbar/icons";
import { keepFocus } from "../editor/EditPanel";
import Slider from "../editor/Slider";
import { isAudioPlayable } from "../viewer/imageSource";
import {
  addCut,
  AUDIO_SPEEDS,
  audioEdit,
  channelChoices,
  clampTrim,
  clock,
  clockMs,
  describeAudio,
  effectiveFormat,
  emptyHistory,
  estimateBytes,
  followView,
  FORMAT_LABELS,
  isAudioUnchanged,
  isZoomed,
  keepOnly,
  keptLength,
  MAX_FADE_S,
  MAX_GAIN_DB,
  normalizeCuts,
  normalizeGainDb,
  playFrom,
  previewGain,
  pushHistory,
  qualityChoices,
  rateChoices,
  redoHistory,
  savesNothing,
  scrollView,
  setEdge,
  sizeText,
  streamCopyKind,
  undoHistory,
  zoomView,
  type Choice,
  type Cut,
  type History,
  type Trim,
  type View,
} from "./audioModel";
import { audioEditorKey } from "./editorKeys";
import { useAnalysis } from "./useAnalysis";
import Waveform from "./Waveform";

interface Props {
  entry: Entry;
  /** Leaves the editor; `newPath` is the file that replaced the original. */
  onClose(newPath?: string): void;
  onMessage(text: string, error?: boolean): void;
}

/** Everything one undo step takes back. */
interface Doc {
  trim: Trim;
  cuts: Cut[];
  gainDb: number;
  normalize: boolean;
  fadeIn: number;
  fadeOut: number;
  speed: number;
  limit: boolean;
}
const START_DOC: Doc = { trim: { start: 0, end: Infinity }, cuts: [], gainDb: 0, normalize: false, fadeIn: 0, fadeOut: 0, speed: 1, limit: false };

const dbText = (v: number) => `${v > 0 ? "+" : ""}${v.toFixed(1)} dB`;
const secText = (v: number) => (v === 0 ? "Off" : `${v.toFixed(1)} s`);
const isCancelled = (e: unknown) => !!e && typeof e === "object" && (e as { message?: string }).message === "cancelled";
const pick = (list: Choice<AudioOutput>[], value: string) => list.find((c) => c.value === value) ?? list[0];
function setLimiter(node: DynamicsCompressorNode, on: boolean) {
  node.threshold.value = on ? -1 : 0;
  node.ratio.value = on ? 20 : 1;
}

/**
 * Edits one sound: trim, cuts, volume, normalize, fades and speed, heard live while it plays (Web
 * Audio gain on the playing file), saved in the chosen format and quality. Every change is one undo
 * step; the waveform zooms for exact edges.
 */
export default function AudioEditor({ entry, onClose, onMessage }: Props) {
  const audio = useRef<HTMLAudioElement>(null);
  const { analysis, partial, percent: readPercent, failed } = useAnalysis(entry.path);
  const [problem, setProblem] = useState<string | null>(null);
  const [duration, setDuration] = useState(0);
  const [time, setTime] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [format, setFormat] = useState<AudioFormat | "">("");
  const [quality, setQuality] = useState("");
  const [channels, setChannels] = useState("");
  const [rate, setRate] = useState("");
  const [replace, setReplace] = useState(false);
  const [saving, setSaving] = useState<number | null>(null);
  const [selection, setSelection] = useState<Trim | null>(null);
  const [view, setView] = useState<View | null>(null);
  const subfolder = useRef("Redigeret");

  // --- the edit, with undo ---
  const [doc, setDocState] = useState<Doc>(START_DOC);
  const [history, setHistoryState] = useState<History<Doc>>(emptyHistory);
  const docRef = useRef(doc);
  const historyRef = useRef(history);
  const gestureFrom = useRef<Doc | null>(null);
  const setDoc = (d: Doc) => {
    docRef.current = d;
    setDocState(d);
  };
  const setHistory = (h: History<Doc>) => {
    historyRef.current = h;
    setHistoryState(h);
  };
  /** Ends a slider drag or handle drag: one undo step for all of it. */
  const commit = useCallback(() => {
    const from = gestureFrom.current;
    gestureFrom.current = null;
    if (from && from !== docRef.current) setHistory(pushHistory(historyRef.current, from));
  }, []);
  /** A change while dragging (committed on release). */
  const change = useCallback((patch: Partial<Doc>) => {
    if (!gestureFrom.current) gestureFrom.current = docRef.current;
    setDoc({ ...docRef.current, ...patch });
  }, []);
  /** A change that is its own undo step. */
  const apply = useCallback(
    (patch: Partial<Doc>) => {
      commit();
      const before = docRef.current;
      setDoc({ ...before, ...patch });
      setHistory(pushHistory(historyRef.current, before));
    },
    [commit],
  );
  const undo = useCallback(() => {
    commit();
    const r = undoHistory(historyRef.current, docRef.current);
    if (!r) return;
    setHistory(r.history);
    setDoc(r.present);
  }, [commit]);
  const redo = useCallback(() => {
    commit();
    const r = redoHistory(historyRef.current, docRef.current);
    if (!r) return;
    setHistory(r.history);
    setDoc(r.present);
  }, [commit]);

  // --- a playable copy when the webview can't play the file ---
  const [source, setSource] = useState<"native" | "converting" | "converted">(isAudioPlayable(entry.ext) ? "native" : "converting");
  const [percent, setPercent] = useState(0);
  useEffect(() => {
    if (failed) setProblem("This sound can't be read, so it can't be edited.");
  }, [failed]);
  const onMediaError = useCallback(() => {
    console.error("audio editor: media error", entry.path, audio.current?.error);
    if (source === "native") setSource("converting");
    else setProblem("This sound can't be played here, so it can't be edited.");
  }, [entry.path, source]);
  // A sound starts to load when its element is made, but its events reach the handlers only
  // once the element is on the page. One that loaded (or failed) before that is read here.
  useEffect(() => {
    const a = audio.current;
    if (!a) return;
    if (a.error) onMediaError();
    else if (a.readyState >= HTMLMediaElement.HAVE_METADATA) setDuration(Number.isFinite(a.duration) ? a.duration : 0);
  }, [source, onMediaError]);
  useEffect(() => {
    if (source !== "converting") return;
    let live = true;
    let unlisten: (() => void) | undefined;
    onAudioProgress((e) => {
      if (live && e.path === entry.path) setPercent(e.percent);
    }).then(
      (u) => (live ? (unlisten = u) : u()),
      (e) => console.error("audio progress listener failed", e),
    );
    prepareAudio(entry.path).then(
      () => live && setSource("converted"),
      (e) => {
        if (!live) return;
        console.error("prepare_audio failed", entry.path, e);
        setProblem("This sound can't be played here, so it can't be edited.");
      },
    );
    return () => {
      live = false;
      unlisten?.();
      cancelAudio(entry.path).catch((e) => console.error("cancel_audio failed", entry.path, e));
    };
  }, [source, entry.path]);

  useEffect(() => {
    let live = true;
    getEditSettings().then(
      (s) => {
        if (!live) return;
        setReplace(s.replaceOriginal);
        subfolder.current = s.outputSubfolder;
      },
      (e) => console.error("get_edit_settings failed", e),
    );
    return () => {
      live = false;
    };
  }, []);
  // FFmpeg cuts AAC (M4A) and Opus without re-encoding.
  const [hasFfmpeg, setHasFfmpeg] = useState(false);
  useEffect(() => {
    let live = true;
    ffmpegStatus().then(
      (s) => live && setHasFfmpeg(s.available),
      (e) => console.error("ffmpeg_status failed", e),
    );
    return () => {
      live = false;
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

  const full = analysis?.duration || duration || 0;
  const t = clampTrim(doc.trim, full);
  // Cuts outside a moved edge stay stored (they come back with the edge) but count only inside it.
  const cuts = normalizeCuts(doc.cuts, t);
  const opts = { gainDb: doc.gainDb, normalize: doc.normalize, fadeIn: doc.fadeIn, fadeOut: doc.fadeOut, speed: doc.speed, limit: doc.limit };
  const edit = audioEdit(doc.trim, full, opts, cuts);
  const shownView = view && full > 0 ? view : { start: 0, end: full };
  const ready = !!analysis && full > 0 && !problem && source !== "converting";
  const info = analysis?.info;

  // --- loudness of the kept parts (Rust, from the analysis; the saved file gets the same gain) ---
  const [measured, setMeasured] = useState<{ key: string; value: AudioNormalizeInfo } | null>(null);
  const rangeKey = JSON.stringify([edit.start, edit.end, edit.cuts]);
  useEffect(() => {
    if (!ready) return;
    let live = true;
    const e = { ...edit };
    const id = window.setTimeout(() => {
      audioNormalizeGain(entry.path, e).then(
        (value) => live && setMeasured({ key: rangeKey, value }),
        (err) => console.error("audio_normalize_gain failed", entry.path, err),
      );
    }, 120);
    return () => {
      live = false;
      window.clearTimeout(id);
    };
    // The gain depends only on which parts are kept (`rangeKey`).
  }, [ready, rangeKey, entry.path]);
  const levels = measured && measured.key === rangeKey ? measured.value : null;
  const normalizeDb = levels ? levels.gainDb : analysis ? normalizeGainDb(analysis.loudness, analysis.truePeakDb ?? analysis.peakDb) : 0;
  const totalGain = doc.gainDb + (doc.normalize ? normalizeDb : 0);
  const peak = levels ? (levels.truePeakDb ?? levels.peakDb) : (analysis?.truePeakDb ?? analysis?.peakDb ?? null);
  const clipsBy = peak !== null && peak + totalGain > 0.05 ? peak + totalGain : 0;

  // --- live preview: Web Audio gain (can go above 100 %), speed with the pitch following ---
  const graph = useRef<{ ctx: AudioContext; gain: GainNode; limit: DynamicsCompressorNode } | null>(null);
  const ensureGraph = () => {
    const a = audio.current;
    if (graph.current || !a) return;
    try {
      const ctx = new AudioContext();
      const gain = ctx.createGain();
      // Stands in for the saved file's limiter (a hard, fast compressor at -1 dB; off at ratio 1).
      const limit = ctx.createDynamicsCompressor();
      limit.knee.value = 0;
      limit.attack.value = 0.003;
      limit.release.value = 0.05;
      ctx.createMediaElementSource(a).connect(gain).connect(limit).connect(ctx.destination);
      graph.current = { ctx, gain, limit };
      setLimiter(limit, docRef.current.limit);
    } catch (e) {
      // Without Web Audio the preview plays at the file's own level.
      console.error("audio preview graph failed", e);
    }
  };
  useEffect(
    () => () => {
      graph.current?.ctx.close().catch((e) => console.error("closing the audio preview failed", e));
    },
    [],
  );
  const live = useRef({ t, cuts, edit, full, normalizeDb });
  live.current = { t, cuts, edit, full, normalizeDb };
  useEffect(() => {
    if (graph.current) setLimiter(graph.current.limit, doc.limit);
  }, [doc.limit]);
  useEffect(() => {
    const a = audio.current;
    if (!a) return;
    a.playbackRate = doc.speed;
    a.preservesPitch = false;
  }, [doc.speed, source]);
  // Every frame while playing: stop at the end of the kept part, jump over cuts, follow the gain.
  useEffect(() => {
    let raf = 0;
    let shown = -1;
    const tick = () => {
      const a = audio.current;
      const { t: range, cuts: removed, edit: e, full: d, normalizeDb: n } = live.current;
      if (a && !a.paused) {
        const now = a.currentTime;
        const from = playFrom(now, range, removed);
        if (from === null) {
          a.pause();
          a.currentTime = range.end;
        } else if (from - now > 0.005) a.currentTime = from;
        const at = from ?? range.end;
        if (Math.abs(at - shown) >= 1 / 30) {
          shown = at;
          setTime(at);
        }
      }
      const g = graph.current;
      if (a && g) g.gain.gain.setTargetAtTime(previewGain(e, d, a.currentTime, n), g.ctx.currentTime, 0.005);
      raf = window.requestAnimationFrame(tick);
    };
    raf = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(raf);
  }, []);
  // The zoomed view pages along with the playhead.
  useEffect(() => {
    if (view && playing) {
      const next = followView(view, time, full);
      if (next !== view) setView(next);
    }
  }, [view, playing, time, full]);

  const seek = useCallback((to: number) => {
    const a = audio.current;
    if (!a) return;
    const d = live.current.full;
    const at = Math.max(0, Math.min(d, to));
    a.currentTime = at;
    setTime(at);
  }, []);
  const toggle = useCallback(() => {
    const a = audio.current;
    if (!a) return;
    if (!a.paused) return a.pause();
    ensureGraph();
    void graph.current?.ctx.resume();
    const { t: range, cuts: removed } = live.current;
    const from = a.currentTime >= range.end - 0.02 ? range.start : playFrom(a.currentTime, range, removed);
    a.currentTime = from ?? range.start;
    a.play().catch((e) => {
      if (e instanceof DOMException && e.name === "AbortError") return;
      console.error("play failed", entry.path, e);
    });
  }, [entry.path]);
  const onTimeUpdate = () => {
    const a = audio.current;
    if (a && a.paused) setTime(a.currentTime);
  };
  const now = () => audio.current?.currentTime ?? time;
  const edgeHere = (edge: "start" | "end") => apply({ trim: setEdge(t, edge, now(), full) });
  const resetEdge = (edge: "start" | "end") => apply({ trim: edge === "start" ? { start: 0, end: t.end } : { start: t.start, end: full } });
  const dragEdge = (edge: "start" | "end", at: number, done: boolean) => {
    change({ trim: setEdge(t, edge, at, full) });
    if (done) commit();
  };
  const cutSelection = () => {
    if (!selection) return;
    const r = addCut(t, cuts, selection);
    if (!r) return onMessage("Nothing would be left of the sound.");
    apply(r);
    setSelection(null);
  };
  const keepSelection = () => {
    if (!selection) return;
    apply(keepOnly(cuts, selection, full));
    setSelection(null);
  };
  const trimSilence = () => {
    audioSilenceBounds(entry.path).then(
      (b) => {
        if (!b) return onMessage("The sound is silent all through.");
        if (Math.abs(b.start - t.start) < 0.001 && Math.abs(b.end - t.end) < 0.001) return onMessage("There is no silence at the ends.");
        apply({ trim: clampTrim(b, full) });
      },
      (e) => {
        console.error("audio_silence_bounds failed", entry.path, e);
        onMessage(errorText(e, "find the silence"), true);
      },
    );
  };
  const zoom = (dir: 1 | -1 | 0, anchor = now()) => {
    if (full <= 0) return;
    if (dir === 0) return setView(null);
    const next = zoomView(shownView, dir > 0 ? 0.5 : 2, anchor, full);
    setView(isZoomed(next, full) ? next : null);
  };

  // --- saving ---
  const eff: AudioFormat = effectiveFormat(format, entry.ext, info?.lossless ?? false);
  const channelList = info ? channelChoices(eff, info) : [];
  const outChannels = pick(channelList, channels)?.set?.channels;
  const qualities = info ? qualityChoices(eff, info, outChannels) : [];
  const rates = info ? rateChoices(eff, info) : [];
  const output: AudioOutput = { ...pick(qualities, quality)?.set, ...pick(channelList, channels)?.set, ...pick(rates, rate)?.set };
  const custom = Object.keys(output).length > 0;
  const chooseFormat = (f: AudioFormat | "") => {
    setFormat(f);
    setQuality("");
    setChannels("");
    setRate("");
  };
  const nothing = savesNothing(edit, format, entry.ext, info?.lossless ?? false);

  const savingRef = useRef(false);
  const save = useCallback(() => {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(0);
    audio.current?.pause();
    let unlisten: (() => void) | undefined;
    const done = () => {
      unlisten?.();
      savingRef.current = false;
      setSaving(null);
    };
    onAudioExportProgress((e) => {
      if (e.path === entry.path && savingRef.current) setSaving(e.percent);
    })
      .then((u) => {
        unlisten = u;
        return exportAudio(entry.path, edit, format === "" ? null : format, replace, custom ? output : null);
      })
      .then(
        (outcome) => {
          done();
          const name = outcome.output.slice(Math.max(outcome.output.lastIndexOf("\\"), outcome.output.lastIndexOf("/")) + 1);
          if (outcome.replaced) {
            onMessage(`Replaced the original with ${name}; the old version is in the Recycle Bin`);
            onClose(outcome.output);
          } else onMessage(`Saved ${name} to ${subfolder.current}`);
        },
        (e) => {
          done();
          if (isCancelled(e)) return onMessage("Saving was cancelled");
          console.error("export_audio failed", entry.path, e);
          onMessage(errorText(e, "save the sound"), true);
        },
      );
  }, [edit, entry.path, format, onClose, onMessage, replace, custom, output]);
  const cancel = () => {
    cancelVideoExport().catch((e) => {
      console.error("cancel export failed", e);
      onMessage(errorText(e, "cancel saving"), true);
    });
  };

  // --- keys ---
  const keys = useRef({ toggle, edgeHere, resetEdge, onClose, ready, seek, save, nothing, undo, redo, trimSilence, cutSelection, keepSelection, zoom, t, now });
  keys.current = { toggle, edgeHere, resetEdge, onClose, ready, seek, save, nothing, undo, redo, trimSilence, cutSelection, keepSelection, zoom, t, now };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const k = keys.current;
      const action = audioEditorKey(e, e.target as HTMLElement | null);
      if (!action) return;
      if (action.type === "close") {
        e.preventDefault();
        if (!savingRef.current) k.onClose();
        return;
      }
      // Stopped even while the editor can't act on it, so a focused select doesn't take it.
      e.preventDefault();
      if (savingRef.current || !k.ready) return;
      if (e.repeat && (action.type === "toggle" || action.type === "save" || action.type === "trimSilence")) return;
      switch (action.type) {
        case "toggle":
          return k.toggle();
        case "save":
          return k.nothing ? undefined : k.save();
        case "undo":
          return k.undo();
        case "redo":
          return k.redo();
        case "edge":
          return k.edgeHere(action.edge);
        case "resetEdge":
          return k.resetEdge(action.edge);
        case "toEdge":
          return k.seek(action.edge === "start" ? k.t.start : k.t.end);
        case "seek":
          return k.seek(k.now() + action.by);
        case "trimSilence":
          return k.trimSilence();
        case "cut":
          return k.cutSelection();
        case "keepSelection":
          return k.keepSelection();
        case "zoom":
          return k.zoom(action.dir);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const busy = saving !== null;
  const disabled = !ready || busy;
  const kept = keptLength(t, cuts);
  const savedSeconds = kept / doc.speed;
  const lossless = eff === "wav" || eff === "flac";
  const trimOnly = edit.gainDb === 0 && !edit.normalize && edit.fadeIn === 0 && edit.fadeOut === 0 && edit.speed === 1 && (edit.cuts ?? []).length === 0 && !edit.limit;
  const copyKind = info && !custom && trimOnly && !isAudioUnchanged(edit) ? streamCopyKind(entry.ext, info.codec, eff, hasFfmpeg) : null;
  const stageMessage =
    problem ??
    (source === "converting"
      ? `Preparing ${entry.ext.toUpperCase()} for listening… ${percent} %`
      : !analysis
        ? `Reading the sound… ${readPercent} %`
        : null);
  const envelope = useCallback(
    (at: number) => previewGain({ ...edit, gainDb: 0, normalize: false }, full, at, 0),
    [rangeKey, edit.fadeIn, edit.fadeOut, edit.speed, full],
  );
  const showsFades = doc.fadeIn > 0 || doc.fadeOut > 0;

  return (
    <main className="app-main editor audio-editor" data-slot="audio-editor">
      <div className="editor-bar">
        <button type="button" className="btn" onClick={() => onClose()} disabled={busy} title="Back (Esc)" {...keepFocus}>
          <BackIcon />
          Back
        </button>
        <span className="editor-name" title={entry.path}>
          {entry.name}
        </span>
        {info && <span className="editor-pos">{describeAudio(info)}</span>}
        <div className="editor-tools">
          <button type="button" className="btn" disabled={disabled || history.past.length === 0} onClick={undo} title="Undo (Ctrl+Z)" {...keepFocus}>
            Undo
          </button>
          <button type="button" className="btn" disabled={disabled || history.future.length === 0} onClick={redo} title="Redo (Ctrl+Y)" {...keepFocus}>
            Redo
          </button>
          <button type="button" className="btn" disabled={disabled || isAudioUnchanged(edit)} onClick={() => apply(START_DOC)} {...keepFocus}>
            Reset
          </button>
        </div>
      </div>

      <div className="editor-stage audio-stage">
        {source !== "converting" && (
          <audio
            ref={audio}
            src={source === "converted" ? audioUrl(entry.path, entry.modifiedMs) : fileUrl(entry.path, entry.modifiedMs)}
            crossOrigin="anonymous"
            preload="auto"
            onLoadedMetadata={(e) => setDuration(Number.isFinite(e.currentTarget.duration) ? e.currentTarget.duration : 0)}
            onPlay={() => setPlaying(true)}
            onPause={() => {
              setPlaying(false);
              if (audio.current) setTime(audio.current.currentTime);
            }}
            onTimeUpdate={onTimeUpdate}
            onSeeked={onTimeUpdate}
            onError={onMediaError}
          />
        )}
        {!problem && (analysis || partial) && (
          <Waveform
            path={entry.path}
            analysis={analysis}
            partial={partial}
            duration={full}
            time={time}
            view={shownView}
            range={t}
            cuts={cuts}
            selection={selection}
            envelope={showsFades ? envelope : undefined}
            onSeek={seek}
            onSelect={setSelection}
            onEdge={dragEdge}
            onZoom={(factor, anchor) => {
              const next = zoomView(shownView, factor, anchor, full);
              setView(isZoomed(next, full) ? next : null);
            }}
            onScroll={(by) => view && setView(scrollView(view, by, full))}
            label="Position"
            disabled={disabled}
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
        <fieldset className="edit-panel" disabled={disabled}>
          <section className="panel-section">
            <h2>Volume</h2>
            <Slider
              label="Volume"
              value={doc.gainDb}
              min={-MAX_GAIN_DB}
              max={MAX_GAIN_DB}
              step={0.5}
              format={dbText}
              onLive={(v) => change({ gainDb: v })}
              onCommit={commit}
              resetTo={0}
              detent={0.75}
            />
            <div className="chips">
              <button type="button" className="chip" aria-pressed={doc.normalize} onClick={() => apply({ normalize: !doc.normalize })} {...keepFocus}>
                Normalize
              </button>
              <button
                type="button"
                className="chip"
                aria-pressed={doc.limit}
                title="Peaks above -1 dB are turned down smoothly instead of clipping"
                onClick={() => apply({ limit: !doc.limit })}
                {...keepFocus}
              >
                Limit peaks
              </button>
            </div>
            <p className="save-note">
              {analysis
                ? `${cuts.length > 0 || edit.start > 0 || edit.end !== null ? "Kept part: " : ""}loudness ${
                    (levels ?? analysis).loudness === null ? "–" : `${(levels ?? analysis).loudness!.toFixed(1)} LUFS`
                  }, peak ${peak === null ? "–" : `${peak.toFixed(1)} dB`}.` +
                  (doc.normalize ? ` Normalize: ${dbText(normalizeDb)} (to -14 LUFS, peaks stay below -1 dB).` : "")
                : " "}
            </p>
            {clipsBy > 0 && (
              <p className="save-note clip-note" role="status">
                {doc.limit ? `Peaks go ${clipsBy.toFixed(1)} dB over and are limited to -1 dB.` : `Peaks clip by ${clipsBy.toFixed(1)} dB. Lower the volume or limit peaks.`}
              </p>
            )}
          </section>
          <section className="panel-section">
            <h2>Fades</h2>
            <Slider label="Fade in" value={doc.fadeIn} min={0} max={Math.min(MAX_FADE_S, 20)} step={0.1} format={secText} onLive={(v) => change({ fadeIn: v })} onCommit={commit} resetTo={0} />
            <Slider label="Fade out" value={doc.fadeOut} min={0} max={Math.min(MAX_FADE_S, 20)} step={0.1} format={secText} onLive={(v) => change({ fadeOut: v })} onCommit={commit} resetTo={0} />
          </section>
        </fieldset>
        <section className="save-bar" aria-label="Speed and save">
          <label className="field-row">
            <span>Speed</span>
            <select className="select" value={doc.speed} disabled={disabled} onChange={(e) => apply({ speed: Number(e.target.value) })}>
              {AUDIO_SPEEDS.map((s) => (
                <option key={s} value={s}>
                  {s}x
                </option>
              ))}
            </select>
          </label>
          <label className="field-row">
            <span>Format</span>
            <select className="select" value={format} disabled={busy} onChange={(e) => chooseFormat(e.target.value as AudioFormat | "")}>
              {FORMAT_LABELS.map(([v, label]) => (
                <option key={label} value={v}>
                  {label}
                </option>
              ))}
            </select>
          </label>
          {qualities.length > 0 && (
            <label className="field-row">
              <span>{lossless ? "Bit depth" : "Bitrate"}</span>
              <select className="select" value={quality} disabled={busy} onChange={(e) => setQuality(e.target.value)}>
                {qualities.map((c) => (
                  <option key={c.value} value={c.value}>
                    {c.label}
                  </option>
                ))}
              </select>
            </label>
          )}
          {channelList.length > 1 && (
            <label className="field-row">
              <span>Channels</span>
              <select className="select" value={channels} disabled={busy} onChange={(e) => setChannels(e.target.value)}>
                {channelList.map((c) => (
                  <option key={c.value} value={c.value}>
                    {c.label}
                  </option>
                ))}
              </select>
            </label>
          )}
          {rates.length > 1 && (
            <label className="field-row">
              <span>Sample rate</span>
              <select className="select" value={rate} disabled={busy} onChange={(e) => setRate(e.target.value)}>
                {rates.map((c) => (
                  <option key={c.value} value={c.value}>
                    {c.label}
                  </option>
                ))}
              </select>
            </label>
          )}
          <label className="field-row">
            <span>Save as</span>
            <select className="select" value={replace ? "replace" : "copy"} disabled={busy} onChange={(e) => chooseReplace(e.target.value === "replace")}>
              <option value="copy">Copy in subfolder</option>
              <option value="replace">Replace original</option>
            </select>
          </label>
          <p className="save-note">
            {replace ? "The original goes to the Recycle Bin. " : ""}
            {ready && info ? `${clock(savedSeconds)} long, about ${sizeText(estimateBytes(eff, output, info, savedSeconds))}. ` : ""}
            {copyKind === "mp3"
              ? "Cut without re-encoding; tags and cover stay."
              : copyKind === "ffmpeg"
                ? "Cut by FFmpeg without re-encoding, at packet edges (about 20 ms)."
                : lossless
                ? custom
                  ? "Lossless."
                  : "Lossless: same sample rate and bit depth as the source."
                : "Lossy: re-encoded."}
            {doc.speed !== 1 ? " The pitch follows the speed." : ""}
          </p>
          {busy ? (
            <div className="save-actions">
              <span className="save-status" role="status">
                Saving… {saving} %
              </span>
              <button type="button" className="btn" onClick={cancel} {...keepFocus}>
                Cancel
              </button>
            </div>
          ) : (
            <div className="save-actions">
              <button type="button" className="btn" disabled={!ready || nothing} onClick={save} title="Save (Enter)" {...keepFocus}>
                Save sound
              </button>
            </div>
          )}
        </section>
      </aside>

      <div className="video-transport audio-transport" role="group" aria-label="Playback and trim">
        <button type="button" className="btn icon" aria-label={playing ? "Pause" : "Play"} disabled={disabled} onClick={toggle} {...keepFocus}>
          {playing ? <PauseIcon /> : <PlayIcon />}
        </button>
        <span className="media-time">
          {clockMs(time)} / {clock(full)}
        </span>
        <button type="button" className="btn icon" aria-label="Zoom out (−)" disabled={disabled || !view} onClick={() => zoom(-1)} {...keepFocus}>
          <ZoomOutIcon />
        </button>
        <button type="button" className="btn icon" aria-label="Zoom in (+)" disabled={disabled} onClick={() => zoom(1)} {...keepFocus}>
          <ZoomInIcon />
        </button>
        {view && (
          <span className="media-time" title="The part shown (0 shows all)">
            {clock(view.start)} – {clock(view.end)}
          </span>
        )}
        <span className="transport-spacer" />
        {selection ? (
          <>
            <span className="media-time" title="The marked part">
              Marked {clockMs(selection.start)} – {clockMs(selection.end)}
            </span>
            <button type="button" className="btn" disabled={disabled} onClick={cutSelection} title="Remove the marked part (Delete)" {...keepFocus}>
              Cut
            </button>
            <button type="button" className="btn" disabled={disabled} onClick={keepSelection} title="Keep only the marked part (Shift+Delete)" {...keepFocus}>
              Keep only
            </button>
          </>
        ) : (
          <>
            <button type="button" className="btn" disabled={disabled} onClick={trimSilence} title="Trim the silence at both ends (Shift+T)" {...keepFocus}>
              Trim silence
            </button>
            <button type="button" className="btn" disabled={disabled} onClick={() => edgeHere("start")} title="Start the kept part here (I)" {...keepFocus}>
              Start here
            </button>
            <button type="button" className="btn" disabled={disabled} onClick={() => edgeHere("end")} title="End the kept part here (O)" {...keepFocus}>
              End here
            </button>
          </>
        )}
        <span className="media-time" title={cuts.length > 0 ? `The part that is saved, ${cuts.length} ${cuts.length === 1 ? "cut" : "cuts"} removed` : "The part that is saved"}>
          {clockMs(t.start)} – {clockMs(t.end)}
          {cuts.length > 0 ? ` · ${cuts.length} ${cuts.length === 1 ? "cut" : "cuts"}` : ""}
        </span>
      </div>
    </main>
  );
}
