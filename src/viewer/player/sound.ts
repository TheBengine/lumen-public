// Sound settings of the player: volume steps, boost, night mode, voice boost, equalizer, delay.
import { FLAT, isFlat, type Eq } from "./equalizer";
import { soundPrefs } from "./soundPrefs";

export interface SoundSettings {
  /** 1..3: gain on top of the volume (300 % at most). */
  boost: number;
  /** Evens out loud and quiet parts (a compressor; mixes to stereo). */
  night: boolean;
  /** Lifts dialogue (+6 dB around 2.5 kHz). */
  voice: boolean;
  /** The equalizer's bands, dB. */
  eq: Eq;
  /** Sound later (+) or earlier (−) than the picture, ms. */
  delayMs: number;
}

export const DEFAULT_SOUND: SoundSettings = { boost: 1, night: false, voice: false, eq: FLAT, delayMs: 0 };
/** These carry over to the next file: boost, night mode and voice boost until Lumen closes, the equalizer for good (soundPrefs.ts). */
export const sessionSound: Omit<SoundSettings, "delayMs"> = { boost: DEFAULT_SOUND.boost, night: DEFAULT_SOUND.night, voice: DEFAULT_SOUND.voice, eq: soundPrefs().eq };
export const BOOST_MAX = 3;
export const DELAY_MIN_MS = -500;
export const DELAY_MAX_MS = 2000;
/** Volume change per wheel notch or arrow key. */
export const VOLUME_STEP = 0.05;
/** Extra gain while night mode compresses (it makes everything quieter). */
export const NIGHT_MAKEUP = 1.5;

/** The volume after a step, kept within 0..1 and on whole percents. */
export function stepVolume(volume: number, delta: number): number {
  return Math.round(Math.max(0, Math.min(1, volume + delta)) * 100) / 100;
}

/** The delay that can be used: native sound can only be held back (a delay node), never pulled ahead. */
export function usableDelay(delayMs: number, sidecar: boolean): number {
  const d = Math.max(DELAY_MIN_MS, Math.min(DELAY_MAX_MS, Math.round(delayMs)));
  return sidecar ? d : Math.max(0, d);
}

/**
 * Whether the Web Audio graph is needed: only for boost, night mode, voice boost, the equalizer or a delay of the
 * video's own sound (a separate sound file is delayed by the sync instead).
 */
export function needsGraph(s: SoundSettings, sidecar: boolean): boolean {
  return s.boost > 1 || s.night || s.voice || !isFlat(s.eq) || (!sidecar && s.delayMs > 0);
}

/**
 * Which of the graph's optional nodes are connected, as a key: the graph is rewired only when this
 * changes. Boost and delay amounts are set on the connected nodes, so dragging their sliders never
 * disconnects anything.
 */
export function graphTopology(s: SoundSettings, sidecar: boolean): string {
  const delay = !sidecar && usableDelay(s.delayMs, false) > 0;
  return `${sidecar ? "side" : "own"}|${s.voice ? "voice" : ""}|${isFlat(s.eq) ? "" : "eq"}|${s.night ? "night" : ""}|${delay ? "delay" : ""}`;
}

/** The master gain: the boost, plus make-up gain while night mode compresses. */
export const masterGain = (s: SoundSettings) => Math.max(1, Math.min(BOOST_MAX, s.boost)) * (s.night ? NIGHT_MAKEUP : 1);

/**
 * Turns wheel deltas into volume steps: a mouse notch (about 100 px or 1 line) is one step;
 * touchpads' small deltas add up first. Returns how many steps up (+) or down (−) to take.
 */
export function createWheelSteps() {
  let pending = 0;
  return (deltaY: number, deltaMode: number): number => {
    pending += deltaMode === 1 ? deltaY * 100 : deltaMode === 2 ? deltaY * 300 : deltaY;
    const steps = Math.trunc(pending / 100);
    pending -= steps * 100;
    return steps === 0 ? 0 : -steps;
  };
}
