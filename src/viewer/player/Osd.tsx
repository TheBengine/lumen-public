import { useCallback, useEffect, useRef, useState } from "react";

/** How long an on-screen message stays. */
export const OSD_MS = 1200;

/** The on-screen display: `show` puts a short message up for `OSD_MS`. */
export function useOsd() {
  const [text, setText] = useState<string | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const show = useCallback((t: string) => {
    setText(t);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setText(null), OSD_MS);
  }, []);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return { text, show };
}

/** A small pill at the top left ("Volume 60 %", "+5 s"); read out politely by screen readers. */
export default function Osd({ text }: { text: string | null }) {
  return (
    <div className="osd" role="status" aria-live="polite">
      {text && <span className="osd-pill">{text}</span>}
    </div>
  );
}
