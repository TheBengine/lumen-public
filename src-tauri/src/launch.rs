use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What Lumen was asked to open on the command line (Explorer "Open in Lumen", file association,
/// or a second instance forwarded by the single-instance plugin).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LaunchTarget {
    Folder { folder: String },
    File {
        folder: String,
        file: String,
        /// Where a video starts, from `--start=<seconds>`.
        #[serde(rename = "startMs", default, skip_serializing_if = "Option::is_none")]
        start_ms: Option<u64>,
    },
}

/// First existing path after argv[0]; flag-like arguments (`-x`, `--foo`) are skipped.
/// A file yields its parent folder plus the file itself.
/// `--start=<seconds>` tells where a video starts.
/// Relative paths resolve against the current directory; separators are normalised to `\`.
pub fn parse_launch_args(args: &[String]) -> Option<LaunchTarget> {
    let mut target = args.iter().skip(1).filter(|a| !a.starts_with('-')).find_map(|a| target_for(a))?;
    if let LaunchTarget::File { start_ms, .. } = &mut target {
        *start_ms = args.iter().skip(1).find_map(|a| start_time(a));
    }
    Some(target)
}

fn start_time(arg: &str) -> Option<u64> {
    let seconds: f64 = arg.strip_prefix("--start=")?.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then_some((seconds * 1000.0).round() as u64)
}

pub(crate) fn target_for(arg: &str) -> Option<LaunchTarget> {
    // `"C:\"` reaches argv as `C:"` (the backslash escapes the quote), so drop stray quotes.
    let mut cleaned = arg.trim_end_matches('"').replace('/', "\\");
    if cleaned.is_empty() {
        return None;
    }
    // A bare `C:` means "the current folder of drive C" to Windows; the user meant the root.
    if is_bare_drive(&cleaned) {
        cleaned.push('\\');
    }
    let path = std::path::absolute(Path::new(&cleaned)).ok()?;
    let md = std::fs::metadata(&path).ok()?;
    if md.is_dir() {
        Some(LaunchTarget::Folder { folder: display(&path) })
    } else {
        let folder = path.parent()?;
        Some(LaunchTarget::File { folder: display(folder), file: display(&path), start_ms: None })
    }
}

/// Replaces `%NAME%` with the environment variable's value (as Explorer's address bar does);
/// unknown names stay as they are.
pub fn expand_env(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// What a typed or pasted address means: a folder, or a file (open its folder, select it).
/// Quotes around the text and `%VAR%` are handled; None when nothing exists there.
pub fn resolve_location(text: &str) -> Option<LaunchTarget> {
    let t = text.trim().trim_matches('"');
    if t.is_empty() {
        return None;
    }
    target_for(&expand_env(t))
}

/// Folders whose path starts with what was typed: `C:\Us` gives `C:\Users`, `C:\Users\` every
/// folder in it. Case-insensitive, natural order, at most `limit`. A lone drive letter or nothing
/// gives the drives.
pub fn complete_folder(input: &str, limit: usize) -> Vec<String> {
    let s = expand_env(input.trim().trim_matches('"')).replace('/', "\\");
    let Some(cut) = s.rfind('\\') else {
        let want = s.to_lowercase();
        return crate::places::drive_roots().into_iter().filter(|d| d.to_lowercase().starts_with(&want)).take(limit).collect();
    };
    let (dir, partial) = (&s[..=cut], s[cut + 1..].to_lowercase());
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            // Typing goes through folders that do not exist yet: nothing to suggest.
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("lumen: completing {dir}: {e}");
            }
            return Vec::new();
        }
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|item| {
            let name = item.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&partial)
                && crate::scan::dir_entry_metadata(item).map(|md| md.is_dir() && !crate::scan::is_left_out(&md)).unwrap_or(false)
        })
        .map(|item| item.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| crate::scan::natural_cmp(a, b));
    names.into_iter().take(limit).map(|n| format!("{dir}{n}")).collect()
}

