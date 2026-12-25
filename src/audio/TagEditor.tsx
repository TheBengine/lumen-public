import { useState } from "react";
import { errorText } from "../app/messages";
import { writeAudioTags } from "../lib/api";
import type { AudioTags, Entry, TagPatch } from "../lib/types";
import { holdSound } from "../viewer/player/soundHold";
import { draftOf, fieldProblem, isEmptyPatch, patchOf, TAG_FIELDS, type TagDraft, type TagField } from "./tagForm";

interface Props {
  entry: Entry;
  tags: AudioTags | null;
  /** The file's tags changed (read them again). */
  onSaved(): void;
}

const label = (key: TagField) => {
  if (key === "trackTotal") return "Track total";
  if (key === "discTotal") return "Disc total";
  return TAG_FIELDS.find((f) => f.key === key)?.label ?? key;
};

/** Edit tags of the shown sound in place, with Undo for the last save. WMA can't be written. */
export default function TagEditor({ entry, tags, onSaved }: Props) {
  const [draft, setDraft] = useState<TagDraft | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; error: boolean } | null>(null);
  const [undo, setUndo] = useState<TagPatch | null>(null);
  if (["wma", "asf"].includes(entry.ext.toLowerCase())) return null;

  const before = draftOf(tags);
  const problems = draft ? TAG_FIELDS.map((f) => fieldProblem(f.key, draft[f.key])).filter((p): p is string => !!p) : [];
  const patch = draft ? patchOf(before, draft) : {};

  const write = (p: TagPatch, after: (undo: TagPatch | null) => void) => {
    setBusy(true);
    // The player stops reading the file while it is rewritten, then goes on from the same moment.
    const release = holdSound(entry.path);
    writeAudioTags([entry.path], p).then(
      ([r]) => {
        release(r?.modifiedMs ?? undefined);
        setBusy(false);
        if (r?.error) {
          setNote({ text: r.error, error: true });
          return;
        }
        after(r?.undo ?? null);
        onSaved();
      },
      (e) => {
        release();
        setBusy(false);
        console.error("write_audio_tags failed", entry.path, e);
        setNote({ text: errorText(e, "save the tags"), error: true });
      },
    );
  };
  const save = () => {
    if (!draft || problems.length > 0 || busy) return;
    if (isEmptyPatch(patch)) return setDraft(null);
    write(patch, (u) => {
      setDraft(null);
      setUndo(u);
      setNote({ text: "Tags saved.", error: false });
    });
  };
  const takeBack = () => {
    if (!undo || busy) return;
    write(undo, () => {
      setUndo(null);
      setNote({ text: "Tags put back.", error: false });
    });
  };

  if (!draft) {
    return (
      <div className="tag-actions">
        <button type="button" className="btn" onClick={() => (setDraft(before), setNote(null))}>
          Edit tags
        </button>
        {undo && (
          <button type="button" className="btn" disabled={busy} onClick={takeBack}>
            Undo
          </button>
        )}
        {note && (
          <span className={note.error ? "error" : "info-muted"} role="status">
            {note.text}
          </span>
        )}
      </div>
    );
  }

  const input = (key: TagField, numeric = false) => (
    <input
      className="field"
      aria-label={label(key)}
      inputMode={numeric ? "numeric" : undefined}
      value={draft[key]}
      disabled={busy}
      aria-invalid={fieldProblem(key, draft[key]) ? true : undefined}
      onChange={(e) => setDraft({ ...draft, [key]: e.target.value })}
    />
  );
  return (
    <form
      className="tag-form"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
      onKeyDown={(e) => {
        // Esc leaves the form, not the viewer.
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          setDraft(null);
        }
      }}
    >
      {TAG_FIELDS.filter((f) => f.wide && f.key !== "genre" && f.key !== "composer" && f.key !== "comment").map((f) => (
        <label key={f.key} className="tag-row">
          <span>{f.label}</span>
          {input(f.key)}
        </label>
      ))}
      <div className="tag-row">
        <span>Track</span>
        <span className="tag-pair">
          {input("track", true)}
          <span>of</span>
          {input("trackTotal", true)}
        </span>
      </div>
      <div className="tag-row">
        <span>Disc</span>
        <span className="tag-pair">
          {input("disc", true)}
          <span>of</span>
          {input("discTotal", true)}
        </span>
      </div>
      <label className="tag-row">
        <span>Year</span>
        {input("year", true)}
      </label>
      {(["genre", "composer", "comment"] as const).map((key) => (
        <label key={key} className="tag-row">
          <span>{label(key)}</span>
          {input(key)}
        </label>
      ))}
      {problems.length > 0 && (
        <p className="error" role="alert">
          {problems[0]}.
        </p>
      )}
      {note?.error && (
        <p className="error" role="alert">
          {note.text}
        </p>
      )}
      <div className="tag-actions">
        <button type="submit" className="btn" disabled={busy || problems.length > 0}>
          {busy ? "Saving…" : "Save tags"}
        </button>
        <button type="button" className="btn" disabled={busy} onClick={() => setDraft(null)}>
          Cancel
        </button>
      </div>
    </form>
  );
}
