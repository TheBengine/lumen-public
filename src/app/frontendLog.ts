import { logFrontend } from "../lib/shellApi";

/** One log line from console arguments: errors with their stack, objects as JSON. */
export function formatLogArgs(args: readonly unknown[]): string {
  return args
    .map((a) => {
      if (a instanceof Error) return a.stack ?? `${a.name}: ${a.message}`;
      if (typeof a === "string") return a;
      try {
        return JSON.stringify(a) ?? String(a);
      } catch {
        // Circular objects cannot be JSON; their string form still says what they are.
        return String(a);
      }
    })
    .join(" ");
}

let installed = false;

/**
 * Sends console.error and console.warn, uncaught errors and unhandled promise rejections to the
 * log file as well (the release build has no console). Call once at start.
 */
export function installFrontendLog() {
  if (installed) return;
  installed = true;
  const original = { error: console.error.bind(console), warn: console.warn.bind(console) };
  const send = (level: "error" | "warn", args: unknown[]) => {
    logFrontend(level, formatLogArgs(args)).catch((e) => original.error("log_frontend failed", e));
  };
  console.error = (...args: unknown[]) => {
    original.error(...args);
    send("error", args);
  };
  console.warn = (...args: unknown[]) => {
    original.warn(...args);
    send("warn", args);
  };
  window.addEventListener("error", (e) => {
    send("error", [`uncaught: ${e.message} at ${e.filename}:${e.lineno}:${e.colno}`, e.error ?? ""]);
  });
  window.addEventListener("unhandledrejection", (e) => send("error", ["unhandled rejection:", e.reason]));
}
