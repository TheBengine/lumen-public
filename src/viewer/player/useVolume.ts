// The volume: slider, arrow keys, wheel and mute, one state for both players.
import { useRef, useState } from "react";
import type { RemoteVolume } from "../tv/useTv";
import { createWheelSteps, stepVolume, VOLUME_STEP } from "./sound";
import { storedVolume, storeVolume } from "./storedVolume";

/** `startMuted`: silent from the start. `tv`: the film plays on a television, and it is that one's volume that changes. */
export function useVolume(osd: (text: string) => void, startMuted = false, tv: RemoteVolume | null = null) {
  const [own, setVolumeState] = useState(storedVolume);
  const [ownMuted, setMuted] = useState(startMuted);
  /** The television's volume before it was muted here. */
  const loud = useRef(0.2);
  const volume = tv ? tv.volume : own;
  const muted = tv ? tv.volume === 0 : ownMuted;
  const set = (v: number) => {
    if (tv) return tv.set(v);
    setVolumeState(v);
    storeVolume(v);
  };
  const change = (d: number) => {
    const v = stepVolume(volume, d);
    set(v);
    if (muted && d > 0) setMuted(false);
    osd(`Volume ${Math.round(v * 100)} %`);
  };
  const toggleMute = () => {
    if (tv) {
      if (!muted) loud.current = volume;
      tv.set(muted ? loud.current : 0);
      return osd(muted ? `Sound on · ${Math.round(loud.current * 100)} %` : "Muted");
    }
    setMuted(!muted);
    osd(muted ? `Sound on · ${Math.round(volume * 100)} %` : "Muted");
  };
  // The mouse wheel over the player changes the volume (Ctrl + wheel stays the app's zoom).
  const wheelSteps = useRef(createWheelSteps()).current;
  const onWheel = (e: React.WheelEvent) => {
    if (e.ctrlKey) return;
    const t = e.target as HTMLElement;
    if (t.closest("input, select, textarea, .player-settings")) return;
    const steps = wheelSteps(e.deltaY, e.deltaMode);
    if (steps !== 0) change(steps * VOLUME_STEP);
  };
  /** From the slider: moving it also ends the mute. */
  const slide = (v: number) => {
    set(v);
    if (muted) setMuted(false);
  };
  return { volume, muted, own, ownMuted, change, toggleMute, slide, onWheel };
}
