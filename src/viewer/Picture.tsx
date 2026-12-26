import { useCallback, useEffect, useState } from "react";
import type { CSSProperties, ReactNode, SyntheticEvent } from "react";
import { isMediaError } from "../app/messages";
import type { ImageHeader } from "../lib/api";
import { quickUrl, thumbUrl } from "../lib/mediaUrl";
import type { Entry, MediaError } from "../lib/types";
import { headerOf } from "./imageHeaders";
import { afterLoadError } from "./imageLayers";
import { imageSrc, previewEdge } from "./imageSource";
import type { Size } from "./zoom";

/** While the user flips fast (key repeat), a picture is asked for only after this pause. */
export const DEFER_MS = 90;
const RETRY_MS = 250;
const UNDECODABLE: MediaError = { kind: "Decode", message: "" };

export interface Picture {
  /** Real size, format and transparency; null while read or when it failed. */
  header: ImageHeader | null;
  /** Size of the picture as shown (before a view rotation): the header's, else a loaded source's. */
  natU: Size | null;
  /** The thumbnail, the quick preview or the picture is on screen. */
  ready: boolean;
  /** The picture itself (not only a smaller stand-in) is on screen. */
  shown: boolean;
  /** Width in pixels of the fit picture that was loaded (0 until then). */
  sourceW: number;
  failure: MediaError | null;
  /** The zoom went past what the fit picture can show: load the whole image. */
  requestFull(): void;
  /** The layers: thumbnail, quick preview, checkerboard, fit picture, full picture; `covered`: a paused animation's frame is shown over them. */
  layers(style: CSSProperties | null, opts: { pixelated: boolean; checker: CSSProperties | null; covered?: boolean }): ReactNode;
}

const asError = (e: unknown): MediaError => (isMediaError(e) ? e : { kind: "Io", message: String(e) });
const sizeOf = (img: HTMLImageElement): Size => ({ w: img.naturalWidth, h: img.naturalHeight });

/**
 * One image's picture, as layers, sharper the longer the photo stays: the grid thumbnail at once
 * (cached), the quick preview (warmed for the neighbours), the fit picture from Rust once decoded,
 * then the full resolution when the zoom needs it. Each layer is revealed only
 * after `decode()`, so no frame is ever empty or half drawn. Mount one per file (keyed by path).
 */
