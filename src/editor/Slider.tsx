import { useEffect, useId, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { snapDetent } from "./session";

interface Props {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  /** The value as shown next to the label. */
  format(v: number): string;
  /** While moving. */
  onLive(v: number): void;
  /** On release (the native `change`), after a typed value, a wheel turn or a double-click reset: one undo step. */
  onCommit(): void;
  /** Double-click sets this value. Omit to disable. */
  resetTo?: number;
  /** Double-click calls this instead of setting `resetTo` (a reset that is not a value). */
  onReset?(): void;
  /** Pointer drags within this distance of 0 snap to 0 (keyboard steps are exact). */
  detent?: number;
  disabled?: boolean;
  /** A drag (pointer or Shift fine drag) started (true) or ended (false). */
  onDrag?(dragging: boolean): void;
}

/** Shift+drag moves the value this many times slower than the pointer. */
export const FINE_FACTOR = 10;
/** A wheel turn is committed (one undo step) once the wheel has been still this long. */
const WHEEL_COMMIT_MS = 400;

/** `v` clamped to min..max and rounded to the step grid (from min). */
export function quantize(v: number, min: number, max: number, step: number): number {
  const q = Math.round((v - min) / step) * step + min;
  const clamped = Math.min(max, Math.max(min, q));
  // Trim float noise (0.30000000000000004) to the step's decimals.
  const decimals = Math.max(0, -Math.floor(Math.log10(step) + 1e-9));
  return Number(clamped.toFixed(Math.min(10, decimals)));
}

/** A typed value ("−12", "+3.5", "12 %", "4,5") as a number, or null when it is not one. */
export function parseTyped(text: string): number | null {
  const t = text.trim().replace(/−/g, "-").replace(",", ".").replace(/[^0-9.+-]/g, "");
  if (!/^[+-]?(\d+\.?\d*|\.\d+)$/.test(t)) return null;
  return Number(t);
}

/**
 * A thin labelled range slider with its value as text. Click the value to type one (Enter sets,
 * Escape reverts); the wheel steps a focused slider; Shift+drag moves it 10 times finer.
 */
export default function Slider(p: Props) {
  const { label, value, min, max, step, format, onLive, onCommit, resetTo, onReset, detent, disabled, onDrag } = p;
  const id = useId();
  const ref = useRef<HTMLInputElement>(null);
  const dragging = useRef(false);
  const live = useRef(p);
  live.current = p;
  const [typing, setTyping] = useState<string | null>(null);
  const fine = useRef<{ pointerId: number; x: number; start: number; width: number } | null>(null);

  // React's onChange is the native `input` event; the native `change` fires once per release.
  useEffect(() => {
    const el = ref.current!;
    const onChange = () => {
      if (dragging.current) live.current.onDrag?.(false);
      dragging.current = false;
      live.current.onCommit();
    };
    el.addEventListener("change", onChange);
    // Wheel over the focused slider: one step per notch, committed when the wheel rests. A
    // non-passive listener, so the panel does not scroll instead.
    let timer = 0;
    const onWheel = (e: WheelEvent) => {
      const s = live.current;
      if (document.activeElement !== el || s.disabled || e.deltaY === 0) return;
      e.preventDefault();
      const next = quantize(s.value + (e.deltaY < 0 ? s.step : -s.step), s.min, s.max, s.step);
      if (next !== s.value) s.onLive(next);
      window.clearTimeout(timer);
      timer = window.setTimeout(() => live.current.onCommit(), WHEEL_COMMIT_MS);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      el.removeEventListener("change", onChange);
      el.removeEventListener("wheel", onWheel);
      if (timer) {
        window.clearTimeout(timer);
        live.current.onCommit();
      }
    };
  }, []);

  const onPointerDown = (e: PointerEvent<HTMLInputElement>) => {
    if (e.shiftKey && e.button === 0) {
      // Fine drag: the thumb does not jump to the pointer; it moves 1/10 of the pointer's way.
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      e.currentTarget.focus();
      fine.current = { pointerId: e.pointerId, x: e.clientX, start: value, width: e.currentTarget.getBoundingClientRect().width || 1 };
      onDrag?.(true);
      return;
    }
    dragging.current = true;
    onDrag?.(true);
  };
  const onPointerMove = (e: PointerEvent<HTMLInputElement>) => {
    const f = fine.current;
    if (!f || f.pointerId !== e.pointerId) return;
    const v = quantize(f.start + ((e.clientX - f.x) / f.width) * (max - min) / FINE_FACTOR, min, max, step);
    if (v !== value) onLive(v);
  };
  const endFine = (e: PointerEvent<HTMLInputElement>) => {
    const f = fine.current;
    if (!f || f.pointerId !== e.pointerId) return;
    fine.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    onDrag?.(false);
    onCommit();
  };

  /**
   * The typing already ended (Enter set the value, or Escape reverted it). Moving focus back to the
   * range blurs the text field before React re-renders, and that blur must not finish it again.
   */
  const typingEnded = useRef(false);
  const startTyping = () => {
    if (disabled) return;
    typingEnded.current = false;
    setTyping(String(value));
  };
  const finishTyping = (commit: boolean) => {
    if (typing === null || typingEnded.current) return;
    typingEnded.current = true;
    const n = commit ? parseTyped(typing) : null;
    setTyping(null);
    if (n === null) return;
    const v = quantize(n, min, max, step);
    if (v !== value) onLive(v);
    onCommit();
  };
  const onTypeKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      finishTyping(true);
      ref.current?.focus();
    } else if (e.key === "Escape") {
      e.preventDefault();
      finishTyping(false);
      ref.current?.focus();
    }
  };

  return (
    <div className="slider">
      <label htmlFor={id}>
        <span>{label}</span>
        {typing === null ? (
          <button
            type="button"
            className="slider-value"
            disabled={disabled}
            aria-label={`${label}: ${format(value)}. Type a value`}
            title="Type a value"
            onClick={startTyping}
          >
            {format(value)}
          </button>
        ) : (
          <input
            className="slider-type"
            autoFocus
            inputMode="decimal"
            aria-label={`${label} value`}
            value={typing}
            onChange={(e) => setTyping(e.target.value)}
            onKeyDown={onTypeKey}
            onBlur={() => finishTyping(true)}
          />
        )}
      </label>
      <input
        ref={ref}
        id={id}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={endFine}
        onPointerCancel={endFine}
        onKeyDown={() => (dragging.current = false)}
        onChange={(e) => {
          if (fine.current) return;
          const v = Number(e.target.value);
          onLive(detent && dragging.current ? snapDetent(v, detent) : v);
        }}
        onDoubleClick={
          onReset
            ? onReset
            : resetTo === undefined
              ? undefined
              : () => {
                  onLive(resetTo);
                  onCommit();
                }
        }
      />
    </div>
  );
}

/** "+12", "−12", "0" for a signed percentage. */
export const signed = (v: number) => (v > 0 ? `+${v}` : v < 0 ? `−${-v}` : "0");
