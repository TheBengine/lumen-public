import { useEffect, useLayoutEffect, useRef, type MutableRefObject } from "react";
import { constrainCrop, orientedSize } from "./geometry";
import { GlError, PreviewRenderer, type Frame } from "./gl";
import { blurMatrix, cropToDisplay, displayGeometry, frameLayout, type Layout } from "./previewLayout";
import { FIT, placeView, type Stage, type View } from "./zoom";
import { adjustUniforms } from "./adjust";
import { curveLut, isIdentityCurves, type Curves } from "./curve";
import { adjustmentsOf, type Recipe } from "./recipe";

export const WEBGL2_UNAVAILABLE = "This PC's graphics can't show the editor (WebGL2 is unavailable).";

export type { Layout as PreviewLayout };

interface Props {
  /** `editorPreviewUrl(path, 2560, modifiedMs)`: upright, long edge ≤ 2560, in sRGB. */
  src: string;
  /**
   * A video to draw instead of the image at `src` (which then only identifies the source): its
   * current frame is uploaded on every animation frame while it plays, and after each seek.
   */
  video?: HTMLVideoElement | null;
  /**
   * A small picture of the same image (the grid thumbnail) shown at once while `src` loads, so
   * moving between images never waits on a blank stage.
   */
  placeholder?: string;
  /** Full-res size after EXIF orientation (`editInfo`), the W×H the recipe's matrix refers to. */
  sourceSize: [number, number];
  recipe: Recipe;
  /** Transparent pixels show white (the saved file will be JPEG/BMP) instead of a checkerboard. */
  flatten?: boolean;
  /**
   * Before/after: left of this fraction of the width the picture shows without its light and
   * colour edits (1: all of it); null or omitted: off.
   */
  split?: number | null;
  /** Clipping warnings on the edited side. */
  clip?: boolean;
  /** Zoom and pan (default: fit). */
  view?: View;
  /**
   * A sharper preview of the same image, loaded (once) when the view shows more device pixels
   * than `src` has; the picture stays on screen meanwhile.
   */
  zoomSrc?: string;
  /** Filled on every draw with the sizes zoom maths needs (zoom.ts). */
  stage?: MutableRefObject<Stage | null>;
  onError(message: string): void;
  /** Oriented crop pixels → container CSS pixels, for aligning CropFrame. Sent when it changes. */
  onLayout?(layout: Layout): void;
  className?: string;
}

/**
 * Live WebGL2 preview of a recipe, sized to its container (devicePixelRatio aware). Draws only on
 * requestAnimationFrame after an input changed; uploads the texture once per `src`; the blur fill
 * is recomputed only when source or geometry change (gl.ts keys it), not on adjustments.
 */
