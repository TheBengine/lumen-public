//! Hands one film to one television over the home network. The address is long and random, only
//! the television's own IP address is answered, and nothing is served once the film is stopped.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::net::header;
use crate::commands::lock;
use crate::protocol::parse_range;

const HEAD_MAX: usize = 16 * 1024;
/// A television opens a few at once; more is a mistake.
const CONNECTIONS_MAX: usize = 16;
const PIECE: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    File { path: PathBuf, mime: String },
    /// What ffmpeg writes with these arguments; begun anew by every request.
    Pipe { args: Vec<OsString>, mime: String },
    Text { text: String, mime: String },
}

#[derive(Default)]
struct Shared {
    items: Mutex<Vec<(String, Item)>>,
    open: Mutex<Vec<(u64, TcpStream)>>,
    stop: AtomicBool,
}

pub struct Server {
    shared: Arc<Shared>,
    at: SocketAddr,
}

/// This computer's address as `tv` sees it. Nothing is sent.
fn own_address(tv: Ipv4Addr) -> io::Result<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    s.connect((tv, 9))?;
    Ok(s.local_addr()?.ip())
}

/// 128 random bits (the standard library's hash keys come from the system's random numbers).
fn secret() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", part(), part())
}

impl Server {
    pub fn start(tv: Ipv4Addr) -> io::Result<Server> {
        let listener = TcpListener::bind((own_address(tv)?, 0))?;
        listener.set_nonblocking(true)?;
        let at = listener.local_addr()?;
        let shared = Arc::new(Shared::default());
        let own = shared.clone();
        std::thread::Builder::new().name("tv-server".into()).spawn(move || accept(&listener, tv, &own))?;
        Ok(Server { shared, at })
    }

    /// Puts `item` up and returns its address. `ending` helps televisions that look at the name.
    pub fn put(&self, item: Item, ending: &str) -> String {
        let path = format!("/{}.{ending}", secret());
        lock(&self.shared.items).push((path.clone(), item));
        format!("http://{}{path}", self.at)
    }

    /// Takes everything down and ends what is being sent.
    pub fn clear(&self) {
        lock(&self.shared.items).clear();
        for (_, s) in lock(&self.shared.open).iter() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.clear();
    }
}

fn accept(listener: &TcpListener, tv: Ipv4Addr, shared: &Arc<Shared>) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    while !shared.stop.load(Ordering::Acquire) {
        let (s, who) = match listener.accept() {
            Ok(got) => got,
            Err(e) => {
                if e.kind() != io::ErrorKind::WouldBlock {
                    eprintln!("lumen: a television's connection failed: {e}");
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if who.ip() != IpAddr::V4(tv) || lock(&shared.open).len() >= CONNECTIONS_MAX {
            continue;
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let ready = s.set_nonblocking(false).and_then(|()| s.set_read_timeout(Some(Duration::from_secs(10)))).and_then(|()| s.try_clone());
        let copy = match ready {
            Ok(copy) => copy,
            Err(e) => {
                eprintln!("lumen: a television's connection could not be used: {e}");
                continue;
            }
        };
        lock(&shared.open).push((id, copy));
        let own = shared.clone();
        let spawned = std::thread::Builder::new().name("tv-send".into()).spawn(move || {
            let mut s = s;
            // The television closing the connection is how it stops or jumps: nothing to report.
            if answer(&mut s, &own).is_ok() {
                finish(&mut s);
            }
            lock(&own.open).retain(|(i, _)| *i != id);
        });
        if let Err(e) = spawned {
            eprintln!("lumen: could not start sending to the television: {e}");
            lock(&shared.open).retain(|(i, _)| *i != id);
        }
    }
}

/// Waits (at most the read timeout) for the television to have everything: closing at once can make
/// Windows cut the connection with the end of the film still on its way.
fn finish(s: &mut TcpStream) {
    let mut rest = [0u8; 1024];
    if s.shutdown(Shutdown::Write).is_ok() {
        while matches!(s.read(&mut rest), Ok(n) if n > 0) {}
    }
}

fn read_head(s: &mut impl Read) -> io::Result<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut buf)?;
        if n == 0 || head.len() + n > HEAD_MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        head.extend_from_slice(&buf[..n]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

const COMMON: &str = "Connection: close\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Content-Type, Accept-Encoding, Range\r\nCache-Control: no-store\r\ntransferMode.dlna.org: Streaming\r\n";

/// What DLNA televisions want to know: whether they may jump, and whether it is converted.
fn features(jumps: bool) -> &'static str {
    if jumps {
        "contentFeatures.dlna.org: DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000\r\n"
    } else {
        "contentFeatures.dlna.org: DLNA.ORG_OP=00;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000\r\n"
    }
}

fn answer(s: &mut TcpStream, shared: &Shared) -> io::Result<()> {
    let head = read_head(s)?;
    let mut words = head.split(' ');
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let item = lock(&shared.items).iter().find(|(p, _)| p == path).map(|(_, i)| i.clone());
    let plain = |status: &str| format!("HTTP/1.1 {status}\r\n{COMMON}Content-Length: 0\r\n\r\n");
    let Some(item) = item else {
        return s.write_all(plain("404 Not Found").as_bytes());
    };
    match method {
        "GET" | "HEAD" => {}
        "OPTIONS" => return s.write_all(plain("204 No Content").as_bytes()),
        _ => return s.write_all(plain("405 Method Not Allowed").as_bytes()),
    }
    let body = method == "GET";
    match item {
        Item::Text { text, mime } => {
            s.write_all(format!("HTTP/1.1 200 OK\r\n{COMMON}Content-Type: {mime}\r\nContent-Length: {}\r\n\r\n", text.len()).as_bytes())?;
            if body {
                s.write_all(text.as_bytes())?;
            }
            Ok(())
        }
        Item::File { path, mime } => {
            let mut file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("lumen: the television's film could not be opened: {e}");
                    return s.write_all(plain("404 Not Found").as_bytes());
                }
            };
            let len = file.metadata()?.len();
            let shape = format!("{COMMON}{}Accept-Ranges: bytes\r\nContent-Type: {mime}\r\n", features(true));
            let (from, to) = match header(&head, "range") {
                None => {
                    s.write_all(format!("HTTP/1.1 200 OK\r\n{shape}Content-Length: {len}\r\n\r\n").as_bytes())?;
                    (0, len)
                }
                Some(r) => match parse_range(r, len) {
                    Some((a, b)) => {
                        s.write_all(format!("HTTP/1.1 206 Partial Content\r\n{shape}Content-Range: bytes {a}-{b}/{len}\r\nContent-Length: {}\r\n\r\n", b - a + 1).as_bytes())?;
                        (a, b + 1)
                    }
                    None => return s.write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\n{COMMON}Content-Range: bytes */{len}\r\nContent-Length: 0\r\n\r\n").as_bytes()),
                },
            };
            if !body {
                return Ok(());
            }
            file.seek(SeekFrom::Start(from))?;
            send(&mut file.take(to - from), s)
        }
        Item::Pipe { args, mime } => {
            // Its length is unknown, so there is no later part to give.
            if header(&head, "range").is_some_and(|r| !r.trim_start().starts_with("bytes=0-")) {
                return s.write_all(plain("416 Range Not Satisfiable").as_bytes());
            }
            s.write_all(format!("HTTP/1.1 200 OK\r\n{COMMON}{}Accept-Ranges: none\r\nContent-Type: {mime}\r\n\r\n", features(false)).as_bytes())?;
            if body {
                pipe(&args, s)
            } else {
                Ok(())
            }
        }
    }
}

