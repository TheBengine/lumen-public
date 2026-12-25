use serde::Serialize;

#[derive(Debug, Clone, PartialEq, thiserror::Error, Serialize)]
#[serde(tag = "kind", content = "message")]
pub enum MediaError {
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Access denied: {0}")]
    AccessDenied(String),
    #[error("Unsupported format: {0}")]
    Unsupported(String),
    #[error("HEIF Image Extensions are not installed")]
    HeifExtensionMissing,
    #[error("Raw Image Extension is not installed")]
    RawExtensionMissing,
    #[error("Could not decode: {0}")]
    Decode(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("The disk is full")]
    DiskFull,
    #[error("In use by another program: {0}")]
    InUse(String),
    /// Only in the cloud, and not worth a download nobody asked for (see cloud.rs).
    #[error("Not downloaded: {0}")]
    OnlineOnly(String),
}

/// Win32 ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION: another program has the file open.
pub(crate) fn is_in_use(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32 | 33))
}

impl From<std::io::Error> for MediaError {
    fn from(e: std::io::Error) -> Self {
        if is_in_use(&e) {
            return MediaError::InUse(e.to_string());
        }
        match e.kind() {
            std::io::ErrorKind::NotFound => MediaError::NotFound(e.to_string()),
            std::io::ErrorKind::PermissionDenied => MediaError::AccessDenied(e.to_string()),
            std::io::ErrorKind::StorageFull => MediaError::DiskFull,
            _ => MediaError::Io(e.to_string()),
        }
    }
}

impl From<rusqlite::Error> for MediaError {
    fn from(e: rusqlite::Error) -> Self {
        MediaError::Io(format!("database: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_tagged() {
        let v = serde_json::to_value(MediaError::NotFound("x".into())).unwrap();
        assert_eq!(v["kind"], "NotFound");
        assert_eq!(v["message"], "x");
    }

    #[test]
    fn io_mapping() {
        let e: MediaError = std::io::Error::from(std::io::ErrorKind::NotFound).into();
        assert!(matches!(e, MediaError::NotFound(_)));
        let e: MediaError = std::io::Error::from(std::io::ErrorKind::PermissionDenied).into();
        assert!(matches!(e, MediaError::AccessDenied(_)));
        let e: MediaError = std::io::Error::from(std::io::ErrorKind::Other).into();
        assert!(matches!(e, MediaError::Io(_)));
        let e: MediaError = std::io::Error::from(std::io::ErrorKind::StorageFull).into();
        assert_eq!(e, MediaError::DiskFull);
    }

    #[test]
    fn sharing_and_lock_violations_are_in_use() {
        for code in [32, 33] {
            let e: MediaError = std::io::Error::from_raw_os_error(code).into();
            assert!(matches!(e, MediaError::InUse(_)), "{code}: {e:?}");
            let e = crate::edit::output::io_error(std::io::Error::from_raw_os_error(code), "move", r"C:\a.jpg".as_ref());
            assert!(matches!(&e, MediaError::InUse(m) if m.contains("a.jpg")), "{code}: {e:?}");
        }
        let v = serde_json::to_value(MediaError::InUse("x".into())).unwrap();
        assert_eq!(v, serde_json::json!({ "kind": "InUse", "message": "x" }));
    }

    #[test]
    fn disk_full_serializes_without_message() {
        let v = serde_json::to_value(MediaError::DiskFull).unwrap();
        assert_eq!(v, serde_json::json!({ "kind": "DiskFull" }));
    }
}
