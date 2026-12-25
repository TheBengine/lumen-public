// Plays a separate sound file in step with the video: the video is the clock. Play, pause, seeks
// and speed are mirrored; drift is checked every 250 ms and corrected by speed, seeking only when
// it is large (see `syncStep`). The delay is read from a ref, so dragging its slider never
// restarts the sync.
import { useEffect, useRef } from "react";
import { nextLatency, syncStep, SYNC_INTERVAL_MS } from "./sync";

export function useSidecarSync(video: HTMLVideoElement | null, audio: HTMLAudioElement | null, delayMs: number) {
  const delay = useRef(delayMs);
  delay.current = delayMs;
  useEffect(() => {
    if (!video || !audio) return;
    let videoSeeking = video.seeking;
    let latency = 0;
    let seekStarted: number | null = null;
    const play = () => {
      audio.play().catch((e) => {
        if (e instanceof DOMException && e.name === "AbortError") return; // paused again before it started
        console.error("playing the separate sound failed", e);
      });
    };
    /** `starting`: the video just started, seeked or resumed, so the sound lines up exactly. */
    const apply = (starting: boolean) => {
      const step = syncStep({
        videoTime: video.currentTime,
        videoRate: video.playbackRate,
        audioTime: audio.currentTime,
        audioDuration: audio.duration,
        starting: starting || audio.paused,
        delayMs: delay.current,
        latencyS: video.paused ? 0 : latency,
      });
      if (audio.playbackRate !== step.rate) audio.playbackRate = step.rate;
      if (step.seek !== null) audio.currentTime = step.seek;
      if (step.play && !video.paused) {
        if (audio.paused) play();
      } else if (!audio.paused) audio.pause();
    };
    const onPlay = () => apply(true);
    const onPause = () => audio.pause();
    const onSeeking = () => {
      videoSeeking = true;
      audio.pause();
    };
    const onSeeked = () => {
      videoSeeking = false;
      apply(true);
    };
    const onRate = () => apply(false);
    // The video stalls (buffering): the sound waits for it.
    const onWaiting = () => audio.pause();
    const onPlaying = () => {
      if (!videoSeeking) apply(true);
    };
    const onAudioSeeking = () => {
      seekStarted = performance.now();
    };
    const onAudioSeeked = () => {
      if (seekStarted === null) return;
      latency = nextLatency(latency, (performance.now() - seekStarted) / 1000);
      seekStarted = null;
    };
    const events: [string, () => void][] = [
      ["play", onPlay],
      ["pause", onPause],
      ["seeking", onSeeking],
      ["seeked", onSeeked],
      ["ratechange", onRate],
      ["waiting", onWaiting],
      ["playing", onPlaying],
    ];
    for (const [name, fn] of events) video.addEventListener(name, fn);
    audio.addEventListener("seeking", onAudioSeeking);
    audio.addEventListener("seeked", onAudioSeeked);
    if (!videoSeeking) apply(true);
    const id = window.setInterval(() => {
      // Nothing to correct while either side is seeking or waiting for data.
      if (video.paused || videoSeeking || audio.seeking || video.readyState < 3 || audio.readyState < 2) return;
      apply(false);
    }, SYNC_INTERVAL_MS);
    return () => {
      window.clearInterval(id);
      for (const [name, fn] of events) video.removeEventListener(name, fn);
      audio.removeEventListener("seeking", onAudioSeeking);
      audio.removeEventListener("seeked", onAudioSeeked);
      audio.pause();
    };
  }, [video, audio]);
}
