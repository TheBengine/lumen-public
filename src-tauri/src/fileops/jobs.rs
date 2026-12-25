//! Progress and Cancel for long file operations (move, copy, paste, delete, undo).
//!
//! Every batch reports through a [`JobSink`]. The app's [`Job`] turns the reports into
//! `file-job` events (at most 10 per second) with counts, bytes, speed and time left, and can be
//! cancelled by id from another command while it runs. Tests use [`NoJob`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

/// What a running file operation reports. All counts are cumulative.
pub trait JobSink {
    /// The totals, once known: top-level items and the bytes that have to be copied.
    fn total(&self, items: u64, bytes: u64);
    /// Work on `path` starts.
    fn current(&self, path: &Path);
    /// `bytes` of the file being copied now have been written.
    fn file_bytes(&self, bytes: u64);
    /// A copied file is complete: its `bytes` count as done.
    fn add_bytes(&self, bytes: u64);
    /// `bytes` more of finished files count as done, while `writing` bytes of others are written
    /// (several files copied at once). One report, so the count never dips in between.
    fn copied(&self, bytes: u64, writing: u64) {
        self.add_bytes(bytes);
        self.file_bytes(writing);
    }
    /// A top-level item is finished (done, skipped or failed).
    fn item_done(&self);
    /// The user asked to stop.
    fn cancelled(&self) -> bool;
}

/// A sink that reports nothing and is never cancelled.
pub struct NoJob;

impl JobSink for NoJob {
    fn total(&self, _: u64, _: u64) {}
    fn current(&self, _: &Path) {}
    fn file_bytes(&self, _: u64) {}
    fn add_bytes(&self, _: u64) {}
    fn item_done(&self) {}
    fn cancelled(&self) -> bool {
        false
    }
}

/// The wire form of a job's state (`file-job` event).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobEvent {
    pub id: u64,
    /// "Copying to Ferie", "Moving to the Recycle Bin".
    pub label: String,
    pub items_done: u64,
    pub items_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// File name of the item being worked on.
    pub current: String,
    /// Smoothed over about 3 s; 0 until known.
    pub bytes_per_sec: u64,
    /// Seconds left, when it can be estimated.
    pub eta_sec: Option<u64>,
    /// "running", "done" or "cancelled".
    pub state: &'static str,
}

/// Events are sent at most this often while a job runs.
const EMIT_EVERY: Duration = Duration::from_millis(100);
/// Time constant of the speed average.
const SPEED_WINDOW_SECS: f64 = 3.0;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn running() -> &'static Mutex<HashMap<u64, Arc<AtomicBool>>> {
    static RUNNING: std::sync::OnceLock<Mutex<HashMap<u64, Arc<AtomicBool>>>> = std::sync::OnceLock::new();
    RUNNING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks the job `id` to stop; false when no such job runs.