fn send(from: &mut impl Read, to: &mut TcpStream) -> io::Result<()> {
    let mut buf = vec![0u8; PIECE];
    loop {
        match from.read(&mut buf)? {
            0 => return Ok(()),
            n => to.write_all(&buf[..n])?,
        }
    }
}

fn pipe(args: &[OsString], s: &mut TcpStream) -> io::Result<()> {
    let tools = crate::ffmpeg::require().map_err(|e| io::Error::other(e.to_string()))?;
    let mut child = crate::ffmpeg::command(&tools.ffmpeg).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    crate::ffmpeg::ends_with_lumen(&child);
    let errors = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = e.read_to_end(&mut text);
            String::from_utf8_lossy(&text).into_owned()
        })
    });
    let sent = child.stdout.take().map_or(Ok(()), |mut out| send(&mut out, s));
    if sent.is_err() {
        // The television left: the rest is not wanted.
        let _ = child.kill();
    }
    let status = child.wait()?;
    let said = errors.and_then(|e| e.join().ok()).unwrap_or_default();
    if sent.is_ok() && !status.success() {
        eprintln!("lumen: converting for the television failed: {}", crate::ffmpeg::last_line(&said));
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::super::net::{request, Url};
    use super::*;

    const HOME: Ipv4Addr = Ipv4Addr::LOCALHOST;
    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn serves_a_file_whole_and_in_parts_until_it_is_taken_down() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("film.mp4");
        std::fs::write(&path, "0123456789").unwrap();
        let server = Server::start(HOME).unwrap();
        let link = server.put(Item::File { path, mime: "video/mp4".into() }, "mp4");
        let url = Url::parse(&link).unwrap();
        let get = |range: &str| request(&url, "GET", &[("Range", range)], "", WAIT).unwrap();
        assert_eq!(request(&url, "GET", &[], "", WAIT).unwrap(), (200, "0123456789".into()));
        assert_eq!(get("bytes=2-4"), (206, "234".into()));
        assert_eq!(get("bytes=-3"), (206, "789".into()));
        assert_eq!(get("bytes=10-").0, 416);
        let other = Url { path: "/film.mp4".into(), ..url.clone() };
        assert_eq!(request(&other, "GET", &[], "", WAIT).unwrap().0, 404);
        assert_eq!(request(&url, "POST", &[], "", WAIT).unwrap().0, 405);
        server.clear();
        assert_eq!(request(&url, "GET", &[], "", WAIT).unwrap().0, 404);
    }

    #[test]
    fn only_the_television_is_answered() {
        // Listens on this computer, for a television elsewhere on it.
        let shared = Arc::new(Shared::default());
        let listener = TcpListener::bind((HOME, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let at = listener.local_addr().unwrap();
        let own = shared.clone();
        let t = std::thread::spawn(move || accept(&listener, Ipv4Addr::new(127, 0, 0, 2), &own));
        let url = Url::parse(&format!("http://{at}/x")).unwrap();
        assert!(request(&url, "GET", &[], "", WAIT).is_err());
        shared.stop.store(true, Ordering::Release);
        t.join().unwrap();
    }

    #[test]
    fn addresses_cannot_be_guessed() {
        let (a, b) = (secret(), secret());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert_ne!(a[..16], a[16..]);
    }
}
