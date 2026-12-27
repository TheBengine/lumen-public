// A video's sound tracks: the ones the webview plays are switched on its element; the others
// (Dolby, DTS, TrueHD) are decoded by FFmpeg in Rust into a separate sound that plays in sync: a
// file decoded first for lossy tracks, a WAV made as it is read for lossless ones (ready at once).
import { useCallback, useEffect, useRef, useState } from "react";
import { cancelSound, onSoundProgress, prepareSound, videoInfo } from "../../lib/api";
import { soundUrl } from "../../lib/mediaUrl";
import type { Entry } from "../../lib/types";
import { silentCodec, soundTrackOsd } from "./labels";
import { storedSoundLanguage, storeSoundLanguage } from "./storedLanguage";
import { keepsSoundWhilePreparing, soundOptions, startingSound, type AudioTrackLike, type SoundOption } from "./soundTracks";
import type { ProbeState } from "./useMediaProbe";
import type { Source } from "./usePlayableSource";

export type { SoundOption } from "./soundTracks";
type WithTracks = HTMLMediaElement & { audioTracks?: ArrayLike<AudioTrackLike> & { length: number } };

/** "This sound (…) needs FFmpeg" is said once per run. */
let ffmpegNoteShown = false;
/**
 * "Preparing … sound" is shown once preparing has taken this long (ms) or reports progress: a
 * lossless track is ready in a fraction of a second, and a note for that long would only flicker.
 */
export const PREPARING_NOTE_MS = 500;

interface Args {
  entry: Entry;
  video: HTMLVideoElement | null;
  probe: ProbeState;
  /** What the element plays: the file itself, or Lumen's converted copy (every track playable). */
  source: Source;
  enabled: boolean;
  osd(text: string): void;
}

