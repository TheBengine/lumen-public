// What the player's keys do, the same in the webview player and the film player: jumps, volume,
// speed, A-B repeat, chapters, frame steps, and the dialogs they open.
import { useEffect, useRef, useState } from "react";
import { saveContactSheet, type ProbeChapter } from "../../lib/api";
import { errorText } from "../../app/messages";
import type { PlayerAction } from "../keys";
import { loopTarget, NO_AB, setA, setB, type AB } from "./abRepeat";
import { chapterIndexAt, chapterLabel, nextChapterStart, prevChapterStart } from "./chapters";
import type { MediaLike } from "./mediaLike";
import { VOLUME_STEP } from "./sound";
import { jumpLabel, positionLabel } from "./time";
import type { useVolume } from "./useVolume";

interface Args {
  media(): MediaLike | null;
  /** Where playback is heading (a seek under way counts as done). */
  now(): number;
  seekTo(t: number): void;
  osd(text: string): void;
  isVideo: boolean;
  /** The settings panel is open from the start. */
  settingsStart?: boolean;
  chapters: ProbeChapter[];
  /** The speeds offered, slowest first; 1 is one of them. */
  speeds: number[];
  speed: number;
  setSpeed(s: number): void;
  stepFrame(dir: 1 | -1): void;
  changeSubDelay(stepMs: number): void;
  cycleAspect(): void;
  /** R and Shift + R, where the player can turn the picture. */
  rotate?(dir: 1 | -1): void;
  /** The settings panel opened or closed. */
  onLayoutChange?(): void;
  volume: ReturnType<typeof useVolume>;
}

export function usePlayerActions(p: Args) {
  const [ab, setAb] = useState<AB>(NO_AB);
  const [settingsOpen, setSettingsOpen] = useState(p.settingsStart ?? false);
  const [goToOpen, setGoToOpen] = useState(false);
  const layoutChanged = useRef(p.onLayoutChange);
  layoutChanged.current = p.onLayoutChange;
  const settingsShown = useRef(settingsOpen);
  useEffect(() => {
    if (settingsShown.current === settingsOpen) return;
    settingsShown.current = settingsOpen;
    layoutChanged.current?.();
  }, [settingsOpen]);

  const { osd, seekTo } = p;
  const seekBy = (s: number) => {
    const d = p.media()?.duration ?? NaN;
    const to = Math.max(0, Math.min(Number.isFinite(d) ? d : Infinity, p.now() + s));
    seekTo(to);
    osd(`${jumpLabel(s)} · ${positionLabel(to)}`);
  };
  const changeSpeed = (s: number) => {
    p.setSpeed(s);
    osd(`Speed ${s}×`);
  };
  const stepSpeed = (dir: 1 | -1) => {
    const at = p.speeds.indexOf(p.speed);
    const from = at < 0 ? p.speeds.indexOf(1) : at;
    changeSpeed(p.speeds[Math.max(0, Math.min(p.speeds.length - 1, from + dir))]);
  };
  const act = (action: PlayerAction) => {
    if (!p.media()) return;
    const now = p.now();
    switch (action) {
      case "framePrev":
      case "frameNext":
        if (p.isVideo) p.stepFrame(action === "frameNext" ? 1 : -1);
        return;
      case "seekBack":
        return seekBy(-5);
      case "seekForward":
        return seekBy(5);
      case "seekBackLong":
        return seekBy(-30);
      case "seekForwardLong":
        return seekBy(30);
      case "volumeUp":
        return p.volume.change(VOLUME_STEP);
      case "volumeDown":
        return p.volume.change(-VOLUME_STEP);
      case "mute":
        return p.volume.toggleMute();
      case "slower":
        return stepSpeed(-1);
      case "faster":
        return stepSpeed(1);
      case "speedReset":
        return changeSpeed(1);
      case "restart":
        seekTo(0);
        osd("0:00");
        return;
      case "goTo":
        setGoToOpen(true);
        return;
      case "abA": {
        const next = setA(ab, now);
        setAb(next);
        osd(next.b !== null ? `A-B repeat ${positionLabel(now)} – ${positionLabel(next.b)}` : `A: ${positionLabel(now)}`);
        return;
      }
      case "abB": {
        const next = setB(ab, now);
        if (next === ab) return osd("B must come after A");
        setAb(next);
        osd(`A-B repeat ${positionLabel(next.a ?? 0)} – ${positionLabel(now)}`);
        return;
      }
      case "abClear":
        setAb(NO_AB);
        osd("A-B repeat off");
        return;
      case "subDelayDown":
      case "subDelayUp":
        // Ctrl + F1 / F2. Also with no track on: the OSD says so, the delay waits for the next track.
        if (p.isVideo) p.changeSubDelay(action === "subDelayUp" ? 100 : -100);
        return;
      case "aspect":
        if (p.isVideo) p.cycleAspect();
        return;
      case "rotate":
      case "rotateBack":
        p.rotate?.(action === "rotate" ? 1 : -1);
        return;
      case "settings":
        setSettingsOpen((o) => !o);
    }
  };
  /** Page Down / Up within the chapters; false when there is no chapter that way. */
  const chapter = (dir: 1 | -1) => {
    if (p.chapters.length === 0) return false;
    const to = dir > 0 ? nextChapterStart(p.chapters, p.now()) : prevChapterStart(p.chapters, p.now());
    if (to === null) return false;
    seekTo(to);
    osd(chapterLabel(p.chapters, chapterIndexAt(p.chapters, to)));
    return true;
  };
  const contactSheet = (path: string) => {
    osd("Making the contact sheet…");
    saveContactSheet(path).then(
      () => osd("Saved the contact sheet to Screenshots"),
      (e) => {
        console.error("save_contact_sheet failed", path, e);
        osd(errorText(e, "make the contact sheet"));
      },
    );
  };
  return {
    contactSheet,
    ab,
    /** Where to jump at time `t` when the A-B part has ended; null otherwise. */
    loopBack: (t: number) => loopTarget(ab, t),
    seekBy,
    changeSpeed,
    act,
    chapter,
    settingsOpen,
    setSettingsOpen,
    goToOpen,
    setGoToOpen,
    /** Esc: closes the settings panel; false when it was not open. */
    escape: () => {
      if (!settingsOpen) return false;
      setSettingsOpen(false);
      return true;
    },
  };
}
