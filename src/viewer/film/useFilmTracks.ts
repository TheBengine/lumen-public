// The film's sound tracks and subtitles: the ones inside it, and the subtitle files next to it.
import { useEffect, useRef, useState } from "react";
import { findSubtitles, type Subtitle } from "../../lib/api";
import { isSubSize, stepDelay, subDelayOsd, type SubSize } from "../player/cues";
import { externalSubLabel, normLang, soundTrackOsd, subtitleOsd } from "../player/labels";
import { storeSoundLanguage } from "../player/storedLanguage";
import { storedSubtitleLanguage, storedSubtitleSize, storeSubtitleLanguage, storeSubtitleSize } from "../player/storedSubtitles";
import type { TvSubtitles } from "../tv/tvApi";
import { SPEECH_KEY } from "../player/speechApi";
import type { FilmMedia } from "./FilmMedia";
import { audioOptions, subtitleOptions, subtitleTrack, type FilmTrack, type TrackOption } from "./tracks";

/** The engine's text scale for Lumen's sizes. */
const SCALE: Record<SubSize, number> = { small: 0.75, normal: 1, large: 1.35, huge: 1.75 };

export function useFilmTracks(media: FilmMedia, path: string, osd: (text: string) => void, speech: TrackOption[]) {
  const [tracks, setTracks] = useState<FilmTrack[]>([]);
  useEffect(() => {
    const read = () => setTracks(media.tracks);
    media.addEventListener("tracks", read);
    return () => media.removeEventListener("tracks", read);
  }, [media]);

  const [files, setFiles] = useState<Subtitle[] | null>(null);
  useEffect(() => {
    let live = true;
    findSubtitles(path).then(
      (list) => live && setFiles(list),
      (e) => {
        console.error("find_subtitles failed", path, e);
        if (live) setFiles([]);
      },
    );
    return () => {
      live = false;
    };
  }, [path]);

  // --- sound ---
  const sounds = audioOptions(tracks);
  const sound = sounds.find((o) => tracks.some((t) => t.type === "audio" && t.id === o.id && t.selected));
  const chooseSound = (key: string) => {
    const o = sounds.find((x) => x.key === key);
    if (!o) return;
    media.set("aid", String(o.id));
    osd(soundTrackOsd(o.label));
    // The next film starts in this language too.
    if (o.lang) storeSoundLanguage(o.lang);
  };

  // --- subtitles ---
  const inside = subtitleOptions(tracks);
  const options: TrackOption[] = [
    ...(files ?? []).map((s) => ({ key: `f:${s.path}`, label: externalSubLabel(s), lang: normLang(s.lang ?? s.label) })),
    ...inside.map(({ key, label, lang }) => ({ key, label, lang })),
    ...speech,
  ];
  const [first, setFirst] = useState("");
  const [second, setSecond] = useState("");
  // The language picked last time comes on by itself; otherwise a forced default track does.
  const autoDone = useRef(false);
  const ready = files !== null && tracks.length > 0;
  useEffect(() => {
    if (!ready || autoDone.current) return;
    autoDone.current = true;
    const lang = normLang(storedSubtitleLanguage());
    const start = (lang ? options.find((o) => o.lang === lang) : undefined) ?? inside.find((o) => o.forcedDefault);
    if (start) setFirst(start.key);
    // Runs once both lists are known.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready]);

  // A subtitle file is added to the film when it is first chosen; its track is switched on once
  // the engine lists it.
  const added = useRef(new Set<string>());
  useEffect(() => {
    for (const [name, key] of [
      ["sid", first],
      ["secondary-sid", second],
    ]) {
      const none = key === "" || key === SPEECH_KEY;
      const id = none ? null : subtitleTrack(key, tracks);
      if (!none && id === null && !added.current.has(key)) {
        added.current.add(key);
        media.addSubtitles(key.slice(2));
      }
      media.set(name, id === null ? "no" : String(id));
    }
  }, [media, tracks, first, second]);

  const choose = (key: string) => {
    setFirst(key);
    if (key !== "" && key === second) setSecond("");
    const o = options.find((x) => x.key === key);
    if (key !== SPEECH_KEY) storeSubtitleLanguage(o ? o.lang : null);
    osd(subtitleOsd(o ? o.label : null));
  };
  const chooseSecond = (key: string) => {
    setSecond(key);
    const o = options.find((x) => x.key === key);
    osd(o ? `Second subtitles: ${o.label}` : "Second subtitles off");
  };

  const [delayMs, setDelayMs] = useState(0);
  const changeDelay = (stepMs: number | null) => {
    const next = stepMs === null ? 0 : stepDelay(delayMs, stepMs);
    setDelayMs(next);
    osd(subDelayOsd(next, first !== ""));
  };
  const [size, setSizeState] = useState<SubSize>(() => {
    const v = storedSubtitleSize();
    return isSubSize(v) ? v : "normal";
  });
  const setSize = (s: SubSize) => {
    setSizeState(s);
    storeSubtitleSize(s);
  };
  useEffect(() => {
    media.set("sub-delay", String(delayMs / 1000));
    media.set("sub-scale", String(SCALE[size]));
  }, [media, delayMs, size]);

  // For a television: a file, or the stream inside the film.
  const forTv = (): TvSubtitles | null => {
    if (first === "") return null;
    if (first.startsWith("f:")) return { file: first.slice(2) };
    const stream = tracks.find((t) => t.type === "sub" && !t.external && `t:${t.id}` === first)?.["ff-index"];
    return stream === undefined ? null : { stream };
  };

  return {
    sounds,
    sound: sound?.key ?? sounds[0]?.key ?? "",
    /** The sound track's number in the file. */
    soundStream: tracks.find((t) => t.type === "audio" && t.selected && !t.external)?.["ff-index"] ?? null,
    chooseSound,
    subtitles: { options, first, second, choose, chooseSecond, on: first !== "", size, setSize, delayMs, changeDelay, forTv },
  };
}
