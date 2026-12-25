// What the player loads: the file itself, or a playable copy Rust makes of it (MP4 for video,
// lossless FLAC for sound) when the webview can't open it.
import { useEffect, useState } from "react";
import { cancelAudio, cancelVideo, onAudioProgress, onVideoProgress, prepareAudio, prepareVideo } from "../../lib/api";
import type { Entry } from "../../lib/types";
import { isAudioPlayable, isVideoPlayable } from "../imageSource";

export type Source = "native" | "converting" | "converted";

export function usePlayableSource(entry: Entry, onFailed: () => void) {
  const isVideo = entry.kind === "video";
  const playable = isVideo ? isVideoPlayable(entry.ext) : isAudioPlayable(entry.ext);
  const [source, setSource] = useState<Source>(playable ? "native" : "converting");
  const [percent, setPercent] = useState(0);
  useEffect(() => {
    if (source !== "converting") return;
    let live = true;
    let unlisten: (() => void) | undefined;
    (isVideo ? onVideoProgress : onAudioProgress)((e) => {
      if (live && e.path === entry.path) setPercent(e.percent);
    }).then(
      (u) => (live ? (unlisten = u) : u()),
      (e) => console.error("video progress listener failed", e),
    );
    (isVideo ? prepareVideo : prepareAudio)(entry.path).then(
      () => live && setSource("converted"),
      (e) => {
        console.error("preparing a playable copy failed", entry.path, e);
        if (live) onFailed();
      },
    );
    return () => {
      live = false;
      unlisten?.();
      // Stops a conversion still running; one that finished is unaffected.
      (isVideo ? cancelVideo : cancelAudio)(entry.path).catch((e) => console.error("cancelling the copy failed", entry.path, e));
    };
    // `onFailed` only reports; a new one doesn't restart the conversion.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [source, entry.path, isVideo]);
  return {
    source,
    percent,
    /** The file itself failed to decode: one try with a converted copy. False when that was the copy. */
    retryConverted(): boolean {
      if (source !== "native") return false;
      setSource("converting");
      return true;
    },
  };
}
