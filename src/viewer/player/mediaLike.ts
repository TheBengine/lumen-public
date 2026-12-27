// What the player's parts need from whatever plays the file: a media element of the webview, or
// the film engine dressed as one (film/FilmMedia.ts).
export interface MediaLike extends EventTarget {
  currentTime: number;
  readonly duration: number;
  readonly paused: boolean;
  readonly seeking: boolean;
  readonly readyState: number;
  playbackRate: number;
  play(): Promise<void>;
  pause(): void;
}

/** A picture as well: its size as it is meant to be seen. */
export interface VideoLike extends MediaLike {
  readonly videoWidth: number;
  readonly videoHeight: number;
}
