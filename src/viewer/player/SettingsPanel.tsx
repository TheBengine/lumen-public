import Slider, { signed } from "../../editor/Slider";
import { CloseIcon } from "../../topbar/icons";
import { delayLabel, SUB_SIZES, type SubSize } from "./cues";
import { ASPECTS, ZOOM_MAX, ZOOM_MIN, type Adjust, type AspectMode } from "./picture";
import { BOOST_MAX, DELAY_MAX_MS, DELAY_MIN_MS, type SoundSettings } from "./sound";

const noop = () => {};

interface Props {
  isVideo: boolean;
  sound: SoundSettings;
  onSound(change: Partial<SoundSettings>): void;
  /** A separate sound file plays (its delay may be negative). */
  sidecar: boolean;
  subtitles: { on: boolean; size: SubSize; setSize(s: SubSize): void; delayMs: number; changeDelay(stepMs: number | null): void };
  picture: {
    mode: AspectMode;
    setMode(m: AspectMode): void;
    zoom: number;
    setZoom(z: number): void;
    adjust: Adjust;
    setAdjust(a: Adjust): void;
    reset(): void;
  };
  alwaysOnTop: boolean;
  onAlwaysOnTop(on: boolean): void;
  onClose(): void;
}

/** Player settings (P): sound, subtitles, picture and the window. */
export default function SettingsPanel({ isVideo, sound, onSound, sidecar, subtitles, picture, alwaysOnTop, onAlwaysOnTop, onClose }: Props) {
  const adj = picture.adjust;
  return (
    <section className="player-settings" aria-label="Player settings">
      <div className="info-head">
        <h2>Settings</h2>
        <button type="button" className="btn icon" aria-label="Close settings (P)" onClick={onClose}>
          <CloseIcon />
        </button>
      </div>

      <div className="settings-section">
        <h3>Sound</h3>
        <Slider
          label="Volume boost"
          value={Math.round(sound.boost * 100)}
          min={100}
          max={BOOST_MAX * 100}
          step={10}
          format={(v) => `${v} %`}
          onLive={(v) => onSound({ boost: v / 100 })}
          onCommit={noop}
          resetTo={100}
        />
        <label className="settings-check">
          <input type="checkbox" checked={sound.night} onChange={(e) => onSound({ night: e.target.checked })} />
          Night mode
        </label>
        <p className="settings-hint">Evens out loud and quiet parts. Mixes the sound to stereo: the compressor handles two channels.</p>
        <label className="settings-check">
          <input type="checkbox" checked={sound.voice} onChange={(e) => onSound({ voice: e.target.checked })} />
          Voice boost
        </label>
        <p className="settings-hint">Lifts dialogue (+6 dB around 2.5 kHz); all channels are kept.</p>
        {isVideo && (
          <>
            <Slider
              label="Audio delay"
              value={sidecar ? sound.delayMs : Math.max(0, sound.delayMs)}
              min={sidecar ? DELAY_MIN_MS : 0}
              max={DELAY_MAX_MS}
              step={10}
              format={(v) => delayLabel(v)}
              onLive={(v) => onSound({ delayMs: v })}
              onCommit={noop}
              resetTo={0}
            />
            {!sidecar && <p className="settings-hint">This sound can only be delayed. Sound earlier than the picture needs a track Lumen prepares with FFmpeg.</p>}
          </>
        )}
      </div>

      {isVideo && (
        <div className="settings-section">
          <h3>Subtitles</h3>
          <div className="settings-chips" role="group" aria-label="Subtitle size">
            {SUB_SIZES.map((s) => (
              <button key={s.value} type="button" className="chip" aria-pressed={subtitles.size === s.value} onClick={() => subtitles.setSize(s.value)}>
                {s.label}
              </button>
            ))}
          </div>
          <div className="settings-row">
            <span>Delay {delayLabel(subtitles.delayMs)}</span>
            <span className="settings-buttons">
              <button type="button" className="btn" title="Ctrl+F1" onClick={() => subtitles.changeDelay(-100)}>
                −100 ms
              </button>
              <button type="button" className="btn" title="Ctrl+F2" onClick={() => subtitles.changeDelay(100)}>
                +100 ms
              </button>
              <button type="button" className="btn" disabled={subtitles.delayMs === 0} onClick={() => subtitles.changeDelay(null)}>
                Reset
              </button>
            </span>
          </div>
          <p className="settings-hint">
            {subtitles.on ? "Ctrl+F1 / Ctrl+F2 while playing." : "Ctrl+F1 / Ctrl+F2 while playing. No subtitles shown: the delay applies to the track you turn on."}
          </p>
        </div>
      )}

      {isVideo && (
        <div className="settings-section">
          <h3>Picture</h3>
          <label className="settings-field">
            <span>Aspect (A)</span>
            <select
              className="select"
              value={picture.mode}
              onChange={(e) => {
                picture.setMode(e.target.value as AspectMode);
                e.currentTarget.blur();
              }}
            >
              {ASPECTS.map((a) => (
                <option key={a.mode} value={a.mode}>
                  {a.label}
                </option>
              ))}
            </select>
          </label>
          <Slider
            label="Zoom"
            value={Math.round(picture.zoom * 100)}
            min={ZOOM_MIN * 100}
            max={ZOOM_MAX * 100}
            step={25}
            format={(v) => `${v} %`}
            onLive={(v) => picture.setZoom(v / 100)}
            onCommit={noop}
            resetTo={100}
          />
          <Slider label="Brightness" value={adj.brightness} min={-100} max={100} step={1} format={signed} onLive={(v) => picture.setAdjust({ ...adj, brightness: v })} onCommit={noop} resetTo={0} />
          <Slider label="Contrast" value={adj.contrast} min={-100} max={100} step={1} format={signed} onLive={(v) => picture.setAdjust({ ...adj, contrast: v })} onCommit={noop} resetTo={0} />
          <Slider label="Saturation" value={adj.saturation} min={-100} max={100} step={1} format={signed} onLive={(v) => picture.setAdjust({ ...adj, saturation: v })} onCommit={noop} resetTo={0} />
          <p className="settings-hint">Drag the picture to move it when it is larger than the window.</p>
          <button type="button" className="btn settings-reset" onClick={picture.reset}>
            Reset picture
          </button>
        </div>
      )}

      <div className="settings-section">
        <h3>Window</h3>
        <label className="settings-check">
          <input type="checkbox" checked={alwaysOnTop} onChange={(e) => onAlwaysOnTop(e.target.checked)} />
          Always on top
        </label>
      </div>
    </section>
  );
}
