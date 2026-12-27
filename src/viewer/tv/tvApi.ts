// Films on the television (src-tauri/src/tv).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface Tv {
  id: string;
  name: string;
  kind: "Chromecast" | "DLNA";
}
export interface TvStatus {
  session: number;
  tv: string;
  state: "loading" | "playing" | "paused" | "ended" | "failed";
  /** Seconds into the film. */
  time: number;
  /** 0–1; null when the TV doesn't say. */
  volume: number | null;
  converting: boolean;
  /** Subtitles were chosen, but this TV gets none. */
  withoutSubtitles: boolean;
  error: string | null;
}
export type TvSubtitles = { file: string } | { stream: number };
export type TvOrder = { do: "play" | "pause" | "stop" } | { do: "seek" | "volume"; to: number };

/** Takes about three seconds. */
export const tvSearch = () => invoke<Tv[]>("tv_search");
/** The session's number; what happens comes through `onTvStatus`. */
export const tvPlay = (id: string, path: string, at: number, audio: number, subtitles: TvSubtitles | null) => invoke<number>("tv_play", { id, path, at, audio, subtitles });
export const tvOrder = (session: number, order: TvOrder) => invoke<null>("tv_order", { session, order });
export const onTvStatus = (cb: (s: TvStatus) => void): Promise<UnlistenFn> => listen<TvStatus>("tv-status", (e) => cb(e.payload));
