import { useEffect, useImperativeHandle, useRef, useState } from "react";
import type { PointerEvent as ReactPointerEvent, Ref } from "react";
import { errorText } from "../app/messages";
import { imageText } from "../lib/api";
import { layerStyle } from "./imageLayers";
import { keepFocus } from "./keepFocus";
import { copiedText, lineBox, lineRange, nearestWord, selectionBoxes, textSheet, toTextPoint, wordCount } from "./textSelect";
import type { Box, PictureText, WordRange } from "./textSelect";
import type { Size, Zoom } from "./zoom";

export interface TextLayerHandle {
  /** A click beside the text drops the selection. */
  clear(): void;
}

interface Props {
  path: string;
  page: number;
  frame: number | null;
  quarter: number;
  view: Size;
  /** The picture's size as shown (view rotation applied). */
  nat: Size;
  z: Zoom;
  handle?: Ref<TextLayerHandle>;
  /** Text selection ends: Esc, Done, no text found, or it could not be read. */
  onEnd(): void;
  onMessage(text: string, error?: boolean): void;
}

const place = (b: Box) => ({ left: `${b.x * 100}%`, top: `${b.y * 100}%`, width: `${b.w * 100}%`, height: `${b.h * 100}%` });

/**
 * The picture's text over the picture (W): drag to select, click for a word, double-click for a
 * line, Ctrl+A for all of it, Ctrl+C copies. Read in Rust when it opens and forgotten when it closes.
 */
export default function TextLayer({ path, page, frame, quarter, view, nat, z, handle, onEnd, onMessage }: Props) {
  const [text, setText] = useState<PictureText | null>(null);
  const [range, setRange] = useState<WordRange | null>(null);
  const layer = useRef<HTMLDivElement>(null);
  const dragging = useRef(false);
  const callbacks = useRef({ onEnd, onMessage });
  callbacks.current = { onEnd, onMessage };

  useEffect(() => {
    let live = true;
    setText(null);
    setRange(null);
    dragging.current = false;
    imageText(path, page, quarter, frame).then(
      (t) => {
        if (!live) return;
        if (t.lines.length > 0) {
          setText(t);
          return;
        }
        callbacks.current.onMessage("No text found in this picture");
        callbacks.current.onEnd();
      },
      (e) => {
        if (!live) return;
        console.error("image_text failed", path, e);
        callbacks.current.onMessage(errorText(e, "read the text"), true);
        callbacks.current.onEnd();
      },
    );
    return () => {
      live = false;
    };
  }, [path, page, quarter, frame]);

  useImperativeHandle(handle, () => ({ clear: () => setRange(null) }));

  const copy = () => {
    if (!text) return;
    navigator.clipboard.writeText(copiedText(text, range)).then(
      () => callbacks.current.onMessage(range ? "Copied the selected text" : "Copied all the text"),
      (e) => {
        console.error("copying text failed", e);
        callbacks.current.onMessage(errorText(e, "copy the text"), true);
      },
    );
  };
  const latest = useRef({ text, copy });
  latest.current = { text, copy };

  // Before the viewer's own keys: there Ctrl+C copies the file and Esc leaves the viewer.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target?.closest?.("input, textarea, select, .menu-scrim, [role=dialog]") || e.altKey || e.metaKey || e.shiftKey) return;
      const key = e.key.toLowerCase();
      if (!e.ctrlKey && key === "escape") callbacks.current.onEnd();
      else if (e.ctrlKey && key === "c") {
        if (!e.repeat) latest.current.copy();
      } else if (e.ctrlKey && key === "a") {
        const t = latest.current.text;
        if (t) setRange({ from: 0, to: wordCount(t) - 1 });
      } else return;
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  const wordAt = (e: { clientX: number; clientY: number }, t: PictureText) => {
    const r = layer.current!.getBoundingClientRect();
    const { size, angle } = textSheet(t, nat);
    return nearestWord(t, toTextPoint({ x: e.clientX - r.left, y: e.clientY - r.top }, view, size, z, angle), size);
  };
  const onPointerDown = (e: ReactPointerEvent) => {
    if (e.button !== 0 || !text) return;
    e.stopPropagation(); // not a pan
    e.currentTarget.setPointerCapture(e.pointerId);
    dragging.current = true;
    const word = wordAt(e, text);
    setRange((r) => ({ from: e.shiftKey && r ? r.from : word, to: word }));
  };
  const onPointerMove = (e: ReactPointerEvent) => {
    if (!dragging.current || !text) return;
    e.stopPropagation();
    const to = wordAt(e, text);
    setRange((r) => (r && r.to !== to ? { from: r.from, to } : r));
  };
  const endDrag = () => {
    dragging.current = false;
  };

  const sheet = text && textSheet(text, nat);
  const base = sheet && layerStyle(view, sheet.size, 0, z);
  const selected = text && range ? Math.abs(range.to - range.from) + 1 : 0;
  return (
    <>
      <div className="text-layer" ref={layer}>
        {text && sheet && base && (
          <div className="text-sheet" role="group" aria-label="Text in the picture" style={{ ...base, transform: `${base.transform} rotate(${sheet.angle}deg)` }}>
            {text.lines.map((line, i) => (
              <div
                key={i}
                className="text-line"
                role="img"
                aria-label={line.map((w) => w.text).join(" ")}
                style={place(lineBox(line))}
                onPointerDown={onPointerDown}
                onPointerMove={onPointerMove}
                onPointerUp={endDrag}
                onPointerCancel={endDrag}
                onClick={(e) => e.stopPropagation()}
                onDoubleClick={(e) => {
                  e.stopPropagation(); // not a zoom
                  setRange(lineRange(text, wordAt(e, text)));
                }}
              />
            ))}
            {range && selectionBoxes(text, range).map((b, i) => <div key={`s${i}`} className="text-selected" style={place(b)} />)}
          </div>
        )}
      </div>
      <div
        className="slideshow-note text-note"
        onPointerDown={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
        onDoubleClick={(e) => e.stopPropagation()}
      >
        <span role="status">
          {!text ? "Reading the text…" : selected === 0 ? "Drag over the text to select" : `${selected} ${selected === 1 ? "word" : "words"} selected`}
        </span>
        {text && (
          <button type="button" className="btn" title="Copy (Ctrl+C)" onMouseDown={keepFocus} onClick={copy}>
            {range ? "Copy" : "Copy all"}
          </button>
        )}
        <button type="button" className="btn" title="Done (Esc)" onMouseDown={keepFocus} onClick={onEnd}>
          Done
        </button>
      </div>
    </>
  );
}
