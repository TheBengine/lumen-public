import { useEffect, useImperativeHandle, useRef, useState } from "react";
import type { Ref } from "react";
import { thumbFailureText } from "../app/messages";
import type { ImageRegion } from "../lib/api";
import type { Entry } from "../lib/types";
import { visibleRect } from "./capture";
import { LINKED_FIT, panLinked, placement, zoomLinkedAt, type LinkedZoom } from "./compareZoom";
import { checkerBox, layerStyle, needsFull, screenRect } from "./imageLayers";
import { useBoxSize, usePicture } from "./Picture";
import ViewerError from "./ViewerError";
import { isPixelated, wheelScale } from "./zoom";

export interface CompareHandle {
  /** The active pane's visible part in real image pixels; null until its size is known. */
  region(): { region: ImageRegion; quarter: number; page: number } | null;
}

interface Props {
  /** Photos in pane order (2–4). */
  entries: Entry[];
  /** The pane rating and file keys act on. */
  active: number;
  onActivate(index: number): void;
  /** One zoom and pan for all panes (L toggles). */
  linked: boolean;
  handle?: Ref<CompareHandle>;
}

type RegionOf = () => { region: ImageRegion; quarter: number; page: number } | null;

/** One pane: its own picture layers, placed by the (linked or own) zoom. Keyed by path. */
function Pane({
  entry,
  zoom,
  active,
  onZoom,
  onActivate,
  regionRef,
}: {
  entry: Entry;
  zoom: LinkedZoom;
  active: boolean;
  /** A change computed against this pane's size. */
  onZoom(change: (z: LinkedZoom) => LinkedZoom): void;
  onActivate(): void;
  regionRef: { current: RegionOf | null };
}) {
  const box = useRef<HTMLDivElement>(null);
  const view = useBoxSize(box);
  const pic = usePicture(entry, false);
  const drag = useRef<{ x: number; y: number } | null>(null);
  const dpr = window.devicePixelRatio || 1;
  const nat = pic.natU;
  const at = nat && view.w > 0 ? placement(zoom, view, nat) : null;

  const { header, sourceW, requestFull } = pic;
  const coarse = !!header && !!nat && !!at && needsFull(at.scale, dpr, sourceW, nat.w);
  useEffect(() => {
    if (coarse) requestFull();
  }, [coarse, requestFull]);

  if (active) regionRef.current = () => (header && nat && at ? { region: visibleRect(view, nat, at), quarter: 0, page: 0 } : null);

  const cursor = (e: { clientX: number; clientY: number }) => {
    const r = box.current!.getBoundingClientRect();
    return { x: e.clientX - r.left - r.width / 2, y: e.clientY - r.top - r.height / 2 };
  };
  const end = (e: React.PointerEvent) => {
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    drag.current = null;
  };
  return (
    <div
      ref={box}
      className={active ? "compare-pane active" : "compare-pane"}
      onPointerDown={(e) => {
        onActivate();
        if (e.button !== 0 || zoom.k <= 1) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX, y: e.clientY };
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (!d || !nat) return;
        const [dx, dy] = [e.clientX - d.x, e.clientY - d.y];
        drag.current = { x: e.clientX, y: e.clientY };
        onZoom((z) => panLinked(z, dx, dy, view, nat));
      }}
      onPointerUp={end}
      onPointerCancel={end}
      onWheel={(e) => {
        if (!nat || !at) return;
        const c = cursor(e);
        const delta = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY;
        // In fit multiples; the wheel still stops once on this pane's 100 %.
        const fit = at.scale / Math.max(zoom.k, 1e-6);
        const target = wheelScale(at.scale, delta, 1 / dpr) / fit;
        onZoom((z) => zoomLinkedAt(z, target, c, view, nat));
      }}
      onDoubleClick={(e) => {
        if (!nat) return;
        const c = cursor(e);
        // Fit <-> 100 % of this pane's picture.
        const actual = 1 / dpr / Math.min(view.w / nat.w, view.h / nat.h);
        onZoom((z) => (z.k > 1.001 ? LINKED_FIT : zoomLinkedAt(z, Math.max(2, actual), c, view, nat)));
      }}
    >
      {pic.failure ? (
        <ViewerError text={thumbFailureText(pic.failure).text} storeUrl={thumbFailureText(pic.failure).storeUrl} />
      ) : (
        pic.layers(at && nat ? layerStyle(view, nat, 0, at) : null, {
          pixelated: !!at && isPixelated(at.scale, dpr),
          checker: at && nat ? checkerBox(view, screenRect(view, nat, at)) : null,
        })
      )}
      <span className="compare-name">{entry.name}</span>
    </div>
  );
}

/**
 * Two to four photos side by side. Linked (default): one zoom and pan for all, so the same part
 * of each shows also when their sizes differ. Unlinked: each pane keeps its own. The active pane
 * is outlined; clicking a pane makes it active.
 */
export default function CompareView({ entries, active, onActivate, linked, handle }: Props) {
  const [shared, setShared] = useState<LinkedZoom>(LINKED_FIT);
  const [own, setOwn] = useState<Record<string, LinkedZoom>>({});
  const regionRef = useRef<RegionOf | null>(null);
  const activePath = entries[active]?.path ?? "";

  // Switching keeps what the active pane shows: linking spreads it to all, unlinking starts each
  // pane from the shared zoom.
  const sharedRef = useRef(shared);
  sharedRef.current = shared;
  const ownRef = useRef(own);
  ownRef.current = own;
  const activeRef = useRef(activePath);
  activeRef.current = activePath;
  const pathsKey = entries.map((e) => e.path).join("\n");
  const pathsRef = useRef(pathsKey);
  pathsRef.current = pathsKey;
  useEffect(() => {
    if (linked) {
      setShared((s) => ownRef.current[activeRef.current] ?? s);
    } else {
      const s = sharedRef.current;
      setOwn(Object.fromEntries(pathsRef.current.split("\n").map((p) => [p, s])));
    }
  }, [linked]);

  useImperativeHandle(handle, () => ({ region: () => regionRef.current?.() ?? null }));

  return (
    <div className={`compare-view panes-${entries.length}`}>
      {entries.map((entry, i) => (
        <Pane
          key={entry.path}
          entry={entry}
          zoom={linked ? shared : (own[entry.path] ?? LINKED_FIT)}
          active={active === i}
          onActivate={() => onActivate(i)}
          onZoom={(change) => {
            if (linked) setShared(change);
            else setOwn((m) => ({ ...m, [entry.path]: change(m[entry.path] ?? LINKED_FIT) }));
          }}
          regionRef={regionRef}
        />
      ))}
    </div>
  );
}
