export type NavKey = "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp" | "PageDown";

export const NAV_KEYS: ReadonlySet<string> = new Set<NavKey>(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);

/**
 * Next selected index in a grid; -1 when the grid is empty. An index of -1 (no selection) starts
 * at 0. Page Up / Page Down move by `rowsPerPage` rows (at least one).
 */
export function moveSelection(index: number, key: NavKey, columns: number, count: number, rowsPerPage = 1): number {
  if (count <= 0) return -1;
  if (index < 0) return key === "End" ? count - 1 : 0;
  const cols = Math.max(1, columns);
  const page = Math.max(1, Math.floor(rowsPerPage)) * cols;
  let next: number;
  switch (key) {
    case "ArrowLeft": next = index - 1; break;
    case "ArrowRight": next = index + 1; break;
    case "ArrowUp": next = index - cols; break;
    case "ArrowDown": next = index + cols; break;
    case "PageUp": next = index - page; break;
    case "PageDown": next = index + page; break;
    case "Home": next = 0; break;
    case "End": next = count - 1; break;
  }
  return Math.min(count - 1, Math.max(0, next));
}

/**
 * Where the selection goes when the selected file left the list (deleted, moved, renamed away,
 * filtered out): the item now at its old index, or the last one; -1 for an empty list.
 */
export function followIndex(oldIndex: number, count: number): number {
  if (count <= 0 || oldIndex < 0) return -1;
  return Math.min(oldIndex, count - 1);
}
