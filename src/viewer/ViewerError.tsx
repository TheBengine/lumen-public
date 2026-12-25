import type { ReactNode } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useState } from "react";
import { RAW_STORE_URL } from "../app/messages";
import { BrokenImageIcon } from "../topbar/icons";

/**
 * Human error shown in place of the media. `storeUrl` adds a Microsoft Store button for the missing codec.
 * `busy` shows the text as a status (work in progress) instead of an error.
 */
export default function ViewerError({
  text,
  storeUrl = null,
  busy = false,
  children,
}: {
  text: string;
  storeUrl?: string | null;
  busy?: boolean;
  children?: ReactNode;
}) {
  const [storeError, setStoreError] = useState<string | null>(null);
  return (
    <div className="viewer-error" role={busy ? "status" : "alert"}>
      {!busy && <BrokenImageIcon />}
      <p>{text}</p>
      {storeUrl && (
        <button
          type="button"
          className="btn"
          onClick={() =>
            openUrl(storeUrl).catch((err) => {
              console.error("open Store link failed", err);
              setStoreError(`Couldn't open the Microsoft Store: ${String(err)}`);
            })
          }
        >
          {storeUrl === RAW_STORE_URL ? "Get Raw Image Extension" : "Get HEIF Image Extensions"}
        </button>
      )}
      {children}
      {storeError && <p className="error">{storeError}</p>}
    </div>
  );
}
