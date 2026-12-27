//! Finds televisions on the home network: Chromecast (mDNS) and other smart televisions (DLNA,
//! found with SSDP). Runs only while the user looks at the list.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};

use super::net::{header, request, Url};

const LISTEN: Duration = Duration::from_millis(3000);
const SSDP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
const MDNS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);
const CAST_SERVICE: &str = "_googlecast._tcp.local";

/// Where a DLNA television takes its orders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dlna {
    pub transport: Url,
    /// The service's full type, with the version the television speaks.
    pub transport_type: String,
    pub rendering: Option<(Url, String)>,
    pub connection: Option<(Url, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Cast { port: u16 },
    Dlna(Dlna),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tv {
    pub id: String,
    pub name: String,
    pub ip: Ipv4Addr,
    pub kind: Kind,
}

/// This computer's own addresses, one per network. Each is asked: Windows sends a multicast to one
/// network only, which may be a virtual machine's or a VPN's.
fn own_addresses() -> Vec<Ipv4Addr> {
    let name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into());
    let found = (name.as_str(), 0).to_socket_addrs().map(|all| {
        all.filter_map(|a| match a.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => None,
        })
        .collect::<Vec<_>>()
    });
    match found {
        Ok(list) if !list.is_empty() => list,
        _ => vec![Ipv4Addr::UNSPECIFIED],
    }
}

fn ask(from: Ipv4Addr, to: SocketAddrV4, question: &[u8], mut heard: impl FnMut(&[u8], Ipv4Addr)) -> io::Result<()> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.bind(&SocketAddr::from((from, 0)).into())?;
    s.set_multicast_if_v4(&from)?;
    s.set_multicast_ttl_v4(2)?;
    let s: UdpSocket = s.into();
    s.set_read_timeout(Some(Duration::from_millis(100)))?;
    let began = Instant::now();
    let mut sent = 0;
    let mut buf = [0u8; 9000];
    while began.elapsed() < LISTEN {
        // Asked twice: a single packet is easily lost on a wireless network.
        if sent < 2 && began.elapsed() >= Duration::from_millis(700) * sent {
            s.send_to(question, to)?;
            sent += 1;
        }
        match s.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(who))) => heard(&buf[..n], *who.ip()),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            // Windows reports an answer that could not be delivered here.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn cast_question() -> Vec<u8> {
    let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for part in CAST_SERVICE.split('.') {
        q.push(part.len() as u8);
        q.extend(part.as_bytes());
    }
    // PTR, class IN, "answer me directly".
    q.extend([0, 0, 12, 0x80, 1]);
    q
}

/// A DNS name at `at` and where it ends. Pointers may only lead backwards, so it always ends.
fn dns_name(p: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut end = None;
    let mut limit = p.len();
    loop {
        let n = *p.get(at)? as usize;
        match n {
            0 => return Some((name, end.unwrap_or(at + 1))),
            1..=63 => {
                if !name.is_empty() {
                    name.push('.');
                }
                name += &String::from_utf8_lossy(p.get(at + 1..at + 1 + n)?);
                at += 1 + n;
            }
            192.. => {
                let to = (n & 63) << 8 | *p.get(at + 1)? as usize;
                end.get_or_insert(at + 2);
                if to >= limit.min(at) {
                    return None;
                }
                limit = to;
                at = to;
            }
            _ => return None,
        }
    }
}

