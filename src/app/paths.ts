export interface Crumb {
  label: string;
  path: string;
}

/** Root prefix of a Windows path: `C:\`, or `\\server\share\` for UNC. */
function rootOf(path: string): string {
  const unc = /^\\\\[^\\]+\\[^\\]+\\?/.exec(path);
  if (unc) return unc[0].replace(/\\?$/, "\\");
  const drive = /^[A-Za-z]:\\?/.exec(path);
  if (drive) return drive[0].replace(/\\?$/, "\\");
  return "";
}

/** Breadcrumb segments for a normalised path (backslashes, no trailing backslash except roots). */
export function splitPath(path: string): Crumb[] {
  const root = rootOf(path);
  const crumbs: Crumb[] = [];
  if (root) crumbs.push({ label: root.replace(/\\$/, ""), path: root });
  let acc = root;
  for (const part of path.slice(root.length).split("\\").filter(Boolean)) {
    acc = acc === "" || acc.endsWith("\\") ? acc + part : `${acc}\\${part}`;
    crumbs.push({ label: part, path: acc });
  }
  return crumbs;
}

/** Parent folder, or null at a drive/share root. */
export function parentOf(path: string): string | null {
  const crumbs = splitPath(path);
  return crumbs.length > 1 ? crumbs[crumbs.length - 2].path : null;
}

export const norm = (p: string) => p.replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
/** A test for normalised paths (`norm`): a file or folder directly inside `folder`. */
export function childOf(folder: string): (normPath: string) => boolean {
  const prefix = norm(folder) + "\\";
  return (p) => p.startsWith(prefix) && p.indexOf("\\", prefix.length) < 0;
}
export const samePath = (a: string, b: string) => norm(a) === norm(b);
/** Whether `path` lies somewhere below `folder`. */
export const isBelow = (path: string, folder: string) => norm(path).startsWith(norm(folder) + "\\");
