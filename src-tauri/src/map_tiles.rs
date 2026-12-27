//! The map pictures behind "Photos on map", from OpenStreetMap, following its tile usage policy
//! (https://operations.osmfoundation.org/policies/tiles/): only tiles on screen are asked for, Lumen
//! names itself, and a tile is kept as long as the server says and then only checked for changes.
//! No request carries anything about the photos or the person.

use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

use crate::error::MediaError;
use crate::photo_map::MAX_ZOOM;

/// Folder of the kept tiles under `%LOCALAPPDATA%\Lumen`.
pub const FOLDER: &str = "map";
pub const EXT: &str = "tile";
/// Kept tiles, enforced once per start in the background.
pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
/// How long a tile is used without asking when the server does not say.
const DEFAULT_AGE: u64 = 7 * 24 * 3600;
/// A tile is a few to some tens of KB; anything larger is not one.
const TILE_MAX: usize = 2 * 1024 * 1024;
const PNG: &[u8] = &[0x89, b'P', b'N', b'G'];

/// "z/x/y" of a tile that exists.
pub fn parse(s: &str) -> Option<(u8, u32, u32)> {
    let mut parts = s.split('/');
    let z = parts.next()?.parse::<u8>().ok().filter(|z| *z <= MAX_ZOOM)?;
    let mut index = || parts.next()?.parse::<u32>().ok().filter(|v| *v < 1 << z);
    let (x, y) = (index()?, index()?);
    parts.next().is_none().then_some((z, x, y))
}

/// A kept tile: one line with when it is asked for again and its ETag, then the PNG.
#[derive(Debug, Clone, PartialEq)]
struct Kept {
    fresh_until: u64,
    etag: String,
    png: Vec<u8>,
}

impl Kept {
    fn read(path: &Path) -> Option<Kept> {
        let bytes = std::fs::read(path).ok()?;
        let end = bytes.iter().position(|b| *b == b'\n')?;
        let (until, etag) = std::str::from_utf8(&bytes[..end]).ok()?.split_once(' ')?;
        let png = bytes[end + 1..].to_vec();
        png.starts_with(PNG).then(|| Kept { fresh_until: until.parse().unwrap_or(0), etag: etag.into(), png })
    }

    /// Written beside and renamed, so a half-written tile is never read.
    fn write(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension(format!("{:?}.part.{EXT}", std::thread::current().id()).replace(['(', ')'], ""));
        let mut f = std::fs::File::create(&tmp)?;
        let written = writeln!(f, "{} {}", self.fresh_until, self.etag).and_then(|_| f.write_all(&self.png));
        drop(f);
        written.and_then(|_| std::fs::rename(&tmp, path)).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }
}

/// What the server answered.
#[derive(Debug, Clone, PartialEq)]
struct Answer {
    status: u32,
    etag: Option<String>,
    cache_control: Option<String>,
    body: Vec<u8>,
}

fn max_age(cache_control: Option<&str>) -> u64 {
    cache_control
        .and_then(|c| c.split(',').find_map(|p| p.trim().strip_prefix("max-age=")?.parse().ok()))
        .unwrap_or(DEFAULT_AGE)
}

fn tile_with(dir: &Path, (z, x, y): (u8, u32, u32), now: u64, fetch: impl Fn(&str, Option<&str>) -> Result<Answer, MediaError>) -> Result<Vec<u8>, MediaError> {
    let path = dir.join(format!("{z}-{x}-{y}.{EXT}"));
    let kept = Kept::read(&path);
    if let Some(k) = kept.as_ref().filter(|k| k.fresh_until > now) {
        return Ok(k.png.clone());
    }
    let etag = kept.as_ref().map(|k| k.etag.as_str()).filter(|e| !e.is_empty());
    let new = fetch(&format!("/{z}/{x}/{y}.png"), etag).and_then(|a| {
        let until = now + max_age(a.cache_control.as_deref());
        match (a.status, &kept) {
            (200, _) if a.body.starts_with(PNG) => Ok(Kept { fresh_until: until, etag: a.etag.unwrap_or_default(), png: a.body }),
            (304, Some(k)) => Ok(Kept { fresh_until: until, ..k.clone() }),
            (s, _) => Err(MediaError::Io(format!("the map server answered {s}"))),
        }
    });
    match (new, kept) {
        (Ok(k), _) => {
            if let Err(e) = k.write(&path) {
                eprintln!("lumen: could not keep map tile {}: {e}", path.display());
            }
            Ok(k.png)
        }
        // Offline: an old tile is better than none.
        (Err(_), Some(old)) => Ok(old.png),
        (Err(e), None) => Err(e),
    }
}

