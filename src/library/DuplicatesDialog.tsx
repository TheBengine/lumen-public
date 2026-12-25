import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";
import { errorText } from "../app/messages";
import Dialog from "../fileops/Dialog";
import { thumbStore } from "../grid/thumbStore";
import { cancelDuplicates, findDuplicates, getMeta, requestThumbs, type DupReport } from "../lib/api";
import type { FileMeta, FileResult } from "../lib/types";
import { isProtected, KEEP_RULES, tickedFor, type KeepRule } from "./dupRules";
import { thumbUrl } from "../lib/mediaUrl";
import { bytesText } from "../viewer/photoInfo";
import "../fileops/fileops.css";

interface Props {
  /** The open folder. */
  folder: string;
  onClose(): void;
  onMessage(text: string, error?: boolean): void;
  /**
   * Removes the files through the app's Delete flow: the Recycle Bin (Ctrl+Z restores), or a
   * permanent delete after a question on drives without one. Null: cancelled or failed.
   */
  onRemove(paths: string[]): Promise<FileResult[] | null>;
  /** Files were removed (the folder view refreshes). */
  onRecycled(): void;
}

/** Groups where every copy is ticked: removing them would leave no copy at all. */
export function wholeGroupsTicked(groups: { files: { path: string }[] }[], remove: ReadonlySet<string>): number {
  return groups.filter((g) => g.files.length > 0 && g.files.every((f) => remove.has(f.path))).length;
}

function Thumb({ path }: { path: string }) {
  const ready = useSyncExternalStore(thumbStore.subscribe, () => thumbStore.get(path).ready);
  return ready > 0 ? <img src={thumbUrl(path, ready)} alt="" draggable={false} /> : <span className="dup-thumb-wait" />;
}

const relative = (folder: string, root: string) => {
  const r = folder.slice(root.length).replace(/^[\\/]+/, "");
  return r === "" ? "This folder" : r;
};

/**
 * Duplicate photos in the open folder (and its subfolders): exact copies and look-alikes, found in
 * Rust. Every copy but the one the Keep rule picks (best quality: most pixels, then largest) is
 * ticked for the Recycle Bin; a rated or tagged copy is never ticked by the rule.
 */
