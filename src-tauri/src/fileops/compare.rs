//! The conflict question's comparison: both files' size, date and picture size, and whether they
//! are the same bytes, so the user does not replace blind (as in Explorer and Directory Opus).
//!
//! Only pairs a batch just reported as a conflict can be compared: the incoming file may come
//! from the clipboard and the existing one from a folder that is not open, neither of which is in
//! the allow list, so the batch itself vouches for the pair.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::Serialize;

use super::FileResult;
use crate::error::MediaError;

/// How many reported conflicts stay comparable (a paste of thousands of clashes, then the dialog).
const REMEMBERED: usize = 20_000;
/// Files up to this size are compared byte for byte; larger ones only by size and date.
pub const IDENTICAL_UP_TO: u64 = 512 * 1024 * 1024;

fn asked() -> &'static Mutex<VecDeque<(String, String)>> {
    static ASKED: std::sync::OnceLock<Mutex<VecDeque<(String, String)>>> = std::sync::OnceLock::new();
    ASKED.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn key(from: &str, existing: &str) -> (String, String) {
    (from.to_lowercase(), existing.to_lowercase())
}

/// Remembers the conflicts in `results` so the dialog may compare them.
pub fn note_conflicts(results: &[FileResult]) {
    let mut q = asked().lock().unwrap_or_else(|e| e.into_inner());
    for r in results {
        if let FileResult::Conflict { from, existing } = r {
            q.push_back(key(from, existing));
            if q.len() > REMEMBERED {
                q.pop_front();
            }
        }
    }
}

fn was_asked(from: &str, existing: &str) -> bool {
    let k = key(from, existing);
    asked().lock().unwrap_or_else(|e| e.into_inner()).iter().rev().any(|x| *x == k)
}

/// One side of a conflict.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Side {
    /// Bytes; for a folder, 0.
    pub size: u64,
    /// Last change, ms since 1970; null when unknown.
    pub modified_ms: Option<u64>,
    /// Picture size from the header (images only).
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub is_folder: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub incoming: Side,
    pub existing: Side,
    /// The same bytes (files of equal size up to 512 MB); false when unknown.
    pub identical: bool,
}

fn side(p: &Path) -> Result<Side, MediaError> {
    let v = crate::edit::output::verbatim(p).map_err(|e| crate::edit::output::io_error(e, "read", p))?;
    let meta = std::fs::metadata(&v).map_err(|e| crate::edit::output::io_error(e, "read", p))?;
    let modified_ms = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
    let dims = if meta.is_file() { crate::edit::export::header_size(p) } else { None };
    Ok(Side {
        size: if meta.is_file() { meta.len() } else { 0 },
        modified_ms,
        width: dims.map(|d| d.0),
        height: dims.map(|d| d.1),
        is_folder: meta.is_dir(),
    })
}

/// Whether two files hold the same bytes (stops at the first difference).
pub fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let mut ba = vec![0u8; 1 << 20];
    let mut bb = vec![0u8; 1 << 20];
    loop {
        let n = read_full(&mut fa, &mut ba)?;
        let m = read_full(&mut fb, &mut bb)?;
        if n != m || ba[..n] != bb[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn read_full(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// Compares a conflict the last batches reported; anything else is refused.
pub fn compare(from: &str, existing: &str) -> Result<Comparison, MediaError> {
    if !was_asked(from, existing) {
        return Err(MediaError::AccessDenied(format!("{from} and {existing} were not reported as a conflict")));
    }
    compare_unchecked(Path::new(from), Path::new(existing))
}

fn compare_unchecked(from: &Path, existing: &Path) -> Result<Comparison, MediaError> {
    let incoming = side(from)?;
    let existing_side = side(existing)?;
    let identical = !incoming.is_folder
        && !existing_side.is_folder
        && incoming.size == existing_side.size
        && incoming.size <= IDENTICAL_UP_TO
        && match (crate::edit::output::verbatim(from), crate::edit::output::verbatim(existing)) {
            (Ok(a), Ok(b)) => same_bytes(&a, &b).unwrap_or_else(|e| {
                eprintln!("lumen: could not compare {} with {}: {e}", from.display(), existing.display());
                false
            }),
            _ => false,
        };
    Ok(Comparison { incoming, existing: existing_side, identical })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn only_reported_conflicts_are_compared() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        fs::write(&a, b"same").unwrap();
        fs::write(&b, b"same").unwrap();
        assert!(matches!(compare(&s(&a), &s(&b)), Err(MediaError::AccessDenied(_))));
        note_conflicts(&[FileResult::Conflict { from: s(&a), existing: s(&b) }]);
        // Case does not matter on Windows.
        let c = compare(&s(&a).to_uppercase(), &s(&b)).unwrap();
        assert!(c.identical);
        assert_eq!(c.incoming.size, 4);
        assert!(c.existing.modified_ms.is_some());
    }

    #[test]
    fn same_size_different_bytes_are_not_identical() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        let mut big = vec![7u8; (1 << 20) + 10];
        fs::write(&a, &big).unwrap();
        *big.last_mut().unwrap() = 8;
        fs::write(&b, &big).unwrap();
        let c = compare_unchecked(&a, &b).unwrap();
        assert!(!c.identical);
        assert_eq!(c.incoming.size, c.existing.size);
        fs::write(&b, b"short").unwrap();
        assert!(!compare_unchecked(&a, &b).unwrap().identical);
    }

    #[test]
    fn folders_compare_by_date_only() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("A");
        let b = dir.path().join("B");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let c = compare_unchecked(&a, &b).unwrap();
        assert!(c.incoming.is_folder && c.existing.is_folder && !c.identical);
    }
}
