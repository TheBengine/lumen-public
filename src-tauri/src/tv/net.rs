//! The little HTTP the television's side needs: short requests on the home network, without TLS.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Descriptions and SOAP answers are a few kilobytes.
const ANSWER_MAX: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
}

fn bad(text: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.into())
}

impl Url {
    pub fn parse(url: &str) -> Option<Url> {
        let rest = url.trim().strip_prefix("http://")?;
        let (host, path) = rest.find('/').map_or((rest, "/"), |i| rest.split_at(i));
        let (host, port) = match host.split_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (host, 80),
        };
        // A line break here would become a header of its own.
        let clean = |s: &str| !s.chars().any(|c| c.is_control() || c == ' ');
        (!host.is_empty() && clean(host) && clean(path)).then(|| Url { host: host.into(), port, path: path.into() })
    }

    /// `link` as a description at this address means it.
    pub fn join(&self, link: &str) -> Option<Url> {
        if link.starts_with("http://") {
            return Url::parse(link);
        }
        let path = if link.starts_with('/') {
            link.to_string()
        } else {
            format!("{}{link}", &self.path[..=self.path.rfind('/')?])
        };
        Url::parse(&format!("http://{}:{}{path}", self.host, self.port))
    }

    pub fn address(&self) -> io::Result<SocketAddr> {
        (self.host.as_str(), self.port).to_socket_addrs()?.find(SocketAddr::is_ipv4).ok_or_else(|| bad("no IPv4 address"))
    }
}

/// The status and the body.
pub fn request(url: &Url, method: &str, headers: &[(&str, &str)], body: &str, timeout: Duration) -> io::Result<(u16, String)> {
    let mut s = TcpStream::connect_timeout(&url.address()?, timeout)?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    let mut head = format!("{method} {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nContent-Length: {}\r\n", url.path, url.host, url.port, body.len());
    for (name, value) in headers {
        head += &format!("{name}: {value}\r\n");
    }
    s.write_all(format!("{head}\r\n{body}").as_bytes())?;
    answer(&mut s)
}

fn answer(s: &mut impl Read) -> io::Result<(u16, String)> {
    let mut got = Vec::new();
    let mut buf = [0u8; 8192];
    // Some televisions keep the connection open whatever they are asked: the length decides.
    loop {
        if let Some(done) = complete(&got, false)? {
            return Ok(done);
        }
        if got.len() as u64 > ANSWER_MAX {
            return Err(bad("the answer is too long"));
        }
        match s.read(&mut buf)? {
            0 => return complete(&got, true)?.ok_or_else(|| bad("the answer stopped early")),
            n => got.extend_from_slice(&buf[..n]),
        }
    }
}

/// The answer in `got`, or `None` while more of it is to come.
fn complete(got: &[u8], closed: bool) -> io::Result<Option<(u16, String)>> {
    let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let head = String::from_utf8_lossy(&got[..end]);
    let body = &got[end + 4..];
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| bad("not an HTTP answer"))?;
    let text = |b: &[u8]| Some((status, String::from_utf8_lossy(b).into_owned()));
    if header(&head, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        return Ok(unchunked(body).and_then(|b| text(&b)));
    }
    match header(&head, "content-length").and_then(|v| v.parse::<usize>().ok()) {
        Some(n) if body.len() >= n => Ok(text(&body[..n])),
        None if closed => Ok(text(body)),
        _ => Ok(None),
    }
}

/// A header's value in the head of a request or an answer.
pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

fn unchunked(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line = body.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&body[..line]).ok()?.split(';').next()?.trim();
        let size = usize::from_str_radix(size, 16).ok()?;
        if size == 0 {
            return Some(out);
        }
        let start = line + 2;
        let end = start.checked_add(size)?;
        out.extend_from_slice(body.get(start..end)?);
        body = body.get(end + 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_split_and_joined() {
        let u = Url::parse("http://192.168.1.20:7676/smp/desc.xml").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.path.as_str()), ("192.168.1.20", 7676, "/smp/desc.xml"));
        assert_eq!(u.join("/ctl/av").unwrap().path, "/ctl/av");
        assert_eq!(u.join("ctl/av").unwrap().path, "/smp/ctl/av");
        assert_eq!(u.join("http://10.0.0.1/x").unwrap().host, "10.0.0.1");
        assert_eq!(Url::parse("http://tv").unwrap().path, "/");
        for no in ["https://tv/", "ftp://tv", "http:///x", "http://tv/a\r\nEvil: 1"] {
            assert_eq!(Url::parse(no), None, "{no}");
        }
    }

    #[test]
    fn answers_end_by_length_chunks_or_closing() {
        let read = |s: &str| answer(&mut s.as_bytes());
        assert_eq!(read("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi and more").unwrap(), (200, "hi".into()));
        assert_eq!(read("HTTP/1.1 500 No\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n").unwrap(), (500, "abcde".into()));
        assert_eq!(read("HTTP/1.0 200 OK\r\n\r\nall of it").unwrap(), (200, "all of it".into()));
        assert!(read("HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nshort").is_err());
        assert!(read("nonsense\r\n\r\n").is_err());
    }
}
