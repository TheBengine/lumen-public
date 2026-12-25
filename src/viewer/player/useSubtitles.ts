// Subtitles: files next to the video and text streams inside it, shown in Lumen's own layer (so
// they stay on screen in every picture mode), with a delay and a size.
import { useCallback, useEffect, useRef, useState } from "react";
import { cancelSubtitles, embeddedSubtitles, findSubtitles, onSubtitlesProgress, readSubtitles, type Subtitle } from "../../lib/api";
import type { Entry } from "../../lib/types";
import { isSubSize, shiftedCue, stepDelay, subDelayOsd, type CueTimes, type SubSize } from "./cues";
import { embeddedSubLabel, externalSubLabel, normLang, subtitleOsd } from "./labels";
import type { ProbeState } from "./useMediaProbe";

const SUB_LANG_KEY = "lumen.subtitleLanguage";
/** A read that takes longer than this shows "Loading subtitles…" (one from memory is instant). */
const LOADING_NOTE_MS = 300;
const SUB_SIZE_KEY = "lumen.subtitleSize";

function stored(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch (e) {
    console.error("reading a stored setting failed", key, e);
    return null;
  }
}
function store(key: string, value: string | null) {
  try {
    if (value === null) window.localStorage.removeItem(key);
    else window.localStorage.setItem(key, value);
  } catch (e) {
    console.error("storing a setting failed", key, e);
  }
}

export interface SubOption {
  /** "f:<path>" for a file, "e:<stream index>" for a stream inside the video. */
  key: string;
  label: string;
  lang: string | null;
}

interface Args {
  entry: Entry;
  video: HTMLVideoElement | null;
  probe: ProbeState;
  enabled: boolean;
  /** Changes when the element loads another source (tracks are added again). */
  source: string;
  osd(text: string): void;
}

