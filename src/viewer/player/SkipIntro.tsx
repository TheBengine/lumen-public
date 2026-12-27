import { useEffect, useState } from "react";
import { cancelIntro, findIntro, type Intro } from "./introApi";

/** Shorter videos are clips, not episodes. */
const EPISODE_MIN_S = 300;
/** The film gets the disk to itself while it starts. */
const WAIT_MS = 1500;

interface Props {
  path: string;
  time: number;
  duration: number;
  onSkip(to: number): void;
}

/** "Skip intro", shown only while the intro plays. Rust says where it is (when the setting is on). */
export default function SkipIntro({ path, time, duration, onSkip }: Props) {
  const [intro, setIntro] = useState<Intro | null>(null);
  const episode = duration >= EPISODE_MIN_S;
  useEffect(() => {
    if (!episode) return;
    let live = true;
    let asked = false;
    const id = window.setTimeout(() => {
      asked = true;
      findIntro(path).then(
        (i) => live && setIntro(i),
        (e) => console.error("find_intro failed", path, e),
      );
    }, WAIT_MS);
    return () => {
      live = false;
      window.clearTimeout(id);
      setIntro(null);
      if (asked) cancelIntro().catch((e) => console.error("cancel_intro failed", e));
    };
  }, [path, episode]);
  if (!intro || time < intro.start || time > intro.end - 1) return null;
  return (
    <button type="button" className="btn skip-intro" onClick={() => onSkip(intro.end)}>
      Skip intro
    </button>
  );
}
