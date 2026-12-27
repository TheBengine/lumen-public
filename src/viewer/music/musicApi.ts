// The commands and events of the sound player in the film engine (src-tauri/src/film/music.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { FilmEvent, SoundEffects } from "../film/filmApi";

export interface Track {
  /** Higher than every sound before it. */
  id: number;
  path: string;
  /** dB. */
  gain: number;
}
export interface OpenSound {
  track: Track;
  /** Seconds. */
  start: number;
  effects: SoundEffects;
  set: [string, string][];
}

export const musicOpen = (sound: OpenSound) => invoke<null>("music_open", { sound });
/** False when the sound queued before is playing already. */
export const musicNext = (id: number, next: Track | null) => invoke<boolean>("music_next", { id, next });
export const musicSound = (id: number, effects: SoundEffects, gain: number) => invoke<null>("music_sound", { id, effects, gain });
export const musicSet = (id: number, name: string, value: string) => invoke<null>("music_set", { id, name, value });
export const musicSeek = (id: number, time: number) => invoke<null>("music_seek", { id, time });
export const musicClose = (id: number) => invoke<null>("music_close", { id });
export const musicDevices = (id: number) => invoke<{ name: string; description?: string }[]>("music_devices", { id });
export const onMusic = (cb: (e: FilmEvent) => void): Promise<UnlistenFn> => listen<FilmEvent>("music", (e) => cb(e.payload));
