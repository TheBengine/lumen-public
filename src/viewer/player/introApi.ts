// Skipping a series' intro (src-tauri/src/intro).
import { invoke } from "@tauri-apps/api/core";

export interface Intro {
  start: number;
  end: number;
}
/** Null when the setting is off, the file is no episode, or its neighbours share no intro. */
export const findIntro = (path: string) => invoke<Intro | null>("find_intro", { path });
export const cancelIntro = () => invoke<null>("cancel_intro");
export const getSkipIntro = () => invoke<boolean>("get_skip_intro");
export const setSkipIntro = (on: boolean) => invoke<null>("set_skip_intro", { on });