/// The Chromecasts a DNS answer describes. Speakers without a screen are left out.
fn casts(p: &[u8], from: Ipv4Addr) -> Option<Vec<Tv>> {
    let word = |at: usize| Some(u16::from_be_bytes([*p.get(at)?, *p.get(at + 1)?]));
    let mut at = 12;
    for _ in 0..word(4)? {
        at = dns_name(p, at)?.1 + 4;
    }
    let mut ports = Vec::new();
    let mut texts: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut addresses = HashMap::new();
    for _ in 0..word(6)? as u32 + word(8)? as u32 + word(10)? as u32 {
        let (name, next) = dns_name(p, at)?;
        let kind = word(next)?;
        let len = word(next + 8)? as usize;
        let start = next + 10;
        let data = p.get(start..start + len)?;
        match kind {
            1 if len == 4 => {
                addresses.insert(name, Ipv4Addr::new(data[0], data[1], data[2], data[3]));
            }
            16 => {
                let mut text = HashMap::new();
                let mut i = 0;
                while let Some(&n) = data.get(i) {
                    let part = data.get(i + 1..i + 1 + n as usize)?;
                    if let Some((k, v)) = String::from_utf8_lossy(part).split_once('=') {
                        text.insert(k.to_string(), v.to_string());
                    }
                    i += 1 + n as usize;
                }
                texts.insert(name, text);
            }
            33 if name.ends_with(CAST_SERVICE) => ports.push((name, word(start + 4)?, dns_name(p, start + 6)?.0)),
            _ => {}
        }
        at = start + len;
    }
    let tv = |(name, port, host): (String, u16, String)| {
        let text = texts.get(&name);
        let of = |k: &str| text.and_then(|t| t.get(k)).filter(|v| !v.is_empty()).cloned();
        // Bit 0 of the capabilities: it shows video.
        if of("ca").and_then(|c| c.parse::<u32>().ok()).is_some_and(|c| c & 1 == 0) {
            return None;
        }
        Some(Tv {
            id: format!("cast:{}", of("id").unwrap_or_else(|| name.clone())),
            name: of("fn").or_else(|| of("md")).unwrap_or_else(|| "Chromecast".into()),
            ip: addresses.get(&host).copied().unwrap_or(from),
            kind: Kind::Cast { port },
        })
    };
    Some(ports.into_iter().filter_map(tv).collect())
}

const RENDERER: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";

fn dlna_question() -> String {
    format!("M-SEARCH * HTTP/1.1\r\nHOST: {SSDP}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {RENDERER}\r\n\r\n")
}

/// The television whose description is `xml`, found at `at`.
fn described(xml: &str, at: &Url, ip: Ipv4Addr) -> Option<Tv> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let text = |n: roxmltree::Node, tag: &str| n.children().find(|c| c.tag_name().name() == tag).and_then(|c| c.text()).map(|t| t.trim().to_string());
    let base = doc.descendants().find(|n| n.tag_name().name() == "URLBase").and_then(|n| n.text()).and_then(Url::parse).unwrap_or_else(|| at.clone());
    let service = |kind: &str| {
        doc.descendants().filter(|n| n.tag_name().name() == "service").find_map(|n| {
            let full = text(n, "serviceType")?;
            // Orders go to the television that answered, nowhere else.
            let url = base.join(&text(n, "controlURL")?).filter(|u| u.host == ip.to_string())?;
            full.contains(&format!(":service:{kind}:")).then_some((url, full))
        })
    };
    let device = doc.descendants().find(|n| n.tag_name().name() == "device")?;
    let (transport, transport_type) = service("AVTransport")?;
    Some(Tv {
        id: format!("dlna:{}", text(device, "UDN").unwrap_or_else(|| format!("{ip}:{}", at.port))),
        name: text(device, "friendlyName").filter(|n| !n.is_empty()).unwrap_or_else(|| ip.to_string()),
        ip,
        kind: Kind::Dlna(Dlna { transport, transport_type, rendering: service("RenderingControl"), connection: service("ConnectionManager") }),
    })
}

/// Where an SSDP answer says the description is, when that is at the sender itself.
fn location(answer: &str, from: Ipv4Addr) -> Option<Url> {
    header(answer, "location").and_then(Url::parse).filter(|u| u.host == from.to_string())
}

fn dlna_from(ip: Ipv4Addr) -> Vec<Tv> {
    let mut places: Vec<(Url, Ipv4Addr)> = Vec::new();
    let heard = |p: &[u8], who: Ipv4Addr| {
        if let Some(url) = location(&String::from_utf8_lossy(p), who) {
            if !places.iter().any(|(u, _)| *u == url) {
                places.push((url, who));
            }
        }
    };
    if let Err(e) = ask(ip, SSDP, dlna_question().as_bytes(), heard) {
        eprintln!("lumen: no DLNA search from {ip}: {e}");
    }
    std::thread::scope(|s| {
        let reads: Vec<_> = places
            .iter()
            .map(|(url, who)| {
                s.spawn(move || match request(url, "GET", &[], "", Duration::from_secs(3)) {
                    Ok((200, xml)) => described(&xml, url, *who),
                    Ok((status, _)) => {
                        eprintln!("lumen: the television at {who} answered {status} for its description");
                        None
                    }
                    Err(e) => {
                        eprintln!("lumen: no description from the television at {who}: {e}");
                        None
                    }
                })
            })
            .collect();
        reads.into_iter().filter_map(|r| r.join().ok().flatten()).collect()
    })
}

