//! The folder views that are open in the window. A view is one folder pane on screen: a tab shows
//! one, or two side by side. The web layer names them (`view` in the commands); Rust keeps, per
//! view, the open folder (the allow list), the waiting thumbnail work (`ThumbQueue`) and the
//! folder watcher, so two panes are open at once and a tab switch touches only the views that
//! come and go.
//!
//! A tab in the background is suspended: its folders stay readable (its pictures must be there
//! the moment it returns), but it holds no watcher and no thumbnail work. Coming back lists the
//! folder again.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

/// The view start-up opens before the web layer has loaded (`startup_state`); the web layer gives
/// this id to the pane that shows the result.
pub const BOOT_VIEW: &str = "v0";

#[derive(Default)]
struct Inner {
    /// The last open number handed out (over all views).
    last: u64,
    /// The newest open of each view; a view that is closed or suspended has none.
    current: HashMap<String, u64>,
}

/// Which open of each view is the newest one. Opening a folder takes time (the listing, then the
/// watcher and the background thumbnails on a thread), and the user may open another folder in
/// the same view, or close the view, meanwhile: only the newest open of a view may change what the
/// view owns. Those changes run inside `if_current` / `end`, which exclude each other, so a view
/// can never be set up again after it was closed.
#[derive(Default)]
pub struct OpenViews {
    inner: Mutex<Inner>,
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl OpenViews {
    pub fn new() -> OpenViews {
        OpenViews::default()
    }

    /// A new open of `view` starts: older ones of that view are superseded. Other views are not.
    pub fn begin(&self, view: &str) -> u64 {
        let mut inner = lock(&self.inner);
        inner.last += 1;
        let seq = inner.last;
        inner.current.insert(view.to_string(), seq);
        seq
    }

    /// Whether open number `seq` is still the newest of `view` (a look, for work that only reads).
    pub fn is_current(&self, view: &str, seq: u64) -> bool {
        lock(&self.inner).current.get(view) == Some(&seq)
    }

    /// Runs `f` if open number `seq` is still the newest of `view`, and keeps the view from being
    /// opened again or closed until `f` returns. Keep `f` short: it must not list folders.
    pub fn if_current<R>(&self, view: &str, seq: u64, f: impl FnOnce() -> R) -> Option<R> {
        let inner = lock(&self.inner);
        (inner.current.get(view) == Some(&seq)).then(f)
    }

    /// `view` is closed or suspended: every open of it still in progress is superseded, and `f`
    /// (which takes away what the view owns) runs before any other open can interleave.
    pub fn end<R>(&self, view: &str, f: impl FnOnce() -> R) -> R {
        let mut inner = lock(&self.inner);
        inner.current.remove(view);
        f()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_open_supersedes_only_its_own_view() {
        let views = OpenViews::new();
        let left = views.begin("left");
        let right = views.begin("right");
        assert!(views.is_current("left", left) && views.is_current("right", right));
        let left2 = views.begin("left");
        assert!(!views.is_current("left", left), "the older open of the same view");
        assert!(views.is_current("left", left2));
        assert!(views.is_current("right", right), "another view is not disturbed");
        assert_eq!(views.if_current("left", left, || 1), None);
        assert_eq!(views.if_current("left", left2, || 1), Some(1));
    }

    #[test]
    fn a_closed_view_cannot_be_set_up_again() {
        let views = OpenViews::new();
        let seq = views.begin("tab");
        assert_eq!(views.end("tab", || "closed"), "closed");
        assert!(!views.is_current("tab", seq));
        assert_eq!(views.if_current("tab", seq, || ()), None, "a slow setup of the closed view");
        // Opening it again is a new open with a new number.
        let again = views.begin("tab");
        assert_ne!(again, seq);
        assert!(views.is_current("tab", again));
    }
}