export function usePicture(entry: Entry, defer: boolean, page = 0): Picture {
  const [edge] = useState(previewEdge);
  const [header, setHeader] = useState<ImageHeader | null>(null);
  const [headerError, setHeaderError] = useState<MediaError | null>(null);
  const [go, setGo] = useState(!defer);
  const [thumb, setThumb] = useState<{ nat: Size | null; gone: boolean }>({ nat: null, gone: false });
  const [quick, setQuick] = useState<{ nat: Size | null; gone: boolean }>({ nat: null, gone: false });
  const [base, setBase] = useState<{ attempt: number; errored: boolean; nat: Size | null }>({ attempt: 0, errored: false, nat: null });
  const [full, setFull] = useState<{ wanted: boolean; shown: boolean; failed: boolean }>({ wanted: false, shown: false, failed: false });
  const [failure, setFailure] = useState<MediaError | null>(null);

  useEffect(() => {
    let live = true;
    headerOf(entry, page).then(
      (h) => live && setHeader(h),
      (e) => {
        console.error("image_header failed", entry.path, e);
        if (live) setHeaderError(asError(e));
      },
    );
    return () => {
      live = false;
    };
    // One file version per mount; a new list object for the same file reads nothing again.
  }, [entry.path, entry.modifiedMs, page]);

  useEffect(() => {
    if (go) return;
    const t = window.setTimeout(() => setGo(true), DEFER_MS);
    return () => window.clearTimeout(t);
  }, [go]);

  // A failed load: the header says why; otherwise one retry, then "can't read".
  useEffect(() => {
    if (!base.errored || failure) return;
    const step = afterLoadError(base.attempt, header ? "ok" : headerError ? { error: headerError } : "pending", UNDECODABLE);
    if (step.type === "fail") {
      console.error("image failed to load", entry.path, step.error);
      setFailure(step.error);
    } else if (step.type === "retry") {
      const t = window.setTimeout(() => setBase((b) => ({ attempt: b.attempt + 1, errored: false, nat: null })), RETRY_MS);
      return () => window.clearTimeout(t);
    }
  }, [base, header, headerError, failure, entry.path]);

  const natU = header ? { w: header.width, h: header.height } : (base.nat ?? quick.nat ?? thumb.nat);

  // A layer that goes away stops its fetch (a file the user already flipped past).
  const stopOnUnmount = useCallback((el: HTMLImageElement | null) => {
    if (!el) return;
    return () => el.removeAttribute("src");
  }, []);

  const reveal = (e: SyntheticEvent<HTMLImageElement>, done: (nat: Size) => void, failed: (err: unknown) => void) => {
    const img = e.currentTarget;
    img.decode().then(() => done(sizeOf(img)), failed);
  };

  const layers: Picture["layers"] = (style, { pixelated, checker, covered = false }) => {
    const cls = pixelated ? "picture-layer pixelated" : "picture-layer";
    const hidden: CSSProperties = { ...(style ?? {}), opacity: 0 };
    return (
      <>
        {!base.nat && !quick.nat && !thumb.gone && page === 0 && (
          <img
            ref={stopOnUnmount}
            className="picture-layer"
            src={thumbUrl(entry.path, entry.modifiedMs, entry.size)}
            alt=""
            aria-hidden="true"
            draggable={false}
            onLoad={(e) => reveal(e, (nat) => setThumb({ nat, gone: false }), () => setThumb({ nat: null, gone: true }))}
            // Only a placeholder: a thumbnail not made yet (404) just leaves the layer out.
            onError={() => setThumb({ nat: null, gone: true })}
            style={style && thumb.nat ? style : hidden}
          />
        )}
        {checker && (base.nat || quick.nat) && header?.alpha && <div className="picture-checker" style={checker} />}
        {!base.nat && !quick.gone && !failure && (
          <img
            ref={stopOnUnmount}
            className="picture-layer"
            src={quickUrl(entry.path, entry.modifiedMs, page)}
            alt=""
            aria-hidden="true"
            draggable={false}
            onLoad={(e) => reveal(e, (nat) => setQuick({ nat, gone: false }), () => setQuick({ nat: null, gone: true }))}
            // Only a stand-in: the picture's own request says what is wrong with a file.
            onError={() => setQuick({ nat: null, gone: true })}
            style={style && quick.nat ? style : hidden}
          />
        )}
        {go && !failure && (
          <img
            ref={stopOnUnmount}
            className={cls}
            src={imageSrc(entry, edge, false, base.attempt, page)}
            alt={entry.name}
            draggable={false}
            decoding="async"
            onLoad={(e) =>
              reveal(
                e,
                (nat) => setBase((b) => ({ ...b, nat })),
                (err) => {
                  console.error("image decode failed", entry.path, err);
                  setBase((b) => ({ ...b, errored: true }));
                },
              )
            }
            onError={() => setBase((b) => ({ ...b, errored: true }))}
            style={style && base.nat ? (full.shown || covered ? { ...style, visibility: "hidden" } : style) : hidden}
          />
        )}
        {full.wanted && !full.failed && (
          <img
            ref={stopOnUnmount}
            className={cls}
            src={imageSrc(entry, edge, true, 0, page)}
            alt=""
            aria-hidden="true"
            draggable={false}
            decoding="async"
            onLoad={(e) =>
              reveal(
                e,
                () => setFull((f) => ({ ...f, shown: true })),
                (err) => {
                  console.error("full-resolution decode failed", entry.path, err);
                  setFull((f) => ({ ...f, failed: true }));
                },
              )
            }
            onError={() => {
              // The fit picture stays; zooming in just shows it larger.
              console.error("full-resolution picture failed to load", entry.path);
              setFull((f) => ({ ...f, failed: true }));
            }}
            style={style && full.shown ? (covered ? { ...style, visibility: "hidden" } : style) : hidden}
          />
        )}
      </>
    );
  };

  const requestFull = useCallback(() => setFull((f) => (f.wanted ? f : { ...f, wanted: true })), []);

  return {
    header,
    natU,
    ready: !!(thumb.nat || quick.nat || base.nat),
    shown: !!base.nat,
    sourceW: base.nat?.w ?? 0,
    failure,
    requestFull,
    layers,
  };
}

/** Measures an element's content box, kept up to date. */
export function useBoxSize(el: React.RefObject<HTMLElement | null>): Size {
  const [size, setSize] = useState<Size>({ w: 0, h: 0 });
  useEffect(() => {
    const node = el.current;
    if (!node) return;
    const measure = () => setSize({ w: node.clientWidth, h: node.clientHeight });
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(node);
    return () => ro.disconnect();
  }, [el]);
  return size;
}
