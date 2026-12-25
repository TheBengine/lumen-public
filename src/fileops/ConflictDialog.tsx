import { useEffect, useRef, useState } from "react";
import { folderName, type Conflict, type ConflictChoice, type Resolution } from "./batch";
import { compareConflict, compareRows, compareSummary, conflictWording, type Comparison } from "./conflictCompare";
import Dialog from "./Dialog";
import "./fileops.css";

interface Props {
  conflict: Conflict;
  /** Conflicts after this one. */
  remaining: number;
  target: string;
  /** This item is a folder (Replace merges it into the existing folder). */
  folder?: boolean;
  onChoose(choice: ConflictChoice): void;
}

/**
 * "A file named … already exists": both files side by side (picture size, size, date, identical),
 * then Keep both / Skip / Replace, optionally for the remaining ones, or a rule for this and the
 * remaining ones (skip identical, replace if newer or larger; Rust applies it per file). For a
 * folder, Replace is Merge. Esc skips them all.
 */
export default function ConflictDialog({ conflict, remaining, target, folder = false, onChoose }: Props) {
  const [forAll, setForAll] = useState(false);
  const [cmp, setCmp] = useState<{ for: string; c: Comparison | null } | null>(null);
  const keepBoth = useRef<HTMLButtonElement>(null);
  const choose = (policy: Resolution) => onChoose({ policy, forAll: remaining > 0 && forAll });
  const rule = (policy: Resolution) => onChoose({ policy, forAll: true });
  // One dialog for every question of a batch (a remount per conflict would hand focus back to a
  // button that is gone): each new question starts on Keep both again.
  useEffect(() => keepBoth.current?.focus({ preventScroll: true }), [conflict.from]);
  useEffect(() => {
    let live = true;
    compareConflict(conflict.from, conflict.existing).then(
      (c) => live && setCmp({ for: conflict.from, c }),
      (e) => {
        // The question works without the comparison.
        console.error("compare_conflict failed", e);
        if (live) setCmp({ for: conflict.from, c: null });
      },
    );
    return () => {
      live = false;
    };
  }, [conflict.from, conflict.existing]);

  const c = cmp?.for === conflict.from ? cmp.c : undefined;
  const rows = c ? compareRows(c) : [];
  const summary = c ? compareSummary(c) : null;
  const words = conflictWording(folderName(conflict.existing), folder, c);
  return (
    <Dialog
      title={words.title}
      className="conflict-dialog"
      initialFocus={keepBoth}
      onEscape={() => onChoose({ policy: "skip", forAll: true })}
    >
      <p className="dialog-text">
        in <span title={target}>{folderName(target)}</span>
        {words.after}
      </p>
      {c === undefined ? (
        <p className="dialog-text conflict-wait" aria-live="polite">
          Comparing the two files…
        </p>
      ) : (
        rows.length > 0 && (
          <table className="conflict-compare">
            <thead>
              <tr>
                <td />
                <th scope="col">Existing</th>
                <th scope="col">This one</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((r) => (
                <tr key={r.label}>
                  <th scope="row">{r.label}</th>
                  <td className={r.more === "incoming" ? "weaker" : undefined}>{r.existing}</td>
                  <td className={r.more === "existing" ? "weaker" : undefined}>{r.incoming}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )
      )}
      {summary && <p className="dialog-text conflict-summary">{summary}</p>}
      {remaining > 0 && (
        <label className="dialog-check">
          <input type="checkbox" checked={forAll} onChange={(e) => setForAll(e.target.checked)} />
          Do this for the remaining {remaining}
        </label>
      )}
      <div className="dialog-actions">
        <button ref={keepBoth} type="button" className="btn" onClick={() => choose("keepBoth")}>
          Keep both
        </button>
        <button type="button" className="btn" onClick={() => choose("skip")}>
          Skip
        </button>
        {words.replace && (
          <button type="button" className="btn danger" onClick={() => choose("replace")}>
            {words.replace}
          </button>
        )}
      </div>
      {remaining > 0 && (
        <div className="conflict-rules" role="group" aria-label={`For this file and the remaining ${remaining}`}>
          <span className="dialog-text">This and the remaining {remaining}:</span>
          <button type="button" className="btn" title="Identical files are skipped, the others kept as numbered copies" onClick={() => rule("skipIdentical")}>
            Skip identical
          </button>
          <button type="button" className="btn" title="Newer files replace older ones; the rest are skipped" onClick={() => rule("replaceIfNewer")}>
            Replace if newer
          </button>
          <button type="button" className="btn" title="Larger files replace smaller ones; the rest are skipped" onClick={() => rule("replaceIfLarger")}>
            Replace if larger
          </button>
        </div>
      )}
    </Dialog>
  );
}
