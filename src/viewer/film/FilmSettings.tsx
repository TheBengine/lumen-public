// What the film engine adds to the player settings (P): sound output, a second subtitle track,
// sharpness, turning and mirroring, and what the screen and the computer do.
import { useEffect, useRef, useState } from "react";
import Slider from "../../editor/Slider";
import type { AfterFilm } from "./filmApi";
import type { FilmPrefs } from "./filmPrefs";
import { nextQuarter, type Quarter } from "./place";
import { deviceOptions, type TrackOption } from "./tracks";

const noop = () => {};

function Pick<T extends string>(p: { label: string; value: T; choices: { value: T; label: string }[]; onPick(v: T): void }) {
  return (
    <label className="settings-field">
      <span>{p.label}</span>
      <select
        className="select"
        value={p.value}
        onChange={(e) => {
          p.onPick(e.target.value as T);
          e.currentTarget.blur();
        }}
      >
        {p.choices.map((c) => (
          <option key={c.value} value={c.value}>
            {c.label}
          </option>
        ))}
      </select>
    </label>
  );
}

function Tick(p: { label: string; checked: boolean; hint?: string; onChange(on: boolean): void }) {
  return (
    <>
      <label className="settings-check">
        <input type="checkbox" checked={p.checked} onChange={(e) => p.onChange(e.target.checked)} />
        {p.label}
      </label>
      {p.hint && <p className="settings-hint">{p.hint}</p>}
    </>
  );
}

/** Where the sound goes. `list` is asked once; `music`: sound files, which are never sent undecoded. */
export function SoundOutput({ list: ask, music = false, prefs, onPrefs }: { list(): Promise<{ name: string; description?: string }[]>; music?: boolean; prefs: FilmPrefs; onPrefs(change: Partial<FilmPrefs>): void }) {
  const asked = useRef(ask);
  const [devices, setDevices] = useState<{ value: string; label: string }[] | null>(null);
  useEffect(() => {
    let live = true;
    asked.current().then(
      (list) => live && setDevices(deviceOptions(list)),
      (e) => console.error("reading the sound devices failed", e),
    );
    return () => {
      live = false;
    };
  }, []);
  const known = devices ?? deviceOptions([]);
  // A device that is unplugged now stays in the list, so the choice is not lost.
  const choices = known.some((d) => d.value === prefs.device) ? known : [...known, { value: prefs.device, label: "Chosen device (not connected)" }];
  return (
    <>
      <Pick label="Plays on" value={prefs.device} choices={choices} onPick={(device) => onPrefs({ device })} />
      {!music && (
        <Tick
          label="Send Dolby and DTS to the receiver"
          checked={prefs.passthrough}
          hint="Atmos and DTS:X included. The receiver then sets the volume, and boost, night mode, voice boost and the equalizer are off."
          onChange={(passthrough) => onPrefs({ passthrough })}
        />
      )}
      <Tick
        label="Use the device alone"
        checked={prefs.exclusive}
        hint="The sound reaches the device unchanged. Other programs are silent meanwhile."
        onChange={(exclusive) => onPrefs({ exclusive })}
      />
    </>
  );
}

export function SecondSubtitles({ options, value, first, onPick }: { options: TrackOption[]; value: string; first: string; onPick(key: string): void }) {
  const others = options.filter((o) => o.key !== first);
  if (options.length < 2) return null;
  return (
    <Pick label="Second subtitles" value={value} choices={[{ value: "", label: "Off" }, ...others.map((o) => ({ value: o.key, label: o.label }))]} onPick={onPick} />
  );
}

export interface PictureExtras {
  /** 0 to 100. */
  sharpen: number;
  quarter: Quarter;
  mirror: boolean;
  /** Removes the comb stripes of interlaced video: by itself when the film says so, always, or never. */
  deinterlace: "auto" | "yes" | "no";
}
export const NO_EXTRAS: PictureExtras = { sharpen: 0, quarter: 0, mirror: false, deinterlace: "auto" };

export function PictureTools({ value, onChange }: { value: PictureExtras; onChange(change: Partial<PictureExtras>): void }) {
  return (
    <>
      <Slider label="Sharpness" value={value.sharpen} min={0} max={100} step={5} format={(v) => `${v} %`} onLive={(sharpen) => onChange({ sharpen })} onCommit={noop} resetTo={0} />
      <div className="settings-row">
        <span>Turn (R){value.quarter ? ` · ${value.quarter}°` : ""}</span>
        <span className="settings-buttons">
          <button type="button" className="btn" title="Shift+R" onClick={() => onChange({ quarter: nextQuarter(value.quarter, -1) })}>
            Left
          </button>
          <button type="button" className="btn" title="R" onClick={() => onChange({ quarter: nextQuarter(value.quarter, 1) })}>
            Right
          </button>
        </span>
      </div>
      <Tick label="Mirror" checked={value.mirror} onChange={(mirror) => onChange({ mirror })} />
      <Pick
        label="Remove comb stripes"
        value={value.deinterlace}
        choices={[
          { value: "auto", label: "When needed" },
          { value: "yes", label: "Always" },
          { value: "no", label: "Never" },
        ]}
        onPick={(deinterlace) => onChange({ deinterlace })}
      />
    </>
  );
}

export function ScreenAndAfter({ prefs, onPrefs, after, onAfter }: { prefs: FilmPrefs; onPrefs(change: Partial<FilmPrefs>): void; after: AfterFilm; onAfter(a: AfterFilm): void }) {
  return (
    <div className="settings-section">
      <h3>Film</h3>
      <Tick
        label="Match the screen to the film"
        checked={prefs.matchRate}
        hint="In fullscreen the screen changes to a refresh rate that suits the film, for even motion. It may go black for a moment."
        onChange={(matchRate) => onPrefs({ matchRate })}
      />
      <Pick
        label="When the film ends"
        value={after}
        choices={[
          { value: "nothing", label: "Do nothing" },
          { value: "sleep", label: "Put the computer to sleep" },
          { value: "shutDown", label: "Shut the computer down" },
        ]}
        onPick={onAfter}
      />
      {after !== "nothing" && <p className="settings-hint">Lumen counts down first, with a Cancel button. Forgotten when Lumen closes.</p>}
    </div>
  );
}
