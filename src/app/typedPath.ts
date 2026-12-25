import { expandPath } from "../lib/shellApi";

/**
 * Opens a path the user typed (address bar, palette "Go to"): `%NAME%` variables are expanded in
 * Rust first. Only typed paths are expanded; a folder opened any other way may really be named
 * `%APPDATA%`. If the expansion call fails (logged), the text opens as typed.
 */
export function openTyped(typed: string, open: (path: string) => void): Promise<void> {
  return expandPath(typed).then(open, (e) => {
    console.error("expand_path failed", e);
    open(typed);
  });
}
