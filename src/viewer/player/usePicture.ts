// The picture's mode (aspect, zoom, pan) and colour adjustments. Aspect, zoom and adjustments
// carry over to the next video for the rest of the session; the pan starts centred.
import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { turned } from "../film/place";
import type { VideoLike } from "./mediaLike";
import {
  aspectLabel,
  naturalRatio,
  nextAspect,
  NO_ADJUST,
  pannable,
  pictureBox,
  pictureFilter,
  type Adjust,
  type AspectMode,
  type Pan,
  type Size,
} from "./picture";

interface Session {
  mode: AspectMode;
  zoom: number;
  adjust: Adjust;
}
const session: Session = { mode: "fit", zoom: 1, adjust: NO_ADJUST };

/** A drag that moves at least this far is a pan, not a click. */
const DRAG_PX = 4;

export function usePicture(stage: HTMLElement | null, video: VideoLike | null, displayAspect: number | null, osd: (t: string) => void, degrees = 0) {
  const [mode, setModeState] = useState<AspectMode>(session.mode);
  const [zoom, setZoomState] = useState(session.zoom);
  const [adjust, setAdjustState] = useState<Adjust>(session.adjust);
  const [pan, setPan] = useState<Pan>({ x: 0, y: 0 });
  const [view, setView] = useState<Size>({ w: 0, h: 0 });
  const [natural, setNatural] = useState<Size>({ w: 0, h: 0 });

  useEffect(() => {
    if (!stage) return;
    const read = () => setView({ w: stage.clientWidth, h: stage.clientHeight });
    read();
    const ro = new ResizeObserver(read);
    ro.observe(stage);
    return () => ro.disconnect();
  }, [stage]);
  useEffect(() => {
    if (!video) return;
    const read = () => setNatural(turned({ w: video.videoWidth, h: video.videoHeight }, degrees));
    read();
    video.addEventListener("loadedmetadata", read);
    video.addEventListener("resize", read);
    return () => {
      video.removeEventListener("loadedmetadata", read);
      video.removeEventListener("resize", read);
    };
  }, [video, degrees]);

  const setMode = useCallback(
    (m: AspectMode) => {
      session.mode = m;
      setModeState(m);
      setPan({ x: 0, y: 0 });
      osd(`Aspect: ${aspectLabel(m)}`);
    },
    [osd],
  );
  const cycleAspect = useCallback(() => setMode(nextAspect(session.mode)), [setMode]);
  const setZoom = useCallback((z: number) => {
    session.zoom = z;
    setZoomState(z);
  }, []);
  const setAdjust = useCallback((a: Adjust) => {
    session.adjust = a;
    setAdjustState(a);
  }, []);
  const reset = useCallback(() => {
    session.mode = "fit";
    session.zoom = 1;
    session.adjust = NO_ADJUST;
    setModeState("fit");
    setZoomState(1);
    setAdjustState(NO_ADJUST);
    setPan({ x: 0, y: 0 });
    osd("Picture reset");
  }, [osd]);

  const ratio = natural.w > 0 && natural.h > 0 ? naturalRatio(natural, displayAspect) : 0;
  const box = pictureBox(view, natural, ratio, mode, zoom, pan, window.devicePixelRatio || 1);
  const canPan = pannable(view, box);
  const filter = pictureFilter(adjust);
  const style: CSSProperties = box
    ? { left: box.left, top: box.top, width: box.width, height: box.height, filter: filter || undefined }
    : { filter: filter || undefined };

  // Dragging a picture larger than the stage moves it; the click that ends a drag is not a play/pause.
  const drag = useRef<{ x: number; y: number; pan: Pan; moved: boolean } | null>(null);
  const dragged = useRef(false);
  const onPointerDown = (e: React.PointerEvent<HTMLElement>) => {
    dragged.current = false;
    if (e.button !== 0 || !canPan) return;
    drag.current = { x: e.clientX, y: e.clientY, pan, moved: false };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onPointerMove = (e: React.PointerEvent<HTMLElement>) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.moved && Math.hypot(dx, dy) < DRAG_PX) return;
    d.moved = true;
    setPan({ x: d.pan.x + dx, y: d.pan.y + dy });
  };
  const onPointerUp = (e: React.PointerEvent<HTMLElement>) => {
    const d = drag.current;
    drag.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    if (d?.moved) dragged.current = true;
  };
  /** True once for the click that ended a drag. */
  const consumeDrag = () => {
    const was = dragged.current;
    dragged.current = false;
    return was;
  };

  return {
    mode,
    setMode,
    cycleAspect,
    zoom,
    setZoom,
    adjust,
    setAdjust,
    reset,
    style,
    view,
    /** Where the picture lies in the stage; null until its size is known. */
    box,
    /** The picture's size is known (it is placed by `style`, not by CSS). */
    placed: box !== null,
    canPan,
    dragging: drag.current?.moved ?? false,
    handlers: { onPointerDown, onPointerMove, onPointerUp, onPointerCancel: onPointerUp },
    consumeDrag,
  };
}
