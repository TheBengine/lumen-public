// The film engine's commands and events (src-tauri/src/film/mod.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface Area {
  x: number;
  y: number;
  width: number;
  height: number;
}
export interface OpenFilm {
  /** Higher than every film before it. */
  id: number;
  path: string;
  /** Where the picture goes, in screen pixels of the window. */
  area: Area;
  set: [string, string][];
}
export interface FilmEvent {
  id: number;
  /** An mpv property, or "loaded", "shown", "failed", "key". */
  name: string;
  value: unknown;
}
export interface SoundEffects {
  boost: number;
  night: boolean;
  voice: boolean;
  eq: readonly number[];
}
export type AfterFilm = "nothing" | "sleep" | "shutDown";

export const filmStatus = () => invoke<{ available: boolean }>("film_status");
export const filmOpen = (film: OpenFilm) => invoke<null>("film_open", { film });
export const filmClose = (id: number) => invoke<null>("film_close", { id });
export const filmPlace = (id: number, area: Area) => invoke<null>("film_place", { id, area });
export const filmSet = (id: number, name: string, value: string) => invoke<null>("film_set", { id, name, value });
export const filmSeek = (id: number, time: number) => invoke<null>("film_seek", { id, time });
export const filmStep = (id: number, forward: boolean) => invoke<null>("film_step", { id, forward });
export const filmAddSubtitles = (id: number, path: string) => invoke<null>("film_add_subtitles", { id, path });
export const filmSound = (id: number, effects: SoundEffects) => invoke<null>("film_sound", { id, effects });
export const filmPicture = (id: number, sharpen: number, mirror: boolean) => invoke<null>("film_picture", { id, sharpen, mirror });
export const filmGet = <T>(id: number, name: string) => invoke<T>("film_get", { id, name });
export const filmCapture = (id: number) => invoke<ArrayBuffer>("film_capture", { id }).then((b) => new Uint8Array(b));
export const filmMatchRate = (fps: number) => invoke<number | null>("film_match_rate", { fps });
export const filmRestoreRate = () => invoke<null>("film_restore_rate");
export const filmPower = (action: Exclude<AfterFilm, "nothing">) => invoke<null>("film_power", { action });
export const onFilm = (cb: (e: FilmEvent) => void): Promise<UnlistenFn> => listen<FilmEvent>("film", (e) => cb(e.payload));
