import { useEffect, useRef, useState } from "react";
import { cancelFileJob, onFileJob, type FileJob } from "./api";
import { cancelLabel, jobFraction, jobLine } from "./jobText";
import "./fileops.css";

/** A job that ends sooner than this never shows the strip (no flicker for quick moves). */
const SHOW_AFTER_MS = 400;

interface Props {
  /** File operations queued behind the running one. */
  waiting: number;
  onMessage(text: string, error?: boolean): void;
}

/**
 * The running file operation, bottom left: "Copying 12 of 340 to Ferie · 85 MB/s · 2 min left",
 * a thin progress bar and Cancel (also Esc while the strip has focus). Screen readers hear the
 * job once when the strip shows ("Copying to Ferie"); the line that changes up to 10 times a
 * second and the bar sit outside the live region (the toast announces the end).
 */
export default function FileJobs({ waiting, onMessage }: Props) {
  const [job, setJob] = useState<FileJob | null>(null);
  const [visible, setVisible] = useState(false);
  const shownFor = useRef<number | null>(null);
  const timer = useRef<number | undefined>(undefined);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let live = true;
    onFileJob((j) => {
      if (j.state !== "running") {
        setJob((cur) => (cur?.id === j.id ? null : cur));
        if (shownFor.current === j.id) {
          shownFor.current = null;
          window.clearTimeout(timer.current);
          setVisible(false);
        }
        return;
      }
      setJob(j);
      if (shownFor.current !== j.id) {
        shownFor.current = j.id;
        setVisible(false);
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => setVisible(true), SHOW_AFTER_MS);
      }
    }).then(
      (u) => (live ? (unlisten = u) : u()),
      (e) => console.error("listening for file progress failed", e),
    );
    return () => {
      live = false;
      unlisten?.();
      window.clearTimeout(timer.current);
    };
  }, []);

  // Always rendered, so the announcement is a change inside an existing live region.
  const announce = (
    <span className="file-jobs-announce" role="status">
      {job && visible ? job.label : ""}
    </span>
  );
  if (!job || !visible) return <>{announce}</>;
  const cancel = () =>
    cancelFileJob(job.id).catch((e) => {
      console.error("cancel_file_job failed", e);
      onMessage("Couldn't cancel the file operation.", true);
    });
  const pct = Math.round(jobFraction(job) * 100);
  return (
    <>
      {announce}
      <div
        className="file-jobs"
        role="group"
        aria-label={job.label}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            void cancel();
          }
        }}
      >
        <div className="file-jobs-row">
          <span className="file-jobs-text">
            {jobLine(job)}
            {waiting > 0 && <span className="file-jobs-waiting">{` · ${waiting} more waiting`}</span>}
          </span>
          <button
            type="button"
            className="btn icon file-jobs-cancel"
            aria-label={cancelLabel(job)}
            title="Cancel"
            onClick={() => void cancel()}
          >
            <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
              <path d="M4 4l8 8M12 4l-8 8" strokeLinecap="round" />
            </svg>
          </button>
        </div>
        <div className="file-jobs-bar" role="progressbar" aria-label="Progress" aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct}>
          <span style={{ width: `${pct}%` }} />
        </div>
      </div>
    </>
  );
}