/// `C:` (a drive letter and colon, nothing else).
fn is_bare_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Path as a string without a trailing separator, except for drive roots (`C:\`).
pub(crate) fn display(p: &Path) -> String {
    let s = p.to_string_lossy();
    let trimmed = s.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    }
}

/// Resolves a second instance's arguments against that instance's working directory
/// (argv[0] is left untouched).
pub fn resolve_args(args: &[String], cwd: &str) -> Vec<String> {
    let base = PathBuf::from(cwd);
    args.iter()
        .enumerate()
        .map(|(i, a)| {
            if i == 0 || a.starts_with('-') || cwd.is_empty() {
                a.clone()
            } else {
                base.join(a.trim_end_matches('"').replace('/', "\\")).to_string_lossy().into_owned()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn args(rest: &[&str]) -> Vec<String> {
        std::iter::once("lumen.exe").chain(rest.iter().copied()).map(String::from).collect()
    }

    fn s(p: &std::path::Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn folder_arg_gives_folder() {
        let dir = tempfile::tempdir().unwrap();
        let got = parse_launch_args(&args(&[&s(dir.path())]));
        assert_eq!(got, Some(LaunchTarget::Folder { folder: s(dir.path()) }));
    }

    #[test]
    fn file_arg_gives_file_with_parent() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("IMG_0001.JPG");
        fs::write(&file, b"x").unwrap();
        let got = parse_launch_args(&args(&[&s(&file)]));
        assert_eq!(got, Some(LaunchTarget::File { folder: s(dir.path()), file: s(&file), start_ms: None }));
    }

    #[test]
    fn nonexistent_arg_gives_none() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.jpg");
        assert_eq!(parse_launch_args(&args(&[&s(&missing)])), None);
    }

    #[test]
    fn no_args_gives_none() {
        assert_eq!(parse_launch_args(&args(&[])), None);
        assert_eq!(parse_launch_args(&[]), None);
    }

    #[test]
    fn flag_like_args_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let got = parse_launch_args(&args(&["--foo", &s(dir.path())]));
        assert_eq!(got, Some(LaunchTarget::Folder { folder: s(dir.path()) }));
    }

    #[test]
    fn start_time_follows_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mp4");
        fs::write(&file, b"x").unwrap();
        let at = |flag: &str| match parse_launch_args(&args(&[flag, &s(&file)])) {
            Some(LaunchTarget::File { start_ms, .. }) => start_ms,
            other => panic!("{other:?}"),
        };
        assert_eq!(at("--start=754.250"), Some(754_250));
        for bad in ["--start=", "--start=-3", "--start=nan", "--start=inf", "--begin=4"] {
            assert_eq!(at(bad), None, "{bad}");
        }
    }

    #[test]
    fn argv0_is_never_a_target() {
        let dir = tempfile::tempdir().unwrap();
        // Even when argv[0] is an existing path, it is skipped.
        let a = vec![s(dir.path())];
        assert_eq!(parse_launch_args(&a), None);
    }

    #[test]
    fn forward_slashes_are_normalised() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        fs::write(&file, b"x").unwrap();
        let slashed = s(&file).replace('\\', "/");
        let got = parse_launch_args(&args(&[&slashed]));
        assert_eq!(got, Some(LaunchTarget::File { folder: s(dir.path()), file: s(&file), start_ms: None }));
    }

    #[test]
    fn trailing_separator_and_stray_quote_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let got = parse_launch_args(&args(&[&format!("{}\\\"", s(dir.path()))]));
        assert_eq!(got, Some(LaunchTarget::Folder { folder: s(dir.path()) }));
    }

    #[test]
    fn drive_root_argument_opens_the_root() {
        // `lumen.exe "C:\"` arrives as `C:"`; the current folder of drive C must not be opened.
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let got = parse_launch_args(&args(&[&format!("{drive}\"")]));
        assert_eq!(got, Some(LaunchTarget::Folder { folder: format!("{drive}\\") }));
        let got = parse_launch_args(&args(&[&drive]));
        assert_eq!(got, Some(LaunchTarget::Folder { folder: format!("{drive}\\") }));
        assert!(is_bare_drive("d:") && !is_bare_drive("d:\\") && !is_bare_drive("1:") && !is_bare_drive("ab"));
    }

    #[test]
    fn environment_variables_expand() {
        std::env::set_var("LUMEN_TEST_DIR", "C:\\Data");
        assert_eq!(expand_env("%LUMEN_TEST_DIR%\\x"), "C:\\Data\\x");
        assert_eq!(expand_env("%NO_SUCH_LUMEN_VAR%\\x"), "%NO_SUCH_LUMEN_VAR%\\x");
        assert_eq!(expand_env("100% sure"), "100% sure");
        assert_eq!(expand_env("a%%b"), "a%%b");
    }

    #[test]
    fn typed_locations_resolve_to_folders_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("IMG 1.jpg");
        fs::write(&file, b"x").unwrap();
        assert_eq!(resolve_location(&format!("  \"{}\"  ", s(dir.path()))), Some(LaunchTarget::Folder { folder: s(dir.path()) }));
        assert_eq!(resolve_location(&s(&file)), Some(LaunchTarget::File { folder: s(dir.path()), file: s(&file), start_ms: None }));
        assert_eq!(resolve_location(&s(&dir.path().join("nope"))), None);
        assert_eq!(resolve_location("  "), None);
    }

    #[test]
    fn folder_completion_lists_matching_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["Photos 10", "photos 9", "Music"] {
            fs::create_dir(dir.path().join(n)).unwrap();
        }
        fs::write(dir.path().join("photos.txt"), b"x").unwrap();
        let base = s(dir.path());
        let got = complete_folder(&format!("{base}\\PHO"), 50);
        assert_eq!(got, [format!("{base}\\photos 9"), format!("{base}\\Photos 10")]);
        assert_eq!(complete_folder(&format!("{base}\\"), 2).len(), 2);
        assert_eq!(complete_folder(&format!("{base}/mu"), 50), [format!("{base}\\Music")]);
        assert!(complete_folder(&format!("{base}\\missing\\x"), 50).is_empty());
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        assert!(complete_folder(&drive[..1], 50).contains(&format!("{drive}\\")));
    }

    #[test]
    fn drive_root_keeps_its_separator() {
        assert_eq!(display(std::path::Path::new("C:\\")), "C:\\");
        assert_eq!(display(std::path::Path::new("C:\\a\\")), "C:\\a");
    }

    #[test]
    fn relative_args_resolve_against_given_cwd() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("b.jpg"), b"x").unwrap();
        let resolved = resolve_args(&args(&["--flag", "b.jpg"]), &s(dir.path()));
        assert_eq!(resolved[0], "lumen.exe");
        assert_eq!(resolved[1], "--flag");
        let got = parse_launch_args(&resolved);
        assert_eq!(
            got,
            Some(LaunchTarget::File { folder: s(dir.path()), file: s(&dir.path().join("b.jpg")), start_ms: None })
        );
    }

    #[test]
    fn serializes_tagged_camel_case() {
        let v = serde_json::to_value(LaunchTarget::File { folder: "C:\\a".into(), file: "C:\\a\\b.jpg".into(), start_ms: None })
            .unwrap();
        assert_eq!(v["type"], "file");
        assert_eq!(v["folder"], "C:\\a");
        assert_eq!(v["file"], "C:\\a\\b.jpg");
        let v = serde_json::to_value(LaunchTarget::Folder { folder: "C:\\a".into() }).unwrap();
        assert_eq!(v["type"], "folder");
    }
}
