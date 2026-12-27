// Subtitles made from the speech, the same for both players: Lumen draws the lines itself.
import { useEffect, useRef, useState } from "react";
import { useAddon } from "../../addons/useAddon";
import { errorText } from "../../app/messages";
import type { SubSize } from "./cues";
import { onSpeech, SPEECH, SPEECH_KEY, speechListen, speechSave, speechStop, speechWant, type SpeechLine, type SpeechLines } from "./speechApi";

const OPTION = [{ key: SPEECH_KEY, label: "From the speech", lang: null }];

/** The choice in the subtitles menu; none until the add-on is installed. */
export const useSpeechOption = () => (useAddon(SPEECH).status?.installed ? OPTION : []);

/** The line said at `time` (the lines are in order). */
export function lineAt(lines: SpeechLine[], time: number): string | null {
  let [lo, hi] = [0, lines.length];
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].start <= time) lo = mid + 1;
    else hi = mid;
  }
  const l = lines[lo - 1];
  return l && time < l.end ? l.text : null;
}

interface Args {
  path: string;
  on: boolean;
  /** The sound track's number in the file; null for the first one. */
  stream: number | null;
  time: number;
  delayMs: number;
  osd(text: string): void;
}

export interface SpeechState {
  on: boolean;
  text: string | null;
  /** This part of the film has not been listened to yet. */
  waiting: boolean;
  percent: number;
  any: boolean;
  save(): void;
}

export function useSpeech({ path, on, stream, time, delayMs, osd }: Args): SpeechState {
  const [heard, setHeard] = useState<SpeechLines | null>(null);
  const [failed, setFailed] = useState(false);
  const now = useRef(time);
  now.current = time;

  useEffect(() => {
    if (!on) return;
    let live = true;
    setHeard(null);
    setFailed(false);
    const un = onSpeech((e) => {
      if (live && e.path === path && e.stream === stream) setHeard(e);
    });
    un.then(() => (live ? speechListen(path, stream, now.current) : true)).catch((e) => {
      console.error("speech_listen failed", path, e);
      if (!live) return;
      setFailed(true);
      osd(errorText(e, "make subtitles from the speech"));
    });
    return () => {
      live = false;
      void un.then((f) => f()).catch(() => {});
      speechStop(path, stream).catch((e) => console.error("speech_stop failed", path, e));
    };
  }, [on, path, stream, osd]);

  const waiting = on && !failed && !heard?.done.some(([a, b]) => time >= a && time < b) && (heard?.percent ?? 0) < 100;
  // Jumped to a part not listened to yet: it comes next.
  const spot = waiting ? Math.floor(time / 10) : null;
  useEffect(() => {
    if (spot !== null) speechWant(path, stream, now.current).catch((e) => console.error("speech_want failed", path, e));
  }, [spot, path, stream]);

  const lines = on && heard ? heard.lines : [];
  return {
    on,
    text: lineAt(lines, time - delayMs / 1000),
    waiting,
    percent: heard?.percent ?? 0,
    any: lines.length > 0,
    save: () =>
      void speechSave(path, stream).then(
        (name) => osd(`Saved ${name}`),
        (e) => {
          console.error("speech_save failed", path, e);
          osd(errorText(e, "save the subtitles"));
        },
      ),
  };
}

export function SpeechLayer({ speech, size }: { speech: SpeechState; size: SubSize }) {
  if (speech.text === null) return null;
  return (
    <div className={`subtitle-layer size-${size}`}>
      <div className="subtitle-line speech">{speech.text}</div>
    </div>
  );
}

export function SpeechNote({ speech }: { speech: SpeechState }) {
  if (!speech.waiting) return null;
  return (
    <div className="player-note" role="status">
      Listening to the speech…
    </div>
  );
}

/** In the player settings (P), while the subtitles come from the speech. */
export function SpeechSettings({ speech }: { speech: SpeechState }) {
  if (!speech.on) return null;
  return (
    <div className="settings-row">
      <span>From the speech: {speech.percent} % of the film</span>
      <button type="button" className="btn" disabled={!speech.any} onClick={speech.save}>
        Save as .srt
      </button>
    </div>
  );
}
