// An add-on in the settings: Download with its size, how far it is, Remove; `children` are the
// settings that make sense once it is installed.
import type { ReactNode } from "react";
import { bytesText } from "../viewer/photoInfo";
import { useAddon } from "./useAddon";

export function AddonDownload({ id, name }: { id: string; name: string }) {
  const { status, error, install, stop } = useAddon(id);
  if (!status || status.installed) return error ? <span role="alert">{error}</span> : null;
  if (status.downloading)
    return (
      <span className="addon-progress">
        <progress max={status.total} value={status.done} aria-label={`Downloading ${name}`} />
        {bytesText(status.done)} of {bytesText(status.total)}
        <button type="button" className="btn" onClick={stop}>
          Stop
        </button>
      </span>
    );
  return (
    <>
      <button type="button" className="btn" aria-label={`Download ${name}`} onClick={install}>
        {status.done > 0 ? `Go on downloading (${bytesText(status.total - status.done)} left)` : `Download (${bytesText(status.total)})`}
      </button>
      {error && <span role="alert">{error}</span>}
    </>
  );
}

export default function AddonControl({ id, name, children }: { id: string; name: string; children?: ReactNode }) {
  const { status, error, remove } = useAddon(id);
  if (!status) return error ? <span role="alert">{error}</span> : <>…</>;
  const started = status.installed || (status.done > 0 && !status.downloading);
  return (
    <>
      {status.installed && children}
      <AddonDownload id={id} name={name} />
      {started && (
        <button type="button" className="btn" aria-label={`Remove ${name}`} onClick={remove}>
          {status.installed ? "Remove" : "Discard"}
        </button>
      )}
      {error && <span role="alert">{error}</span>}
    </>
  );
}