fn cast_from(ip: Ipv4Addr) -> Vec<Tv> {
    let mut all = Vec::new();
    if let Err(e) = ask(ip, MDNS, &cast_question(), |p, who| all.extend(casts(p, who).unwrap_or_default())) {
        eprintln!("lumen: no Chromecast search from {ip}: {e}");
    }
    all
}

/// Every television that answers within a few seconds, by name.
pub fn search() -> Vec<Tv> {
    let own = own_addresses();
    let mut all: Vec<Tv> = std::thread::scope(|s| {
        let asked: Vec<_> = own.iter().flat_map(|&ip| [s.spawn(move || cast_from(ip)), s.spawn(move || dlna_from(ip))]).collect();
        asked.into_iter().flat_map(|a| a.join().unwrap_or_default()).collect()
    });
    all.sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
    all.dedup_by(|a, b| a.id == b.id);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 30);

    fn name(n: &str) -> Vec<u8> {
        let mut b: Vec<u8> = n.split('.').flat_map(|p| std::iter::once(p.len() as u8).chain(p.bytes())).collect();
        b.push(0);
        b
    }

    fn record(owner: &[u8], kind: u8, data: &[u8]) -> Vec<u8> {
        [owner, &[0, kind, 0, 1, 0, 0, 0, 120, 0, data.len() as u8], data].concat()
    }

    fn answer(ca: &str) -> Vec<u8> {
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 3];
        let service = name(CAST_SERVICE);
        // "Chromecast-1" and a pointer to the service's name, as devices send it.
        let own = [&[12][..], b"Chromecast-1", &[0xC0, 12]].concat();
        p.extend(record(&service, 12, &own));
        let text: Vec<u8> = ["id=abc", "fn=Stue", ca].iter().flat_map(|t| std::iter::once(t.len() as u8).chain(t.bytes())).collect();
        p.extend(record(&own, 16, &text));
        p.extend(record(&own, 33, &[&[0, 0, 0, 0, 0x1F, 0x49][..], &name("host.local")].concat()));
        p.extend(record(&name("host.local"), 1, &[192, 168, 1, 31]));
        p
    }

    #[test]
    fn reads_a_chromecasts_answer() {
        let tvs = casts(&answer("ca=4101"), FROM).unwrap();
        assert_eq!(tvs, [Tv { id: "cast:abc".into(), name: "Stue".into(), ip: Ipv4Addr::new(192, 168, 1, 31), kind: Kind::Cast { port: 8009 } }]);
        assert!(casts(&answer("ca=2052"), FROM).unwrap().is_empty(), "a speaker");
    }

    #[test]
    fn broken_answers_are_harmless() {
        let whole = answer("ca=5");
        for n in 0..whole.len() {
            let _ = casts(&whole[..n], FROM);
        }
        // A name that points at itself.
        assert_eq!(dns_name(&[0xC0, 0], 0), None);
        assert_eq!(dns_name(&[1, b'a', 0xC0, 0], 0), None);
    }

    const DESCRIPTION: &str = r#"<?xml version="1.0"?><root xmlns="urn:schemas-upnp-org:device-1-0"><device>
        <friendlyName>TV &amp; stue</friendlyName><UDN>uuid:1</UDN><serviceList>
        <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/rc</controlURL></service>
        <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>av/control</controlURL></service>
        </serviceList></device></root>"#;

    #[test]
    fn reads_a_dlna_description() {
        let at = Url::parse("http://192.168.1.30:9197/dmr/desc.xml").unwrap();
        let tv = described(DESCRIPTION, &at, FROM).unwrap();
        assert_eq!((tv.name.as_str(), tv.id.as_str()), ("TV & stue", "dlna:uuid:1"));
        let Kind::Dlna(d) = tv.kind else { panic!() };
        assert_eq!(d.transport.path, "/dmr/av/control");
        assert_eq!(d.rendering.unwrap().0.path, "/rc");
        assert_eq!(d.connection, None);
        assert_eq!(described(&DESCRIPTION.replace("av/control", "http://10.0.0.9/av"), &at, FROM), None, "orders to another machine");
        assert_eq!(described("<root/>", &at, FROM), None);
    }

    #[test]
    fn a_description_is_only_read_from_the_sender() {
        assert!(location("HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.30:80/d.xml\r\n\r\n", FROM).is_some());
        assert_eq!(location("HTTP/1.1 200 OK\r\nLOCATION: http://10.0.0.1/d.xml\r\n\r\n", FROM), None);
        assert_eq!(location("HTTP/1.1 200 OK\r\n\r\n", FROM), None);
    }
}