/// The PNG of a tile, kept or fetched.
pub fn tile(dir: &Path, at: (u8, u32, u32)) -> Result<Vec<u8>, MediaError> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    tile_with(dir, at, now, fetch)
}

/// Removes the tiles kept longest ago until `max` bytes are left.
pub fn prune(dir: &Path, max: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let md = e.metadata().ok().filter(|m| m.is_file())?;
            Some((md.modified().ok()?, md.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= max {
            return;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => total -= len,
            Err(e) => eprintln!("lumen: could not remove map tile {}: {e}", path.display()),
        }
    }
}

/// A WinHTTP handle, closed when dropped.
struct Handle(*mut c_void);

// SAFETY: WinHTTP session and connection handles may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn new(h: *mut c_void) -> windows::core::Result<Handle> {
        if h.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        Ok(Handle(h))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from WinHTTP and is closed exactly once.
        if let Err(e) = unsafe { WinHttpCloseHandle(self.0) } {
            eprintln!("lumen: WinHttpCloseHandle failed: {e}");
        }
    }
}

/// The connection to the map server, closed before its session (fields drop in order).
struct Server {
    connection: Handle,
    _session: Handle,
}

fn connect() -> windows::core::Result<Server> {
    let agent = HSTRING::from(concat!("Lumen/", env!("CARGO_PKG_VERSION"), " (Windows photo viewer)"));
    // SAFETY: every string is NUL-terminated and outlives its call; the handles are checked.
    unsafe {
        let session = Handle::new(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        let ms = |s: u64| Duration::from_secs(s).as_millis() as i32;
        WinHttpSetTimeouts(session.0, ms(5), ms(5), ms(5), ms(10))?;
        // One connection for many tiles where the server can; an older Windows goes on without.
        if let Err(e) = WinHttpSetOption(Some(session.0), WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, Some(&WINHTTP_PROTOCOL_FLAG_HTTP2.to_ne_bytes())) {
            eprintln!("lumen: map: no HTTP/2: {e}");
        }
        WinHttpSetOption(Some(session.0), WINHTTP_OPTION_MAX_CONNS_PER_SERVER, Some(&4u32.to_ne_bytes()))?;
        let connection = Handle::new(WinHttpConnect(session.0, w!("tile.openstreetmap.org"), INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        Ok(Server { connection, _session: session })
    }
}

fn header(request: &Handle, which: u32) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: `len` is the buffer's size in bytes.
    unsafe { WinHttpQueryHeaders(request.0, which, PCWSTR::null(), Some(buf.as_mut_ptr().cast()), &mut len, std::ptr::null_mut()) }.ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize / 2]))
}