export default function DuplicatesDialog({ folder, onClose, onMessage, onRemove, onRecycled }: Props) {
  const [recursive, setRecursive] = useState(true);
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [report, setReport] = useState<DupReport | null>(null);
  const [remove, setRemove] = useState<Set<string>>(new Set());
  const [recycling, setRecycling] = useState(false);
  const [rule, setRule] = useState<KeepRule>("best");
  const [meta, setMeta] = useState<ReadonlyMap<string, FileMeta>>(new Map());

  const search = (sub: boolean) => {
    setRunning(true);
    setReport(null);
    setProgress(null);
    let unlisten: (() => void) | undefined;
    listen<{ done: number; total: number }>("duplicates-progress", (e) => setProgress(e.payload))
      .then((u) => {
        unlisten = u;
        return findDuplicates(folder, sub);
      })
      .then(
        async (r) => {
          const all = r.groups.flatMap((g) => g.files.map((f) => f.path));
          if (all.length > 0) requestThumbs(all).catch((e) => console.error("request_thumbs failed", e));
          // Ratings and tags protect a copy; without them the rule still works.
          let m: ReadonlyMap<string, FileMeta> = new Map();
          if (all.length > 0) {
            try {
              m = new Map(Object.entries(await getMeta(all)));
            } catch (e) {
              console.error("get_meta for duplicates failed", e);
            }
          }
          setMeta(m);
          setReport(r);
          setRemove(tickedFor(r.groups, rule, m));
        },
        (e) => {
          const cancelled = e && typeof e === "object" && (e as { message?: string }).message === "cancelled";
          if (!cancelled) {
            console.error("find_duplicates failed", e);
            onMessage(errorText(e, "search for duplicates"), true);
          }
        },
      )
      .finally(() => {
        unlisten?.();
        setRunning(false);
      });
  };
  useEffect(() => {
    search(true);
    return () => {
      cancelDuplicates().catch((e) => console.error("cancel_duplicates failed", e));
    };
    // Searches once on open; later searches come from the button.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const files = useMemo(() => report?.groups.flatMap((g) => g.files) ?? [], [report]);
  const chosen = files.filter((f) => remove.has(f.path));
  const freed = chosen.reduce((n, f) => n + f.bytes, 0);
  const toggle = (path: string) =>
    setRemove((s) => {
      const next = new Set(s);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });

  const recycle = () => {
    if (chosen.length === 0) return;
    setRecycling(true);
    onRemove(chosen.map((f) => f.path))
      .then(
        (results) => {
          // Cancelled, or failed (the app said why).
          if (results === null) return;
          const done = new Set(results.filter((r) => r.status === "recycled" || r.status === "done").map((r) => r.from));
          setReport((r) =>
            r
              ? { ...r, groups: r.groups.map((g) => ({ ...g, files: g.files.filter((f) => !done.has(f.path)) })).filter((g) => g.files.length > 1) }
              : r,
          );
          setRemove((s) => new Set([...s].filter((p) => !done.has(p))));
          onRecycled();
        },
        (e) => {
          console.error("removing duplicates failed", e);
          onMessage(errorText(e, "remove the files"), true);
        },
      )
      .finally(() => setRecycling(false));
  };

  const groups = report?.groups ?? [];
  const wholeGroups = wholeGroupsTicked(groups, remove);
  return (
    <Dialog title="Find duplicates" onEscape={onClose} className="duplicates">
      <div className="dup-bar">
        <label className="dup-keep">
          Keep
          <select
            value={rule}
            disabled={running}
            onChange={(e) => {
              const next = e.target.value as KeepRule;
              setRule(next);
              if (report) setRemove(tickedFor(report.groups, next, meta));
            }}
          >
            {KEEP_RULES.map((k) => (
              <option key={k.value} value={k.value}>
                {k.label}
              </option>
            ))}
          </select>
        </label>
        <label className="dialog-check">
          <input
            type="checkbox"
            checked={recursive}
            disabled={running}
            onChange={(e) => {
              setRecursive(e.target.checked);
              search(e.target.checked);
            }}
          />
          Include subfolders
        </label>
        {running ? (
          <>
            <span className="dup-status" role="status">
              {progress ? `Checking ${progress.done} of ${progress.total} photos…` : "Looking for photos…"}
            </span>
            <button type="button" className="btn" onClick={() => cancelDuplicates().catch((e) => console.error("cancel failed", e))}>
              Cancel
            </button>
          </>
        ) : (
          report && (
            <span className="dup-status" role="status">
              {groups.length === 0
                ? `No duplicates among ${report.scanned} photos.`
                : `${groups.length} ${groups.length === 1 ? "group" : "groups"} among ${report.scanned} photos`}
              {report.capped ? " (only the first 40 000 were checked)" : ""}
              {report.online > 0 ? ` ${report.online} online-only ${report.online === 1 ? "photo was" : "photos were"} left out.` : ""}
            </span>
          )
        )}
      </div>

      {groups.length > 0 && (
        <div className="dup-groups">
          {groups.map((g) => (
            <section key={g.files[0].path} className="dup-group" aria-label={g.exact ? "Identical copies" : "Look-alikes"}>
              <h3>{g.exact ? "Identical copies" : "Look-alikes"}</h3>
              <div className="dup-files">
                {g.files.map((f, i) => {
                  const out = remove.has(f.path);
                  return (
                    <label key={f.path} className={out ? "dup-file out" : "dup-file"} title={f.path}>
                      <span className="dup-thumb">
                        <Thumb path={f.path} />
                        {i === 0 && <span className="dup-best">Best</span>}
                      </span>
                      <span className="dup-check">
                        <input type="checkbox" checked={out} onChange={() => toggle(f.path)} />
                        {out ? "Remove" : "Keep"}
                      </span>
                      <span className="dup-name">{f.name}</span>
                      <span className="dup-meta">
                        {f.width} × {f.height} · {bytesText(f.bytes)}
                      </span>
                      <span className="dup-meta">{relative(f.folder, folder)}</span>
                      {isProtected(meta.get(f.path)) && (
                        <span className="dup-meta">
                          {[
                            (meta.get(f.path)?.stars ?? 0) > 0 ? "★".repeat(meta.get(f.path)!.stars) : null,
                            (meta.get(f.path)?.tags.length ?? 0) > 0 ? meta.get(f.path)!.tags.join(", ") : null,
                          ]
                            .filter(Boolean)
                            .join(" · ")}
                        </span>
                      )}
                      {f.identical && <span className="dup-meta">Identical copy of the best</span>}
                    </label>
                  );
                })}
              </div>
            </section>
          ))}
        </div>
      )}

      {wholeGroups > 0 && (
        <p className="dialog-text dup-warning" role="alert">
          {wholeGroups === 1
            ? "Every copy in 1 group is ticked: none of them would be kept."
            : `Every copy in ${wholeGroups} groups is ticked: none of them would be kept.`}
        </p>
      )}
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={onClose}>
          Close
        </button>
        <button type="button" className="btn danger" disabled={chosen.length === 0 || recycling || running} onClick={recycle}>
          {chosen.length === 0 ? "Nothing to remove" : `Move ${chosen.length} to the Recycle Bin (${bytesText(freed)})`}
        </button>
      </div>
    </Dialog>
  );
}
