import { useCallback, useRef, useState } from "react";
import { setPrivateWindow } from "../lib/api";
import { errorText } from "./messages";
import type { Notify } from "./notifications";

/**
 * Private mode: other programs (screenshots, screen recording, screen sharing) capture the window
 * as black. The backend restores it at start (startup_state reports it, `sync`); this mirrors and
 * toggles it.
 */
export function usePrivateWindow(notify: Notify) {
  const [enabled, setEnabled] = useState(false);
  const ref = useRef(false);
  const busy = useRef(false);
  const sync = useCallback((v: boolean) => {
    ref.current = v;
    setEnabled(v);
  }, []);
  const toggle = useCallback(() => {
    if (busy.current) return;
    busy.current = true;
    const next = !ref.current;
    // Shown as on only once the window really is protected.
    setPrivateWindow(next)
      .then(
        () => {
          sync(next);
          notify({ text: next ? "Private mode on: recordings and screenshots show a black window" : "Private mode off", key: "private" });
        },
        (e) => {
          console.error("set_private_window failed", e);
          notify({
            text: errorText(e, next ? "turn private mode on" : "turn private mode off"),
            kind: "error",
            key: "private",
            action: { label: "Retry", run: () => toggleRef.current() },
          });
        },
      )
      .finally(() => {
        busy.current = false;
      });
  }, [notify, sync]);
  const toggleRef = useRef(toggle);
  toggleRef.current = toggle;
  return { enabled, toggle, sync };
}
