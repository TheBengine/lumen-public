// Subtitles made from the speech in a film (src-tauri/src/speech_commands.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** The add-on. */
export const SPEECH = "speech";
/** The choice in the subtitles menu. */
export const SPEECH_KEY = "speech";

export interface SpeechLine {
  /** Seconds. */
  start: number;
  end: number;
  text: string;
}
export interface SpeechLines {
  path: string;
  stream: number | null;
  lines: SpeechLine[];
  language: string | null;
  percent: number;
  /** The parts of the film listened to, in seconds. */
  done: [number, number][];
}

/** Listens from `at` on; true when the whole film is done, false when it was stopped. */
export const speechListen = (path: string, stream: number | null, at: number) => invoke<boolean>("speech_listen", { path, stream, at });
export const speechWant = (path: string, stream: number | null, at: number) => invoke<null>("speech_want", { path, stream, at });
export const speechStop = (path: string, stream: number | null) => invoke<null>("speech_stop", { path, stream });
/** Resolves to the name of the file written. */
export const speechSave = (path: string, stream: number | null) => invoke<string>("speech_save", { path, stream });
export const onSpeech = (cb: (e: SpeechLines) => void): Promise<UnlistenFn> => listen<SpeechLines>("speech", (e) => cb(e.payload));
