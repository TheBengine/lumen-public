// The equalizer in the player settings: one line with ready-made settings; the bands show only for
// a setting of one's own.
import { useState } from "react";
import Slider, { signed } from "../../editor/Slider";
import { EQ_BANDS, EQ_MAX_DB, EQ_PRESETS, presetOf, type Eq } from "./equalizer";

const OWN = "own";
const noop = () => {};

export default function EqualizerSettings({ eq, onChange }: { eq: Eq; onChange(eq: Eq): void }) {
  const preset = presetOf(eq);
  const [own, setOwn] = useState(preset === null);
  const bands = own || preset === null;
  return (
    <>
      <label className="settings-field">
        <span>Equalizer</span>
        <select
          className="select"
          value={bands ? OWN : (preset ?? OWN)}
          onChange={(e) => {
            const picked = EQ_PRESETS.find((p) => p.name === e.target.value);
            // "My own" starts from what is heard now.
            setOwn(!picked);
            if (picked) onChange(picked.eq);
            e.currentTarget.blur();
          }}
        >
          {EQ_PRESETS.map((p) => (
            <option key={p.name} value={p.name}>
              {p.name}
            </option>
          ))}
          <option value={OWN}>My own…</option>
        </select>
      </label>
      {bands &&
        EQ_BANDS.map((b, i) => (
          <Slider
            key={b.hz}
            label={b.label}
            value={eq[i]}
            min={-EQ_MAX_DB}
            max={EQ_MAX_DB}
            step={1}
            format={(v) => `${signed(v)} dB`}
            onLive={(v) => onChange(eq.map((old, at) => (at === i ? v : old)))}
            onCommit={noop}
            resetTo={0}
            detent={1}
          />
        ))}
    </>
  );
}
