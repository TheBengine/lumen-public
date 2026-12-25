import type { DupFile, DupGroup } from "../lib/api";
import type { FileMeta } from "../lib/types";

/** Which copy of a group the duplicate finder keeps. */
export type KeepRule = "best" | "largest" | "newest" | "oldest" | "shortestPath";

export const KEEP_RULES: { value: KeepRule; label: string }[] = [
  { value: "best", label: "Best quality" },
  { value: "largest", label: "Largest file" },
  { value: "newest", label: "Newest" },
  { value: "oldest", label: "Oldest" },
  { value: "shortestPath", label: "Shortest path" },
];

/** A file the user has put work into: rated or tagged. It is never ticked by a rule. */
export const isProtected = (m: FileMeta | undefined) => !!m && (m.stars > 0 || m.tags.length > 0);

/** Negative when `a` is the better keeper under `rule`. Rust's order (best first) breaks ties. */
function better(rule: KeepRule, a: DupFile, b: DupFile): number {
  switch (rule) {
    case "best":
      return 0;
    case "largest":
      return b.bytes - a.bytes;
    case "newest":
      return b.modifiedMs - a.modifiedMs;
    case "oldest":
      return a.modifiedMs - b.modifiedMs;
    case "shortestPath":
      return a.path.length - b.path.length;
  }
}

/** The copy a group keeps: the rule's pick among the protected files when there are any. */
export function keeper(group: DupGroup, rule: KeepRule, meta: ReadonlyMap<string, FileMeta>): DupFile {
  const prot = group.files.filter((f) => isProtected(meta.get(f.path)));
  const pool = prot.length > 0 ? prot : group.files;
  // A stable pick: the first of the best, in Rust's order.
  return pool.reduce((best, f) => (better(rule, f, best) < 0 ? f : best));
}

/**
 * The files ticked for removal: every copy but the keeper, never a rated or tagged one. The
 * report is small (only the duplicates), so this runs over it in the dialog.
 */
export function tickedFor(groups: DupGroup[], rule: KeepRule, meta: ReadonlyMap<string, FileMeta>): Set<string> {
  const out = new Set<string>();
  for (const g of groups) {
    const keep = keeper(g, rule, meta);
    for (const f of g.files) if (f !== keep && !isProtected(meta.get(f.path))) out.add(f.path);
  }
  return out;
}
