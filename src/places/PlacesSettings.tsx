import { useEffect, useId, useRef, useState } from "react";
import { errorText } from "../app/messages";
import type { Notify } from "../app/notifications";
import { unpinFolder } from "../lib/api";
import { clearRecentFolders, pinnedStatus, type PinStatus } from "./placesApi";
import { announcePlacesChange } from "./placesEvents";
import "./placesSettings.css";

/**
 * Settings > Places. The sidebar hides a pinned folder while its folder is away, so it cannot be
 * unpinned there: this lists exactly those (the ones that are there are managed in the sidebar),
 * each with its full path and Unpin. Below it, clearing the recent folders, which asks first.
 */
export default function PlacesSettings({ notify }: { notify: Notify }) {
  const [pins, setPins] = useState<PinStatus[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const titleId = useId();
  const listRef = useRef<HTMLUListElement>(null);
  const noneRef = useRef<HTMLParagraphElement>(null);
  const clearRef = useRef<HTMLButtonElement>(null);

  const load = () =>
    pinnedStatus().then(
      (list) => {
        setPins(list);
        setLoadError(null);
      },
      (e) => {
        console.error("pinned_status failed", e);
        setLoadError(errorText(e, "list the pinned folders"));
      },
    );
  useEffect(() => {
    void load();
    // Asked once when the section opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const away = pins?.filter((p) => !p.available) ?? [];

  // The Unpin button that was used leaves with its row: the next row's button takes the focus,
  // or the line that says none are left, so the keys stay in the dialog. That line is a Tab stop
  // only while it has the focus (the dialog moves Tab on from a Tab stop, else from the top).
  const leaving = useRef<{ path: string; index: number } | null>(null);
  const [noneHasFocus, setNoneHasFocus] = useState(false);
  useEffect(() => {
    const gone = leaving.current;
    leaving.current = null;
    if (!gone || away.some((p) => p.path === gone.path)) return;
    const buttons = [...(listRef.current?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
    const next = buttons[Math.min(gone.index, buttons.length - 1)];
    if (next) return next.focus();
    noneRef.current?.focus();
    setNoneHasFocus(true);
  });

  const unpin = (pin: PinStatus) => {
    leaving.current = { path: pin.path, index: away.indexOf(pin) };
    setPins((list) => list?.filter((p) => p.path !== pin.path) ?? null);
    unpinFolder(pin.path).then(
      (pinned) => {
        announcePlacesChange({ kind: "pins", pinned });
        notify({ text: `Unpinned ${pin.label}.` });
      },
      (e) => {
        console.error("unpin_folder failed", e);
        notify({ text: errorText(e, `unpin ${pin.label}`), kind: "error" });
        // The folder is still pinned: its row comes back.
        void load();
      },
    );
  };

  // Clear and Cancel leave with the question: the button that asked gets the focus back.
  const asked = useRef(false);
  useEffect(() => {
    if (asked.current && !asking) clearRef.current?.focus();
    asked.current = asking;
  }, [asking]);

  const clear = () => {
    setAsking(false);
    clearRecentFolders().then(
      (count) => {
        announcePlacesChange({ kind: "recent" });
        notify({ text: count === 0 ? "There were no recent folders." : count === 1 ? "Cleared 1 recent folder." : `Cleared ${count} recent folders.` });
      },
      (e) => {
        console.error("clear_recent_folders failed", e);
        notify({ text: errorText(e, "clear the recent folders"), kind: "error" });
      },
    );
  };

  return (
    <>
      <div className="settings-block">
        <div className="settings-label">
          <span id={titleId}>Pinned folders that are not available</span>
          <span className="settings-hint">The sidebar leaves a pinned folder out while its drive or folder is away and lists it again when it is back.</span>
        </div>
        {loadError !== null ? (
          <p className="settings-error" role="alert">
            {loadError}
          </p>
        ) : pins === null ? (
          <p className="settings-hint">…</p>
        ) : away.length === 0 ? (
          <p ref={noneRef} className="settings-hint" tabIndex={noneHasFocus ? 0 : -1} onBlur={() => setNoneHasFocus(false)}>
            {pins.length === 0 ? "No folders are pinned." : "Every pinned folder is available."}
          </p>
        ) : (
          <ul ref={listRef} className="settings-pins" aria-labelledby={titleId}>
            {away.map((p) => (
              <li key={p.path} className="settings-pin">
                <span className="settings-pin-text">
                  <span>{p.label}</span>
                  <span className="settings-pin-path">{p.path}</span>
                </span>
                <button type="button" className="btn" aria-label={`Unpin ${p.label}, ${p.path}`} onClick={() => unpin(p)}>
                  Unpin
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
      <div className="settings-row">
        <div className="settings-label">
          <span>Recent folders</span>
          <span className="settings-hint">In the sidebar, on the start screen, in the command palette and on the taskbar button.</span>
        </div>
        <div className="settings-control">
          {asking ? (
            <div
              className="settings-ask"
              role="group"
              aria-label="Clear recent folders"
              onKeyDown={(e) => {
                // Escape here takes the question back only (it does not close Settings).
                if (e.key === "Escape") {
                  e.stopPropagation();
                  setAsking(false);
                }
              }}
            >
              <span className="settings-ask-text">Clear every recent folder? How each one was sorted and filtered is forgotten too.</span>
              <button type="button" className="btn" onClick={clear}>
                Clear
              </button>
              {/* Focus starts on the harmless choice: a second stray Enter clears nothing. */}
              <button type="button" className="btn" autoFocus onClick={() => setAsking(false)}>
                Cancel
              </button>
            </div>
          ) : (
            <button ref={clearRef} type="button" className="btn" onClick={() => setAsking(true)}>
              Clear recent folders…
            </button>
          )}
        </div>
      </div>
    </>
  );
}