export function useSubtitles({ entry, video, probe, enabled, source, osd }: Args) {
  const [files, setFiles] = useState<Subtitle[]>([]);
  const [filesKnown, setFilesKnown] = useState(false);
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    findSubtitles(entry.path).then(
      (list) => {
        if (!live) return;
        setFiles(list);
        setFilesKnown(true);
      },
      (e) => {
        console.error("find_subtitles failed", entry.path, e);
        if (live) setFilesKnown(true);
      },
    );
    return () => {
      live = false;
    };
  }, [entry.path, enabled]);

  const embedded = enabled && probe.state === "ready" ? probe.probe.subtitles.filter((s) => s.text) : [];
  const options: SubOption[] = [
    ...files.map((s) => ({ key: `f:${s.path}`, label: externalSubLabel(s), lang: normLang(s.lang ?? s.label) })),
    ...embedded.map((s) => ({ key: `e:${s.index}`, label: embeddedSubLabel(s), lang: normLang(s.language) })),
  ];

  // The language picked last time comes on by itself; otherwise a forced default stream does.
  const [selected, setSelected] = useState("");
  const autoDone = useRef(false);
  const probeSettled = probe.state !== "loading";
  useEffect(() => {
    if (autoDone.current || !enabled || !probeSettled || !filesKnown) return;
    autoDone.current = true;
    const lang = normLang(stored(SUB_LANG_KEY));
    const match = lang ? options.find((o) => o.lang === lang) : undefined;
    const forced = embedded.find((s) => s.forced && s.isDefault);
    if (match) setSelected(match.key);
    else if (forced) setSelected(`e:${forced.index}`);
    // Runs once both lists are known.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, probeSettled, filesKnown]);

  const choose = useCallback(
    (key: string) => {
      setSelected(key);
      const o = options.find((x) => x.key === key);
      store(SUB_LANG_KEY, o ? o.lang : null);
      osd(subtitleOsd(o ? o.label : null));
    },
    [options, osd],
  );

  const [delayMs, setDelayMs] = useState(0);
  const delayRef = useRef(0);
  delayRef.current = delayMs;
  const showingRef = useRef(false);
  showingRef.current = selected !== "";
  // Works with no track on too: the delay is kept for the track turned on next.
  const changeDelay = useCallback(
    (stepMs: number | null) => {
      const next = stepMs === null ? 0 : stepDelay(delayRef.current, stepMs);
      setDelayMs(next);
      osd(subDelayOsd(next, showingRef.current));
    },
    [osd],
  );

  const [size, setSizeState] = useState<SubSize>(() => {
    const v = stored(SUB_SIZE_KEY);
    return isSubSize(v) ? v : "normal";
  });
  const setSize = useCallback((s: SubSize) => {
    setSizeState(s);
    store(SUB_SIZE_KEY, s);
  }, []);

  // The cues on screen, drawn into the layer (VTTCue's own safe HTML: italics, bold, …).
  const [layer, setLayer] = useState<HTMLDivElement | null>(null);
  const track = useRef<TextTrack | null>(null);
  const originals = useRef(new Map<TextTrackCue, CueTimes>());
  const render = useCallback(() => {
    if (!layer) return;
    const active = track.current?.activeCues;
    const lines: Node[] = [];
    for (let i = 0; active && i < active.length; i++) {
      const cue = active[i];
      const line = document.createElement("div");
      line.className = "subtitle-line";
      if (typeof (cue as VTTCue).getCueAsHTML === "function") line.append((cue as VTTCue).getCueAsHTML());
      else line.textContent = (cue as VTTCue).text ?? "";
      lines.push(line);
    }
    layer.replaceChildren(...lines);
  }, [layer]);
  const applyDelay = useCallback(() => {
    const cues = track.current?.cues;
    for (let i = 0; cues && i < cues.length; i++) {
      const cue = cues[i];
      let orig = originals.current.get(cue);
      if (!orig) {
        orig = { start: cue.startTime, end: cue.endTime };
        originals.current.set(cue, orig);
      }
      const t = shiftedCue(orig, delayRef.current);
      cue.startTime = t.start;
      cue.endTime = t.end;
    }
    render();
  }, [render]);

  // A track inside the video is read from the whole file (all its text tracks in one pass, which
  // can take minutes for a big file): shown while it runs, stopped when no longer wanted.
  const [loading, setLoading] = useState<{ percent: number } | null>(null);
  const pending = useRef(0);
  useEffect(() => {
    if (!video || !selected) return;
    let live = true;
    let url = "";
    let el: HTMLTrackElement | null = null;
    let noteTimer: number | undefined;
    let load: Promise<string>;
    if (selected.startsWith("f:")) load = readSubtitles(selected.slice(2));
    else {
      pending.current++;
      noteTimer = window.setTimeout(() => live && setLoading({ percent: 0 }), LOADING_NOTE_MS);
      load = embeddedSubtitles(entry.path, Number(selected.slice(2))).finally(() => {
        pending.current--;
        window.clearTimeout(noteTimer);
        if (live) setLoading(null);
      });
    }
    load.then(
      (vtt) => {
        if (!live) return;
        url = URL.createObjectURL(new Blob([vtt], { type: "text/vtt" }));
        el = document.createElement("track");
        el.kind = "subtitles";
        el.src = url;
        el.default = true;
        video.appendChild(el);
        // Hidden: the cues are drawn by Lumen's layer, which stays on screen in every picture mode.
        el.track.mode = "hidden";
        track.current = el.track;
        originals.current = new Map();
        el.track.oncuechange = render;
        el.addEventListener("load", applyDelay);
        el.addEventListener("error", () => console.error("the subtitle track failed to load", selected));
      },
      (e) => {
        console.error("loading subtitles failed", selected, e);
        if (live) {
          setSelected("");
          osd("Couldn't load these subtitles");
        }
      },
    );
    return () => {
      live = false;
      window.clearTimeout(noteTimer);
      setLoading(null);
      if (el) {
        el.track.oncuechange = null;
        el.track.mode = "disabled";
        el.remove();
      }
      track.current = null;
      layer?.replaceChildren();
      if (url) URL.revokeObjectURL(url);
    };
  }, [video, selected, source, entry.path, layer, render, applyDelay, osd]);
  useEffect(applyDelay, [delayMs, applyDelay]);

  // Progress of a long read.
  const showingLoad = loading !== null;
  useEffect(() => {
    if (!showingLoad) return;
    let live = true;
    let unlisten: (() => void) | undefined;
    onSubtitlesProgress((e) => {
      if (live && e.path === entry.path) setLoading((l) => (l ? { percent: Math.round(e.percent) } : l));
    }).then(
      (u) => (live ? (unlisten = u) : u()),
      (e) => console.error("subtitle progress listener failed", e),
    );
    return () => {
      live = false;
      unlisten?.();
    };
  }, [showingLoad, entry.path]);

  // Subtitles turned off or switched to a file while the video's own were still being read: the
  // read stops. Leaving the file stops it too.
  useEffect(() => {
    if (selected.startsWith("e:") || pending.current === 0) return;
    cancelSubtitles(entry.path).catch((e) => console.error("cancel_subtitles failed", entry.path, e));
  }, [selected, entry.path]);
  const path = entry.path;
  useEffect(
    () => () => {
      if (pending.current > 0) cancelSubtitles(path).catch((e) => console.error("cancel_subtitles failed", path, e));
    },
    [path],
  );

  return {
    options,
    selected,
    choose,
    delayMs,
    changeDelay,
    size,
    setSize,
    layerRef: setLayer,
    /** A track inside the video is being read (shown after a moment); `percent` once known. */
    loading,
    /** A subtitle track is on. */
    showing: selected !== "",
  };
}
