import type { ProbeChapter } from "../../lib/api";
import { formatDuration } from "../../grid/duration";
import { MutedIcon, PauseIcon, PlayIcon, SettingsIcon, VolumeIcon } from "../../topbar/icons";
import type { AB } from "./abRepeat";
import SeekBar from "./SeekBar";
import { VOLUME_STEP } from "./sound";

export const SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 2];

interface Choice {
  key: string;
  label: string;
}

interface Props {
  over: boolean;
  playing: boolean;
  onToggle(): void;
  time: number;
  duration: number;
  onSeek(t: number): void;
  chapters: ProbeChapter[];
  ab: AB;
  previewPath: string | null;
  volume: number;
  muted: boolean;
  onVolume(v: number): void;
  onMute(): void;
  subtitles: Choice[];
  subtitle: string;
  onSubtitle(key: string): void;
  tracks: Choice[];
  track: string;
  onTrack(key: string): void;
  /** The speeds in the menu. */
  speeds?: number[];
  speed: number;
  onSpeed(s: number): void;
  settingsOpen: boolean;
  onSettings(): void;
}

/**
 * The subtitles and sound track menus, one rule for both: a small visible name before the select
 * ("Subtitles", "Sound") and options that are the choices alone ("Off", "English (built-in)",
 * "Dansk · AAC stereo"). The select keeps its own accessible name, which holds the visible one.
 */
function TrackPick(p: { name: string; ariaLabel: string; value: string; onPick(key: string): void; choices: Choice[] }) {
  return (
    <label className="media-pick">
      <span className="media-pick-name">{p.name}</span>
      <select
        aria-label={p.ariaLabel}
        title={p.ariaLabel}
        value={p.value}
        onChange={(e) => {
          p.onPick(e.target.value);
          e.currentTarget.blur();
        }}
      >
        {p.choices.map((c) => (
          <option key={c.key} value={c.key}>
            {c.label}
          </option>
        ))}
      </select>
    </label>
  );
}

/** The player's bar: play, seek, time, mute and volume, subtitles, sound track, speed, settings. */
export default function PlayerControls(p: Props) {
  return (
    <div className={p.over ? "media-controls over" : "media-controls"} role="group" aria-label="Media controls">
      <button type="button" className="btn icon" aria-label={p.playing ? "Pause" : "Play"} onClick={p.onToggle}>
        {p.playing ? <PauseIcon /> : <PlayIcon />}
      </button>
      <SeekBar time={p.time} duration={p.duration} onSeek={p.onSeek} chapters={p.chapters} ab={p.ab} previewPath={p.previewPath} />
      <span className="media-time">
        {formatDuration(p.time)} / {formatDuration(p.duration) || "0:00"}
      </span>
      <button type="button" className="btn icon" aria-label="Mute (Ctrl+M)" aria-pressed={p.muted} onClick={p.onMute}>
        {p.muted ? <MutedIcon /> : <VolumeIcon />}
      </button>
      <input
        type="range"
        className="volume"
        aria-label="Volume"
        aria-valuetext={`${Math.round(p.volume * 100)} %`}
        min={0}
        max={1}
        step={VOLUME_STEP}
        value={p.volume}
        onChange={(e) => p.onVolume(Number(e.target.value))}
        onPointerUp={(e) => e.currentTarget.blur()}
      />
      {p.subtitles.length > 0 && (
        <TrackPick
          name="Subtitles"
          ariaLabel="Subtitles"
          value={p.subtitle}
          onPick={p.onSubtitle}
          choices={[{ key: "", label: "Off" }, ...p.subtitles]}
        />
      )}
      {p.tracks.length > 1 && <TrackPick name="Sound" ariaLabel="Sound track" value={p.track} onPick={p.onTrack} choices={p.tracks} />}
      <select
        aria-label="Playback speed"
        value={p.speed}
        onChange={(e) => {
          p.onSpeed(Number(e.target.value));
          e.currentTarget.blur();
        }}
      >
        {(p.speeds ?? SPEEDS).map((s) => (
          <option key={s} value={s}>
            {s}x
          </option>
        ))}
      </select>
      <button type="button" className="btn icon" aria-label="Player settings (P)" aria-pressed={p.settingsOpen} onClick={p.onSettings}>
        <SettingsIcon />
      </button>
    </div>
  );
}
