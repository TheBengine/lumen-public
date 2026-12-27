// Whether films play in the film engine: the add-on is installed, and it is not turned off.
import { useEffect, useState } from "react";
import { onAddonChange } from "../../addons/addonApi";
import { filmStatus } from "./filmApi";
import { filmPrefs } from "./filmPrefs";

export const FILM_ENGINE = "film-engine";

let installed: boolean | null = null;
let asking: Promise<boolean> | null = null;
onAddonChange((id) => {
  if (id !== FILM_ENGINE) return;
  installed = null;
  asking = null;
});

/** Asked once, and again after the add-on was installed or removed. */
export function engineInstalled(): Promise<boolean> {
  asking ??= filmStatus().then(
    (s) => (installed = s.available),
    (e) => {
      console.error("film_status failed", e);
      asking = null;
      return false;
    },
  );
  return asking;
}

export interface FilmEngine {
  installed: boolean;
  /** Installed and not turned off. */
  on: boolean;
}

/** Null while it is not known yet. A film that is open keeps the player it started with. */
export function useFilmEngine(): FilmEngine | null {
  const [known, setKnown] = useState(installed);
  useEffect(() => {
    if (known !== null) return;
    let live = true;
    void engineInstalled().then((v) => live && setKnown(v));
    return () => {
      live = false;
    };
  }, [known]);
  return known === null ? null : { installed: known, on: known && filmPrefs().engine };
}