export function useSoundTracks({ entry, video, probe, source, enabled, osd }: Args) {
  const converted = source === "converted";
  const [native, setNative] = useState<AudioTrackLike[]>([]);
  const readNative = useCallback(() => {
    const list = (video as WithTracks | null)?.audioTracks;
    setNative(list ? Array.from({ length: list.length }, (_, i) => list[i]) : []);
  }, [video]);
  const enableNative = useCallback(
    (index: number | null) => {
      const list = (video as WithTracks | null)?.audioTracks;
      if (!list || index === null || index >= list.length) return;
      for (let i = 0; i < list.length; i++) list[i].enabled = i === index;
      readNative();
    },
    [video, readNative],
  );

  const probed = enabled && probe.state === "ready" ? probe.probe.audio : [];
  const options = soundOptions(probed, native, converted);

  const [selected, setSelected] = useState("");
  /** `keepOwn`: the sound heard until now keeps playing until the new one is ready. */
  const [preparing, setPreparing] = useState<{ stream: number; name: string; percent: number; keepOwn: boolean; slow: boolean } | null>(null);
  const [sidecar, setSidecar] = useState<{ stream: number; url: string } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const request = useRef(0);
  const asked = useRef(false);

  const stopSidecar = useCallback(() => {
    if (request.current > 0 && asked.current) {
      cancelSound(entry.path).catch((e) => console.error("cancel_sound failed", entry.path, e));
    }
    request.current++;
    setPreparing(null);
    setSidecar(null);
  }, [entry.path]);

  // A sound file already playing keeps playing until its replacement is ready, and goes on if the
  // replacement fails (the menu then shows `before` again).
  const startSidecar = useCallback(
    (opt: SoundOption, keepOwn: boolean, before: string) => {
      if (opt.stream === null) return;
      const stream = opt.stream;
      const id = ++request.current;
      asked.current = true;
      setNote(null);
      setPreparing({ stream, name: opt.name, percent: 0, keepOwn, slow: false });
      prepareSound(entry.path, stream).then(
        (ready) => {
          if (id !== request.current) return;
          setPreparing(null);
          setSidecar({ stream, url: soundUrl(entry.path, stream, entry.modifiedMs, ready.streamed) });
        },
        (e) => {
          console.error("prepare_sound failed", entry.path, stream, e);
          if (id !== request.current) return;
          setPreparing(null);
          setSelected(before);
          setNote(`Couldn't prepare the ${opt.codec || "selected"} sound.`);
        },
      );
    },
    [entry.path, entry.modifiedMs],
  );

  const current = selected || options.find((o) => o.native !== null && native[o.native]?.enabled)?.key || options[0]?.key || "";
  /** `starting`: the file's starting track, chosen by Lumen rather than the viewer (not announced). */
  const choose = useCallback(
    (key: string, starting = false) => {
      const opt = options.find((o) => o.key === key);
      if (!opt) return;
      const before = options.find((o) => o.key === current);
      setSelected(key);
      if (opt.playable) {
        if (preparing || sidecar) stopSidecar();
        enableNative(opt.native);
      } else startSidecar(opt, keepsSoundWhilePreparing(before, starting), current);
      if (!starting) {
        osd(soundTrackOsd(opt.label));
        // The next film starts in this language too.
        if (opt.lang) storeSoundLanguage(opt.lang);
      }
    },
    [options, current, preparing, sidecar, stopSidecar, enableNative, startSidecar, osd],
  );

  // Progress of the sound being prepared.
  const preparingStream = preparing?.stream ?? null;
  useEffect(() => {
    if (preparingStream === null) return;
    let live = true;
    let unlisten: (() => void) | undefined;
    onSoundProgress((e) => {
      if (!live || e.path !== entry.path || e.stream !== preparingStream) return;
      setPreparing((p) => (p && p.stream === e.stream ? { ...p, percent: Math.round(e.percent), slow: true } : p));
    }).then(
      (u) => (live ? (unlisten = u) : u()),
      (e) => console.error("sound progress listener failed", e),
    );
    const id = window.setTimeout(() => setPreparing((p) => (p && p.stream === preparingStream ? { ...p, slow: true } : p)), PREPARING_NOTE_MS);
    return () => {
      live = false;
      unlisten?.();
      window.clearTimeout(id);
    };
  }, [preparingStream, entry.path]);

  // The starting track (the language chosen last, else the file's default): prepared when the webview can't play it, switched on when it can.
  // Only while the file itself plays: a converted copy has its default track on and every track
  // playable, and while it is being made nothing plays (a decode now would only compete with it).
  const autoDone = useRef(false);
  const chooseRef = useRef(choose);
  chooseRef.current = choose;
  useEffect(() => {
    if (autoDone.current || !enabled || source !== "native" || probe.state !== "ready") return;
    const start = startingSound(probe.probe.audio, native, storedSoundLanguage());
    if (start.wait) return;
    autoDone.current = true;
    if (start.choose) chooseRef.current(start.choose, true);
  }, [enabled, source, probe, native]);

  // Leaving the file itself for a converted copy: its tracks are switched on the element, so a
  // separate sound file (playing or being prepared) is stopped.
  const stopRef = useRef(stopSidecar);
  stopRef.current = stopSidecar;
  useEffect(() => {
    if (source === "native") return;
    stopRef.current();
    setSelected("");
  }, [source]);

  // Without FFmpeg, Windows tells whether the (first) sound is one the webview stays silent on.
  useEffect(() => {
    if (!enabled || converted || probe.state !== "missing" || ffmpegNoteShown) return;
    let live = true;
    videoInfo(entry.path).then(
      (info) => {
        const codec = silentCodec(info.audioCodec);
        if (!live || !codec || ffmpegNoteShown) return;
        ffmpegNoteShown = true;
        setNote(`This sound (${codec}) needs FFmpeg`);
      },
      (e) => console.error("video_info failed", entry.path, e),
    );
    return () => {
      live = false;
    };
  }, [enabled, converted, probe.state, entry.path]);
  useEffect(() => {
    if (!note) return;
    const id = window.setTimeout(() => setNote(null), 8000);
    return () => window.clearTimeout(id);
  }, [note]);

  // Leaving the file stops a sound still being prepared.
  const path = entry.path;
  useEffect(
    () => () => {
      if (asked.current) cancelSound(path).catch((e) => console.error("cancel_sound failed", path, e));
    },
    [path],
  );

  return {
    options,
    selected: current,
    /** The chosen track's number in the file, when FFmpeg told. */
    stream: options.find((o) => o.key === current)?.stream ?? null,
    choose,
    readNative,
    /** The separate sound file to play in sync; null while the element's own sound plays. */
    sidecarUrl: sidecar?.url ?? null,
    /** The sound being prepared, once that is worth saying (see `PREPARING_NOTE_MS`). */
    preparing: preparing?.slow ? preparing : null,
    note,
    /**
     * The element's own sound must stay off: a separate sound file plays, or the starting track is
     * being prepared (a track the viewer switched away from is heard until the new one is ready).
     */
    ownSoundOff: sidecar !== null || (preparing !== null && !preparing.keepOwn),
    sidecarFailed: () => {
      setSidecar(null);
      setNote("Couldn't play the prepared sound.");
    },
  };
}
