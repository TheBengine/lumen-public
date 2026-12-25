import { useEffect, useId, useRef, useState, type ReactNode, type RefObject } from "react";

const FOCUSABLE = 'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])';

interface Props {
  title: string;
  /** Esc. */
  onEscape(): void;
  /** Takes focus on open; otherwise the first focusable element does. */
  initialFocus?: RefObject<HTMLElement | null>;
  className?: string;
  /** Sees every key first; returns true when it handled it (e.g. "?" closing the shortcut overview). */
  onKey?(e: React.KeyboardEvent): boolean;
  children: ReactNode;
}

/** A modal dialog on `--surface-2`: focus is trapped inside and goes back where it was on close. */
export default function Dialog({ title, onEscape, initialFocus, className, onKey, children }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const [returnTo] = useState(() => document.activeElement as HTMLElement | null);

  useEffect(() => {
    const first = initialFocus?.current ?? ref.current?.querySelector<HTMLElement>(FOCUSABLE);
    first?.focus({ preventScroll: true });
    return () => {
      // The element focus came from can be gone (a menu item, a tile that was moved away): the
      // grid takes the keys then, so arrows, Delete and F2 keep working without a click.
      const back = returnTo && returnTo.isConnected !== false ? returnTo : document.querySelector<HTMLElement>(".grid-scroll");
      back?.focus({ preventScroll: true });
    };
    // Focus on open only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const onKeyDown = (e: React.KeyboardEvent) => {
    // Modal: keys never reach the grid, the viewer or the app shortcuts.
    e.stopPropagation();
    if (onKey?.(e)) {
      e.preventDefault();
    } else if (e.key === "Escape") {
      e.preventDefault();
      onEscape();
    } else if (e.key === "Tab") {
      const list = [...(ref.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])];
      if (list.length === 0) return;
      const i = list.indexOf(document.activeElement as HTMLElement);
      const next = e.shiftKey ? (i <= 0 ? list.length - 1 : i - 1) : i < 0 || i === list.length - 1 ? 0 : i + 1;
      e.preventDefault();
      list[next].focus();
    }
  };

  return (
    <div className="dialog-scrim">
      <div
        ref={ref}
        className={className ? `dialog ${className}` : "dialog"}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onKeyDown={onKeyDown}
      >
        <h2 id={titleId} className="dialog-title">
          {title}
        </h2>
        {children}
      </div>
    </div>
  );
}
