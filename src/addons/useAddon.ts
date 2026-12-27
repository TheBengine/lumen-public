// One add-on's state, wherever it is shown: a download goes on when the page that started it closes.
import { useEffect, useState } from "react";
import { errorText } from "../app/messages";
import { addonStatus, installAddon, onAddonChange, onAddonProgress, removeAddon, stopAddon, type AddonStatus } from "./addonApi";

export function useAddon(id: string) {
  const [status, setStatus] = useState<AddonStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const fail = (what: string, saying: string) => (e: unknown) => {
    console.error(what, "failed", id, e);
    setError(errorText(e, saying));
  };
  useEffect(() => {
    let live = true;
    const read = () =>
      addonStatus(id).then(
        (s) => live && setStatus(s),
        (e) => {
          console.error("addon_status failed", id, e);
          if (live) setError(errorText(e, "check this part"));
        },
      );
    void read();
    const off = onAddonChange((changed) => {
      if (changed === id) void read();
    });
    const un = onAddonProgress((p) => {
      if (live && p.id === id) setStatus({ installed: false, downloading: true, done: p.done, total: p.total });
    });
    return () => {
      live = false;
      off();
      void un.then((f) => f());
    };
  }, [id]);
  return {
    status,
    error,
    install: () => {
      setError(null);
      setStatus((s) => s && { ...s, downloading: true });
      installAddon(id).catch(fail("addon_install", "download it"));
    },
    stop: () => void stopAddon(id).catch(fail("addon_stop", "stop the download")),
    remove: () => {
      setError(null);
      removeAddon(id).catch(fail("addon_remove", "remove it"));
    },
  };
}