pub fn cancel(id: u64) -> bool {
    match lock(running()).get(&id) {
        Some(flag) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

#[derive(Default)]
struct Counts {
    items_done: u64,
    items_total: u64,
    bytes_committed: u64,
    bytes_in_file: u64,
    bytes_total: u64,
    current: String,
    /// Speed average and the sample it was last updated from.
    speed: f64,
    sampled_at: Option<(Instant, u64)>,
    last_emit: Option<Instant>,
}

impl Counts {
    fn bytes_done(&self) -> u64 {
        self.bytes_committed + self.bytes_in_file
    }

    /// Updates the speed average from the bytes done at `now`.
    fn sample(&mut self, now: Instant) {
        let done = self.bytes_done();
        if let Some((at, before)) = self.sampled_at {
            let dt = now.duration_since(at).as_secs_f64();
            if dt <= 0.0 {
                return;
            }
            let rate = done.saturating_sub(before) as f64 / dt;
            let alpha = 1.0 - (-dt / SPEED_WINDOW_SECS).exp();
            self.speed = if self.speed == 0.0 { rate } else { self.speed + alpha * (rate - self.speed) };
        }
        self.sampled_at = Some((now, done));
    }

    fn event(&self, id: u64, label: &str, state: &'static str) -> JobEvent {
        let done = self.bytes_done();
        let eta_sec = (state == "running" && self.speed >= 1.0 && self.bytes_total > done)
            .then(|| ((self.bytes_total - done) as f64 / self.speed).ceil() as u64);
        JobEvent {
            id,
            label: label.to_string(),
            items_done: self.items_done,
            items_total: self.items_total,
            bytes_done: done,
            bytes_total: self.bytes_total,
            current: self.current.clone(),
            bytes_per_sec: self.speed.round() as u64,
            eta_sec,
            state,
        }
    }
}

type Emit = Box<dyn Fn(&JobEvent) + Send + Sync>;

/// A running file operation: registered for Cancel until dropped, which sends its final event.
pub struct Job {
    id: u64,
    label: String,
    cancel: Arc<AtomicBool>,
    counts: Mutex<Counts>,
    emit: Emit,
}

impl Job {
    pub fn start(label: impl Into<String>, emit: impl Fn(&JobEvent) + Send + Sync + 'static) -> Job {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        lock(running()).insert(id, cancel.clone());
        let job = Job { id, label: label.into(), cancel, counts: Mutex::new(Counts::default()), emit: Box::new(emit) };
        job.send(true);
        job
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Sends an event when `force`, or when the last one is old enough.
    fn send(&self, force: bool) {
        let now = Instant::now();
        let ev = {
            let mut c = lock(&self.counts);
            if !force && c.last_emit.is_some_and(|t| now.duration_since(t) < EMIT_EVERY) {
                return;
            }
            c.sample(now);
            c.last_emit = Some(now);
            c.event(self.id, &self.label, "running")
        };
        (self.emit)(&ev);
    }
}

impl JobSink for Job {
    fn total(&self, items: u64, bytes: u64) {
        {
            let mut c = lock(&self.counts);
            c.items_total = items;
            c.bytes_total = bytes;
        }
        self.send(true);
    }
    fn current(&self, path: &Path) {
        lock(&self.counts).current = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.send(false);
    }
    fn file_bytes(&self, bytes: u64) {
        lock(&self.counts).bytes_in_file = bytes;
        self.send(false);
    }
    fn add_bytes(&self, bytes: u64) {
        {
            let mut c = lock(&self.counts);
            c.bytes_committed += bytes;
            c.bytes_in_file = 0;
        }
        self.send(false);
    }
    fn copied(&self, bytes: u64, writing: u64) {
        {
            let mut c = lock(&self.counts);
            c.bytes_committed += bytes;
            c.bytes_in_file = writing;
        }
        self.send(false);
    }
    fn item_done(&self) {
        lock(&self.counts).items_done += 1;
        self.send(false);
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        lock(running()).remove(&self.id);
        let state = if self.cancelled() { "cancelled" } else { "done" };
        let ev = lock(&self.counts).event(self.id, &self.label, state);
        (self.emit)(&ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder() -> (Arc<Mutex<Vec<JobEvent>>>, impl Fn(&JobEvent) + Send + Sync + 'static) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        (log, move |e: &JobEvent| lock(&l).push(e.clone()))
    }

    #[test]
    fn jobs_report_counts_and_end_with_a_final_event() {
        let (log, emit) = recorder();
        let job = Job::start("Copying to Ferie", emit);
        let id = job.id();
        job.total(2, 300);
        job.current(Path::new(r"C:\a\IMG_1.jpg"));
        job.file_bytes(50);
        job.add_bytes(100);
        job.item_done();
        drop(job);
        let events = lock(&log).clone();
        let first = &events[0];
        assert_eq!((first.id, first.state, first.items_total), (id, "running", 0));
        let total = events.iter().find(|e| e.items_total == 2).expect("totals sent at once");
        assert_eq!(total.bytes_total, 300);
        let last = events.last().unwrap();
        assert_eq!(last.state, "done");
        assert_eq!((last.items_done, last.bytes_done, last.current.as_str()), (1, 100, "IMG_1.jpg"));
        assert_eq!(last.eta_sec, None);
        assert!(!cancel(id), "a finished job is no longer registered");
    }

    #[test]
    fn cancel_by_id_stops_only_that_job() {
        let (log, emit) = recorder();
        let a = Job::start("a", emit);
        let b = Job::start("b", |_| {});
        assert!(!a.cancelled() && !b.cancelled());
        assert!(cancel(a.id()));
        assert!(a.cancelled() && !b.cancelled());
        drop(a);
        assert_eq!(lock(&log).last().unwrap().state, "cancelled");
        assert!(!NoJob.cancelled());
    }

    #[test]
    fn events_are_throttled_and_speed_and_eta_follow_the_bytes() {
        let (log, emit) = recorder();
        let job = Job::start("x", emit);
        job.total(1, 1000);
        let before = lock(&log).len();
        for i in 0..100 {
            job.file_bytes(i);
        }
        assert!(lock(&log).len() - before <= 1, "at most one event per 100 ms");
        let mut c = Counts { bytes_total: 1000, ..Default::default() };
        let t0 = Instant::now();
        c.sample(t0);
        c.bytes_committed = 100;
        c.sample(t0 + Duration::from_secs(1));
        assert!((c.speed - 100.0).abs() < 1e-6, "{}", c.speed);
        assert_eq!(c.event(1, "x", "running").eta_sec, Some(9));
    }
}
