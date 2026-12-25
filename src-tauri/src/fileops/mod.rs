//! Operations on the user's files and folders: move, copy, rename, delete and undo, with a
//! conflict policy, per-item results and progress.

use serde::{Deserialize, Serialize};

use crate::error::MediaError;

pub mod drag_out;
pub mod clip_image;
pub mod clipboard;
pub mod ahead;
pub mod compare;
pub mod cut_watch;
pub mod jobs;
pub mod journal;
pub mod recycle;
pub mod rename;
pub mod shell;
pub mod transfer;

pub use transfer::{copy_files, move_files, validate_target_dir, Transfer};

/// What to do when the target folder already has a file of the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictPolicy {
    /// Report the clash and leave both files alone.
    Ask,
    /// Use the next free `name (2).ext`, `name (3).ext`, …
    KeepBoth,
    Skip,
    /// Send the existing file to the Recycle Bin, then put this one in its place.
    Replace,
    /// "For all remaining": skip a file that is byte for byte the existing one, keep both otherwise.
    SkipIdentical,
    /// Replace when this file is newer than the existing one, skip otherwise.
    ReplaceIfNewer,
    /// Replace when this file is larger than the existing one, skip otherwise.
    ReplaceIfLarger,
}

impl ConflictPolicy {
    /// The plain policy for one clash: the "for all remaining" rules look at both files. A clash of
    /// folders is never replaced by a rule (that would merge them): kept both or skipped.
    pub fn for_clash(self, src: &std::path::Path, src_meta: &std::fs::Metadata, existing: &std::path::Path, existing_meta: &std::fs::Metadata) -> ConflictPolicy {
        use ConflictPolicy::*;
        let files = src_meta.is_file() && existing_meta.is_file();
        match self {
            Ask | KeepBoth | Skip | Replace => self,
            SkipIdentical => {
                let same = files
                    && src_meta.len() == existing_meta.len()
                    && src_meta.len() <= compare::IDENTICAL_UP_TO
                    && compare::same_bytes(src, existing).unwrap_or_else(|e| {
                        eprintln!("lumen: could not compare {} with {}: {e}", src.display(), existing.display());
                        false
                    });
                if same {
                    Skip
                } else {
                    KeepBoth
                }
            }
            ReplaceIfNewer => match (src_meta.modified(), existing_meta.modified()) {
                (Ok(a), Ok(b)) if files && a > b => Replace,
                _ => Skip,
            },
            ReplaceIfLarger => {
                if files && src_meta.len() > existing_meta.len() {
                    Replace
                } else {
                    Skip
                }
            }
        }
    }
}

/// The outcome for one file of a batch.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum FileResult {
    Done { from: String, to: String },
    Conflict { from: String, existing: String },
    /// Left alone: by the policy, because it is already there, or for `reason` ("cancelled", …).
    Skipped {
        from: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Failed { from: String, error: MediaError },
    /// Sent to the Recycle Bin, or deleted for good on a drive without one (`recycle_files` only).
    Recycled { from: String },
}

impl FileResult {
    pub fn skipped(from: impl Into<String>) -> Self {
        FileResult::Skipped { from: from.into(), reason: None }
    }

    pub fn skipped_because(from: impl Into<String>, reason: &str) -> Self {
        FileResult::Skipped { from: from.into(), reason: Some(reason.to_string()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fileops_result_and_policy_wire_format() {
        let v = serde_json::to_value(FileResult::Done { from: "a".into(), to: "b".into() }).unwrap();
        assert_eq!(v, serde_json::json!({ "status": "done", "from": "a", "to": "b" }));
        let v = serde_json::to_value(FileResult::Conflict { from: "a".into(), existing: "b".into() }).unwrap();
        assert_eq!(v, serde_json::json!({ "status": "conflict", "from": "a", "existing": "b" }));
        let v = serde_json::to_value(FileResult::Recycled { from: "a".into() }).unwrap();
        assert_eq!(v, serde_json::json!({ "status": "recycled", "from": "a" }));
        let v = serde_json::to_value(FileResult::skipped("a")).unwrap();
        assert_eq!(v, serde_json::json!({ "status": "skipped", "from": "a" }));
        let v = serde_json::to_value(FileResult::skipped_because("a", "cancelled")).unwrap();
        assert_eq!(v, serde_json::json!({ "status": "skipped", "from": "a", "reason": "cancelled" }));
        let v = serde_json::to_value(FileResult::Failed { from: "a".into(), error: MediaError::InUse("x".into()) })
            .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "status": "failed", "from": "a", "error": { "kind": "InUse", "message": "x" } })
        );
        let p: Vec<ConflictPolicy> = serde_json::from_str(r#"["ask","keepBoth","skip","replace"]"#).unwrap();
        assert_eq!(p, [ConflictPolicy::Ask, ConflictPolicy::KeepBoth, ConflictPolicy::Skip, ConflictPolicy::Replace]);
        let p: Vec<ConflictPolicy> = serde_json::from_str(r#"["skipIdentical","replaceIfNewer","replaceIfLarger"]"#).unwrap();
        assert_eq!(p, [ConflictPolicy::SkipIdentical, ConflictPolicy::ReplaceIfNewer, ConflictPolicy::ReplaceIfLarger]);
    }
}