export default function GlPreview(p: Props) {
  const { src, video, placeholder, sourceSize, recipe, flatten, split, clip, view, zoomSrc, stage, onError, onLayout, className } = p;
  const boxRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const rendererRef = useRef<PreviewRenderer | null>(null);
  const imageRef = useRef<HTMLImageElement | null>(null);
  const rafRef = useRef(0);
  const cssSize = useRef<[number, number]>([0, 0]);
  const props = useRef({ src, sourceSize, recipe, flatten, split, clip, view, zoomSrc, stage, onError, onLayout });
  /** Width of the uploaded picture (texture pixels), to tell when a zoom needs `zoomSrc`. */
  const texWidth = useRef(0);
  /** The `zoomSrc` asked for (loading, uploaded or failed) for the current `src`. */
  const hiRes = useRef<{ base: string; url: string; done: boolean; img: HTMLImageElement } | null>(null);
  /** Forgets the sharper picture; one still on its way is not decoded for nothing. */
  const dropHiRes = () => {
    const h = hiRes.current;
    if (h && !h.done) h.img.src = "";
    hiRes.current = null;
  };
  const lastLayout = useRef<Layout | null>(null);
  // While a new `src` decodes, keep drawing the uploaded image with the props that belong to it.
  const loadedSrc = useRef<string | null>(null);
  const shown = useRef<typeof props.current | null>(null);

  /** The curve lookup of the last drawn recipe's curves (rebuilt only when they change). */
  const lut = useRef<{ curve: Curves | undefined; data: Uint8Array | null }>({ curve: undefined, data: null });
  const curveData = (c: Curves | undefined) => {
    if (lut.current.curve !== c) lut.current = { curve: c, data: isIdentityCurves(c) ? null : curveLut(c!) };
    return lut.current.data;
  };

  const report = (e: unknown) => {
    props.current.onError(e instanceof Error ? e.message : String(e));
  };

  const draw = () => {
    rafRef.current = 0;
    const canvas = canvasRef.current;
    const renderer = rendererRef.current;
    if (!canvas || !renderer) return;
    const cur = props.current;
    if (cur.src === loadedSrc.current) shown.current = cur;
    const {
      sourceSize: [w, h],
      recipe: r,
    } = shown.current ?? cur;
    const [cssW, cssH] = cssSize.current;
    if (cssW <= 0 || cssH <= 0 || canvas.width === 0 || canvas.height === 0) return;
    const dpr = canvas.width / cssW;

    const display = displayGeometry(r, w, h);
    const [wp, hp] = orientedSize(r.rotate, w, h);
    const st: Stage = { dw: display.width, dh: display.height, cssW, cssH, dpr };
    if (cur.stage) cur.stage.current = st;
    const box = placeView(cur.view ?? FIT, st);
    // Zoomed past the uploaded picture's detail: fetch the sharper one (only images set texWidth).
    if (cur.zoomSrc && cur.src === loadedSrc.current && texWidth.current > 0 && box.scale * dpr > (texWidth.current / w) * 1.15) loadHiRes(cur.src, cur.zoomSrc);
    const frame = frameLayout(box, display.width, display.height, wp, hp);
    const prev = lastLayout.current;
    // Hold the frame back until there is a picture to put it on.
    if (renderer.ready && (!prev || prev.scale !== frame.scale || prev.offsetX !== frame.offsetX || prev.offsetY !== frame.offsetY)) {
      lastLayout.current = frame;
      props.current.onLayout?.(frame);
    }

    const crop = r.mode.type === "crop" ? constrainCrop(r.crop, wp, hp, r.straighten) : { x: 0, y: 0, w: 1, h: 1 };
    const mode: Frame["mode"] = r.mode.type === "crop" ? "crop" : r.fill.type === "blur" ? "blur" : "black";
    const f: Frame = {
      width: canvas.width,
      height: canvas.height,
      place: { scale: box.scale * dpr, offsetX: box.offsetX * dpr, offsetY: box.offsetY * dpr },
      box: [display.width, display.height],
      matrix: display.matrix,
      source: [w, h],
      mode,
      crop: cropToDisplay(crop, wp, hp, display.width, display.height),
      adjust: adjustUniforms(adjustmentsOf(r)),
      flatten: !!cur.flatten,
      checker: 8 * dpr,
      split: cur.split == null ? -1 : cur.split * canvas.width,
      clip: !!cur.clip,
      vignette: r.vignette ?? 0,
      curve: curveData(r.curve),
    };
    if (mode === "blur") {
      // 1/8 of the drawn canvas; σ = 2 % of its long edge / 8 (render.rs blur_fill, scale-free).
      const drawnW = display.width * f.place.scale;
      const drawnH = display.height * f.place.scale;
      const size: [number, number] = [Math.max(1, Math.round(drawnW / 8)), Math.max(1, Math.round(drawnH / 8))];
      const sigma = Math.max(0.5, (0.02 * Math.max(drawnW, drawnH)) / 8);
      f.blur = { size, matrix: blurMatrix(r, w, h, size[0], size[1]), sigma };
    }
    try {
      renderer.render(f);
    } catch (e) {
      report(e);
    }
  };

  const schedule = () => {
    if (!rafRef.current) rafRef.current = requestAnimationFrame(draw);
  };

  /**
   * `stand_in`: the grid's small thumbnail, shown until the preview is decoded. Its width does not
   * count as the picture's detail (0: nothing sharper is asked for on its account); otherwise
   * every fitted view of a thumbnail looked "zoomed past the detail" and fetched the full-size
   * picture, a 24 MP decode and texture for an image that was only stepped past.
   */
  const upload = (img: HTMLImageElement, forSrc: string, standIn = false) => {
    loadedSrc.current = forSrc;
    lastLayout.current = null; // report the layout again for the new image
    texWidth.current = standIn ? 0 : img.naturalWidth || img.width;
    try {
      rendererRef.current?.setImage(img);
    } catch (e) {
      report(e);
    }
    schedule();
  };

  const loadHiRes = (base: string, url: string) => {
    const h = hiRes.current;
    if (h && h.base === base && h.url === url) return; // asked for already
    dropHiRes();
    const img = new Image();
    img.crossOrigin = "anonymous";
    img.src = url;
    hiRes.current = { base, url, done: false, img };
    img.decode().then(
      () => {
        const now = hiRes.current;
        if (!now || now.url !== url || props.current.src !== base) return;
        const max = rendererRef.current?.maxTextureSize ?? 0;
        if (img.naturalWidth > max || img.naturalHeight > max) {
          console.error(`lumen: sharper editor preview ${img.naturalWidth}×${img.naturalHeight} is over the GPU's ${max} px limit`);
          return;
        }
        now.done = true;
        imageRef.current = img;
        upload(img, base);
      },
      (e: unknown) => console.error("lumen: sharper editor preview failed to load", e),
    );
  };

  // GL context, resize observer, context loss.
  useEffect(() => {
    const canvas = canvasRef.current!;
    const box = boxRef.current!;
    const init = () => {
      const gl = canvas.getContext("webgl2", {
        alpha: false,
        antialias: false,
        depth: false,
        stencil: false,
        premultipliedAlpha: false,
        preserveDrawingBuffer: false,
      });
      if (!gl) {
        props.current.onError(WEBGL2_UNAVAILABLE);
        return;
      }
      try {
        rendererRef.current = new PreviewRenderer(gl);
      } catch (e) {
        report(e instanceof GlError ? e : new Error(`Couldn't start the preview: ${String(e)}`));
        return;
      }
      if (imageRef.current && loadedSrc.current) upload(imageRef.current, loadedSrc.current);
      schedule();
    };
    const onLost = (e: Event) => {
      e.preventDefault(); // allow restoration
      rendererRef.current = null;
    };
    const onRestored = () => init();
    canvas.addEventListener("webglcontextlost", onLost);
    canvas.addEventListener("webglcontextrestored", onRestored);
    init();

    const ro = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      const dev = entry.devicePixelContentBoxSize?.[0];
      const dpr = window.devicePixelRatio || 1;
      cssSize.current = [width, height];
      canvas.width = dev ? dev.inlineSize : Math.round(width * dpr);
      canvas.height = dev ? dev.blockSize : Math.round(height * dpr);
      // Resizing cleared the drawing buffer: repaint now, before this frame is shown.
      cancelAnimationFrame(rafRef.current);
      draw();
    });
    ro.observe(box, { box: "device-pixel-content-box" });

    return () => {
      ro.disconnect();
      canvas.removeEventListener("webglcontextlost", onLost);
      canvas.removeEventListener("webglcontextrestored", onRestored);
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
      rendererRef.current?.dispose();
      rendererRef.current = null;
    };
    // Mount-only: everything else is read through refs.
  }, []);

  // Source video: its frames, as they come.
  useEffect(() => {
    if (!video) return;
    let raf = 0;
    let first = true;
    const push = () => {
      if (video.readyState < 2 || video.videoWidth === 0 || !rendererRef.current) return;
      try {
        rendererRef.current.setFrame(video);
      } catch (e) {
        report(e);
        return;
      }
      if (first) {
        first = false;
        loadedSrc.current = src;
        lastLayout.current = null; // report the layout for the new source
      }
      schedule();
    };
    // Upload only frames the video actually presents (requestVideoFrameCallback), not every
    // animation frame; browsers without it fall back to animation frames while playing.
    let vfc = 0;
    const onVideoFrame = () => {
      push();
      vfc = video.requestVideoFrameCallback(onVideoFrame);
    };
    const tick = () => {
      if (!video.paused || first) push();
      raf = requestAnimationFrame(tick);
    };
    if (typeof video.requestVideoFrameCallback === "function") {
      vfc = video.requestVideoFrameCallback(onVideoFrame);
      raf = requestAnimationFrame(() => push());
    } else raf = requestAnimationFrame(tick);
    video.addEventListener("seeked", push);
    video.addEventListener("loadeddata", push);
    return () => {
      cancelAnimationFrame(raf);
      if (vfc) video.cancelVideoFrameCallback(vfc);
      video.removeEventListener("seeked", push);
      video.removeEventListener("loadeddata", push);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [video, src]);

  // Source image: decoded once per src, uploaded once.
  useEffect(() => {
    if (video !== undefined) return;
    let live = true;
    let full = false;
    if (hiRes.current?.base !== src) dropHiRes();
    if (placeholder) {
      const small = new Image();
      small.crossOrigin = "anonymous";
      small.src = placeholder;
      small.decode().then(
        () => {
          if (live && !full && !hiRes.current?.done) upload(small, src, true);
        },
        // No thumbnail yet (the folder was never shown in the grid): the full preview follows.
        () => {},
      );
    }
    const img = new Image();
    img.crossOrigin = "anonymous"; // media.localhost is another origin; WebGL needs CORS-clean pixels
    img.src = src;
    img.decode().then(
      () => {
        if (!live) return;
        full = true;
        const h = hiRes.current;
        if (h && h.base === src && h.done) return; // the sharper one is on screen already
        imageRef.current = img;
        upload(img, src);
      },
      () => {
        if (live) props.current.onError("Couldn't load the image preview.");
      },
    );
    return () => {
      live = false;
      // A picture that was left before it arrived is not decoded for nothing (stepping fast
      // through a folder would otherwise queue a decode for every image passed).
      if (!full) img.src = "";
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [src, placeholder, video === undefined]);

  // Latest props for the rAF callback.
  useLayoutEffect(() => {
    props.current = { src, sourceSize, recipe, flatten, split, clip, view, zoomSrc, stage, onError, onLayout };
  });
  // Redraw only when something visible changed.
  const [sw, sh] = sourceSize;
  useLayoutEffect(schedule, [recipe, sw, sh, flatten, split, clip, view]);

  return (
    <div ref={boxRef} className={className ? `gl-preview ${className}` : "gl-preview"}>
      <canvas ref={canvasRef} className="gl-preview-canvas" />
    </div>
  );
}