fn get(server: &Server, path: &str, etag: Option<&str>) -> windows::core::Result<Answer> {
    // SAFETY: as in `connect`; every buffer outlives the call it is given to.
    unsafe {
        let request = Handle::new(WinHttpOpenRequest(server.connection.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSetOption(Some(request.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&WINHTTP_DISABLE_COOKIES.to_ne_bytes()))?;
        let headers: Option<Vec<u16>> = etag.map(|e| format!("If-None-Match: {e}").encode_utf16().collect());
        WinHttpSendRequest(request.0, headers.as_deref(), None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let status = header(&request, WINHTTP_QUERY_STATUS_CODE).and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut got = 0u32;
            WinHttpReadData(request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut got)?;
            if got == 0 || body.len() > TILE_MAX {
                break;
            }
            body.extend_from_slice(&buf[..got as usize]);
        }
        Ok(Answer { status, etag: header(&request, WINHTTP_QUERY_ETAG), cache_control: header(&request, WINHTTP_QUERY_CACHE_CONTROL), body })
    }
}

fn fetch(path: &str, etag: Option<&str>) -> Result<Answer, MediaError> {
    static SERVER: OnceLock<Result<Server, String>> = OnceLock::new();
    let server = SERVER.get_or_init(|| connect().map_err(|e| e.to_string())).as_ref().map_err(|e| MediaError::Io(e.clone()))?;
    get(server, path, etag).map_err(|e| MediaError::Io(format!("the map server could not be reached: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn png(n: u8) -> Vec<u8> {
        [PNG, &[n]].concat()
    }

    #[test]
    fn only_tiles_that_exist_are_asked_for() {
        assert_eq!(parse("0/0/0"), Some((0, 0, 0)));
        assert_eq!(parse("14/8763/5126"), Some((14, 8763, 5126)));
        for bad in ["", "1/2/0", "20/0/0", "3/1", "3/1/1/1", "3/-1/0", "a/b/c", "3/1/../x"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_tile_is_kept_then_checked_then_used_offline() {
        let dir = tempfile::tempdir().unwrap();
        let asked = RefCell::new(Vec::new());
        let answer = RefCell::new(Ok(Answer { status: 200, etag: Some("\"a\"".into()), cache_control: Some("public, max-age=100, stale-if-error=9".into()), body: png(1) }));
        let get = |now| {
            tile_with(dir.path(), (3, 1, 2), now, |path, etag| {
                asked.borrow_mut().push((path.to_string(), etag.map(str::to_string)));
                answer.borrow().clone()
            })
        };
        assert_eq!(get(1000).unwrap(), png(1));
        assert_eq!(get(1099).unwrap(), png(1));
        assert_eq!(*asked.borrow(), [("/3/1/2.png".to_string(), None)], "kept for as long as the server said");

        *answer.borrow_mut() = Ok(Answer { status: 304, etag: None, cache_control: None, body: vec![] });
        assert_eq!(get(1101).unwrap(), png(1));
        assert_eq!(asked.borrow()[1].1.as_deref(), Some("\"a\""));
        assert_eq!(get(1101 + DEFAULT_AGE - 1).unwrap(), png(1));
        assert_eq!(asked.borrow().len(), 2);

        *answer.borrow_mut() = Err(MediaError::Io("offline".into()));
        assert_eq!(get(1101 + DEFAULT_AGE).unwrap(), png(1), "an old tile is shown offline");
        *answer.borrow_mut() = Ok(Answer { status: 200, etag: None, cache_control: None, body: png(2) });
        assert_eq!(get(1101 + DEFAULT_AGE).unwrap(), png(2));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temporary files are left");
    }

    #[test]
    fn a_page_instead_of_a_picture_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let page = |status| move |_: &str, _: Option<&str>| Ok(Answer { status, etag: None, cache_control: None, body: b"<html>".to_vec() });
        assert!(tile_with(dir.path(), (0, 0, 0), 1, page(200)).is_err());
        assert!(tile_with(dir.path(), (0, 0, 0), 1, page(403)).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn prune_removes_the_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        for (i, name) in ["old", "mid", "new"].iter().enumerate() {
            let f = std::fs::File::create(dir.path().join(format!("{name}.{EXT}"))).unwrap();
            f.set_len(100).unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000 + i as u64)).unwrap();
        }
        prune(dir.path(), 200);
        assert!(!dir.path().join(format!("old.{EXT}")).exists());
        assert!(dir.path().join(format!("mid.{EXT}")).exists());
        prune(&dir.path().join("missing"), 0);
    }
}
