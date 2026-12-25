import { useEffect, useRef, useState } from "react";
import { clampRatio, ratioAt, RATIO_STEP } from "../tabs/tabsModel";

interface Props {
  /** The left pane's share of the width (0.2–0.8). */
  ratio: number;
  /** While the divider is dragged: the panes follow without a render of the whole tab. */
  onPreview(ratio: number): void;
  /** The drag ended, or a key moved the divider. */
  onChange(ratio: number): void;
}

/**
 * The divider between the two panes: drag it, or focus it and press Left / Right (Home: half and
 * half, as a double-click). The share is remembered per tab.
 */
export default function PaneDivider({ ratio, onPreview, onChange }: Props) {
  const [dragging, setDragging] = useState(false);
  const stop = useRef<(() => void) | null>(null);
  useEffect(() => () => stop.current?.(), []);

  const press = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const box = e.currentTarget.parentElement?.getBoundingClientRect();
    if (!box || box.width <= 0) return;
    e.preventDefault();
    stop.current?.();
    let last = ratio;
    const move = (ev: PointerEvent) => {
      last = ratioAt(ev.clientX, box.left, box.width);
      onPreview(last);
    };
    const finish = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      stop.current = null;
      setDragging(false);
      onChange(last);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    stop.current = finish;
    setDragging(true);
  };

  return (
    <div
      className={dragging ? "pane-divider dragging" : "pane-divider"}
      role="separator"
      aria-orientation="vertical"
      aria-label="Divider between the panes"
      aria-valuemin={20}
      aria-valuemax={80}
      aria-valuenow={Math.round(ratio * 100)}
      tabIndex={0}
      title="Drag to resize the panes (double-click: equal halves)"
      onPointerDown={press}
      onDoubleClick={() => onChange(0.5)}
      onKeyDown={(e) => {
        if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return;
        const next = e.key === "ArrowLeft" ? ratio - RATIO_STEP : e.key === "ArrowRight" ? ratio + RATIO_STEP : e.key === "Home" ? 0.5 : null;
        if (next === null) return;
        e.preventDefault();
        e.stopPropagation();
        onChange(clampRatio(next));
      }}
    />
  );
}
