// Films and episodes left partway, on the start screen: the frame each was left at, how far it got,
// and one click to go on from there.
import { useEffect, useRef, useState } from "react";
import { errorText } from "../app/messages";
import { frameUrl } from "../lib/mediaUrl";
import { continueWatching, forgetPosition, type ContinueItem } from "../lib/shellApi";
import type { LaunchTarget } from "../lib/types";
import { CloseIcon, FilmIcon } from "../topbar/icons";
import { timeLeft } from "./timeLeft";

function Card({ item, onOpen, onForget }: { item: ContinueItem; onOpen(): void; onForget(): void }) {
  const [noFrame, setNoFrame] = useState(false);
  const left = timeLeft(item.position, item.duration);
  return (
    <li className="continue-card">
      <button type="button" className="continue-open" title={item.path} aria-label={`Continue ${item.name}, ${left}`} onClick={onOpen}>
        <span className="continue-art">
          {noFrame ? <FilmIcon /> : <img src={frameUrl(item.path, Math.floor(item.position))} alt="" draggable={false} onError={() => setNoFrame(true)} />}
          <span className="continue-progress">
            <span style={{ width: `${Math.min(100, (item.position / item.duration) * 100)}%` }} />
          </span>
        </span>
        <span className="continue-name">{item.name}</span>
        <span className="continue-left">{left}</span>
      </button>
      <button type="button" className="btn icon continue-forget" aria-label={`Remove ${item.name} from Continue watching`} title="Remove (starts from the beginning next time)" onClick={onForget}>
        <CloseIcon />
      </button>
    </li>
  );
}

interface Props {
  onLaunch(target: LaunchTarget): void;
  onMessage(text: string, error?: boolean): void;
}

export default function ContinueWatching({ onLaunch, onMessage }: Props) {
  const [items, setItems] = useState<ContinueItem[]>([]);
  const live = useRef(true);
  const load = () =>
    continueWatching().then(
      (list) => live.current && setItems(list),
      (e) => console.error("continue_watching failed", e),
    );
  useEffect(() => {
    live.current = true;
    void load();
    return () => {
      live.current = false;
    };
  }, []);

  // The removed card had the focus: the card that takes its place gets it.
  const listRef = useRef<HTMLUListElement>(null);
  const removed = useRef<number | null>(null);
  useEffect(() => {
    const index = removed.current;
    if (index === null) return;
    removed.current = null;
    const buttons = [...(listRef.current?.querySelectorAll<HTMLButtonElement>("button.continue-forget") ?? [])];
    (buttons[Math.min(index, buttons.length - 1)] ?? document.querySelector<HTMLButtonElement>("button.start-open"))?.focus();
  }, [items]);

  const forget = (path: string) => {
    removed.current = items.findIndex((i) => i.path === path);
    setItems((list) => list.filter((i) => i.path !== path));
    forgetPosition(path)
      .catch((e) => {
        console.error("forget_position failed", path, e);
        onMessage(errorText(e, "remove the film from the list"), true);
      })
      // An older film takes the free place; after a failure the card comes back.
      .then(load);
  };

  if (items.length === 0) return null;
  return (
    <section className="start-section" aria-labelledby="continue-h">
      <h2 id="continue-h">Continue watching</h2>
      <ul ref={listRef} className="continue-list">
        {items.map((i) => (
          <Card key={i.path} item={i} onOpen={() => onLaunch({ type: "file", folder: i.folder, file: i.path })} onForget={() => forget(i.path)} />
        ))}
      </ul>
    </section>
  );
}
