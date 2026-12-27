//! Chromecast: Google's Cast protocol, version 2. Short protobuf messages over TLS, with JSON in
//! them. The film itself plays in the player every Chromecast comes with.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::renderer::{Film, Phase, Renderer, Report};

const PLAYER: &str = "CC1AD845";
const CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const MEDIA: &str = "urn:x-cast:com.google.cast.media";
const PLATFORM: &str = "receiver-0";
const ME: &str = "sender-lumen";
/// How long an answer may take; starting the player on a sleeping television is the slow one.
const PATIENCE: Duration = Duration::from_secs(20);
const MESSAGE_MAX: usize = 1024 * 1024;

pub trait Line: Read + Write + Send {}
impl<T: Read + Write + Send> Line for T {}

pub struct Cast {
    line: Box<dyn Line>,
    /// Bytes read that are not a whole message yet.
    got: Vec<u8>,
    next: u64,
    app: Option<App>,
    media: Option<i64>,
    /// Since the last load, the player has begun with the film.
    begun: bool,
    volume: Option<f64>,
}

struct App {
    session: String,
    transport: String,
}

struct Message {
    space: String,
    body: Value,
}

fn varint(out: &mut Vec<u8>, mut n: usize) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn packed(to: &str, space: &str, body: &str) -> Vec<u8> {
    // Field 1, the version, and field 5, the kind of content (text), are both 0.
    let mut m = vec![0x08, 0];
    for (field, text) in [(2, ME), (3, to), (4, space)] {
        m.push(field << 3 | 2);
        varint(&mut m, text.len());
        m.extend(text.as_bytes());
    }
    m.extend([0x28, 0, 6 << 3 | 2]);
    varint(&mut m, body.len());
    m.extend(body.as_bytes());
    [&(m.len() as u32).to_be_bytes()[..], &m].concat()
}

fn unpacked(m: &[u8]) -> Option<Message> {
    let mut at = 0;
    let number = |at: &mut usize| {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let b = *m.get(*at)?;
            *at += 1;
            n |= ((b & 0x7F) as u64) << shift;
            if b < 0x80 {
                return Some(n);
            }
        }
        None
    };
    let (mut space, mut body) = (String::new(), Value::Null);
    while at < m.len() {
        let key = number(&mut at)?;
        match key & 7 {
            0 => {
                number(&mut at)?;
            }
            2 => {
                let len = usize::try_from(number(&mut at)?).ok()?;
                let data = m.get(at..at.checked_add(len)?)?;
                at += len;
                match key >> 3 {
                    4 => space = String::from_utf8_lossy(data).into_owned(),
                    6 => body = serde_json::from_slice(data).ok()?,
                    _ => {}
                }
            }
            _ => return None,
        }
    }
    Some(Message { space, body })
}

fn waits(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

impl Cast {
    pub fn connect(ip: Ipv4Addr, port: u16) -> io::Result<Cast> {
        let s = TcpStream::connect_timeout(&SocketAddr::from((ip, port)), Duration::from_secs(5))?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.set_write_timeout(Some(Duration::from_secs(5)))?;
        s.set_nodelay(true)?;
        let own = s.try_clone()?;
        // A Chromecast signs its own certificate: there is nobody to ask whether it is right. What
        // goes over this line is the address of the film and "play".
        let tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .use_sni(false)
            .build()
            .map_err(io::Error::other)?;
        let line = tls.connect(&ip.to_string(), s).map_err(|e| io::Error::other(e.to_string()))?;
        own.set_read_timeout(Some(Duration::from_millis(200)))?;
        Cast::over(Box::new(line))
    }

    pub fn over(line: Box<dyn Line>) -> io::Result<Cast> {
        let mut c = Cast { line, got: Vec::new(), next: 1, app: None, media: None, begun: false, volume: None };
        c.send(PLATFORM, CONNECTION, &json!({ "type": "CONNECT" }))?;
        Ok(c)
    }

    fn send(&mut self, to: &str, space: &str, body: &Value) -> io::Result<()> {
        self.line.write_all(&packed(to, space, &body.to_string()))?;
        self.line.flush()
    }

    /// The next message, or `None` when none came within the line's short wait.
    fn receive(&mut self) -> io::Result<Option<Message>> {
        loop {
            if let Some(len) = self.got.first_chunk::<4>().map(|l| u32::from_be_bytes(*l) as usize) {
                if len > MESSAGE_MAX {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "a message is too long"));
                }
                if self.got.len() >= 4 + len {
                    let rest = self.got.split_off(4 + len);
                    let whole = std::mem::replace(&mut self.got, rest);
                    match unpacked(&whole[4..]) {
                        Some(m) => return Ok(Some(m)),
                        None => continue,
                    }
                }
            }
            let mut buf = [0u8; 8192];
            match self.line.read(&mut buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.got.extend_from_slice(&buf[..n]),
                Err(e) if waits(&e) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    /// Answers the television's "are you there" and keeps what its messages say.
    fn take(&mut self, m: &Message) -> io::Result<()> {
        if m.space == HEARTBEAT && m.body["type"] == "PING" {
            return self.send(PLATFORM, HEARTBEAT, &json!({ "type": "PONG" }));
        }
        if m.body["type"] == "RECEIVER_STATUS" {
            let status = &m.body["status"];
            if let Some(v) = status["volume"]["level"].as_f64() {
                self.volume = Some(if status["volume"]["muted"] == true { 0.0 } else { v });
            }
            let ours = status["applications"].as_array().and_then(|a| a.iter().find(|a| a["appId"] == PLAYER));
            self.app = ours.and_then(|a| Some(App { session: a["sessionId"].as_str()?.into(), transport: a["transportId"].as_str()?.into() }));
        }
        Ok(())
    }

    /// Sends a request and waits for the answer with its number.
    fn ask(&mut self, to: &str, space: &str, mut body: Value) -> io::Result<Value> {
        let id = self.next;
        self.next += 1;
        body["requestId"] = id.into();
        self.send(to, space, &body)?;
        let began = Instant::now();
        while began.elapsed() < PATIENCE {
            if let Some(m) = self.receive()? {
                self.take(&m)?;
                if m.body["requestId"] == id {
                    return Ok(m.body);
                }
            }
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, "the television did not answer"))
    }

    fn player(&mut self) -> io::Result<String> {
        let had = self.app.as_ref().map(|a| a.session.clone());
        if had.is_none() {
            let mut said = self.ask(PLATFORM, RECEIVER, json!({ "type": "LAUNCH", "appId": PLAYER }))?;
            let began = Instant::now();
            while self.app.is_none() {
                if said["type"] == "LAUNCH_ERROR" || began.elapsed() > PATIENCE {
                    return Err(io::Error::other(format!("the television's player did not start: {}", said["reason"])));
                }
                std::thread::sleep(Duration::from_millis(300));
                said = self.ask(PLATFORM, RECEIVER, json!({ "type": "GET_STATUS" }))?;
            }
        }
        let to = self.app.as_ref().map(|a| a.transport.clone()).ok_or_else(|| io::Error::other("the television's player closed"))?;
        if had.is_none() {
            self.send(&to, CONNECTION, &json!({ "type": "CONNECT" }))?;
        }
        Ok(to)
    }

    /// An order about the film that is playing.
    fn order(&mut self, mut body: Value) -> io::Result<()> {
        let (Some(to), Some(media)) = (self.app.as_ref().map(|a| a.transport.clone()), self.media) else {
            return Err(io::Error::other("nothing plays on the television"));
        };
        body["mediaSessionId"] = media.into();
        let said = self.ask(&to, MEDIA, body)?;
        match said["type"].as_str() {
            Some("MEDIA_STATUS") => Ok(()),
            other => Err(io::Error::other(format!("the television answered {}", other.unwrap_or("nothing")))),
        }
    }
}

impl Renderer for Cast {
    fn load(&mut self, film: &Film) -> io::Result<()> {
        let to = self.player()?;
        self.media = None;
        self.begun = false;
        let mut media = json!({
            "contentId": film.url,
            "contentType": film.mime,
            "streamType": "BUFFERED",
            "metadata": { "metadataType": 0, "title": film.title },
        });
        if let Some(d) = film.duration {
            media["duration"] = d.into();
        }
        let mut load = json!({ "type": "LOAD", "autoplay": true, "currentTime": film.start });
        if let Some(url) = &film.subtitles {
            media["tracks"] = json!([{
                "trackId": 1, "type": "TEXT", "subtype": "SUBTITLES", "trackContentId": url,
                "trackContentType": "text/vtt", "name": "Subtitles", "language": "und",
            }]);
            media["textTrackStyle"] = json!({ "backgroundColor": "#00000000", "edgeType": "OUTLINE", "edgeColor": "#000000FF", "fontScale": 1.0 });
            load["activeTrackIds"] = json!([1]);
        }
        load["media"] = media;
        let said = self.ask(&to, MEDIA, load)?;
        self.media = said["status"][0]["mediaSessionId"].as_i64();
        if said["type"] == "MEDIA_STATUS" && self.media.is_some() {
            Ok(())
        } else {
            Err(io::Error::other(format!("the television will not play it ({})", said["type"].as_str().unwrap_or("no reason"))))
        }
    }

    fn play(&mut self) -> io::Result<()> {
        self.order(json!({ "type": "PLAY" }))
    }

    fn pause(&mut self) -> io::Result<()> {
        self.order(json!({ "type": "PAUSE" }))
    }

    fn seek(&mut self, to: f64) -> io::Result<()> {
        self.order(json!({ "type": "SEEK", "currentTime": to }))
    }

    fn set_volume(&mut self, level: f64) -> io::Result<()> {
        self.ask(PLATFORM, RECEIVER, json!({ "type": "SET_VOLUME", "volume": { "level": level, "muted": false } })).map(|_| ())
    }

    fn report(&mut self) -> io::Result<Report> {
        self.send(PLATFORM, HEARTBEAT, &json!({ "type": "PING" }))?;
        self.ask(PLATFORM, RECEIVER, json!({ "type": "GET_STATUS" }))?;
        let volume = self.volume;
        // Somebody chose another app with the television's own remote.
        let Some(to) = self.app.as_ref().map(|a| a.transport.clone()) else {
            return Ok(Report { phase: Phase::Ended, time: None, volume });
        };
        let said = self.ask(&to, MEDIA, json!({ "type": "GET_STATUS" }))?;
        let ours = said["status"].as_array().and_then(|all| all.iter().find(|s| s["mediaSessionId"].as_i64() == self.media));
        let Some(s) = ours else {
            return Ok(Report { phase: if self.begun { Phase::Ended } else { Phase::Failed }, time: None, volume });
        };
        let phase = match s["playerState"].as_str() {
            Some("PLAYING") => Phase::Playing,
            Some("PAUSED") => Phase::Paused,
            Some("IDLE") if s["idleReason"] == "ERROR" => Phase::Failed,
            Some("IDLE") if s["idleReason"].is_string() => Phase::Ended,
            _ => Phase::Loading,
        };
        self.begun |= matches!(phase, Phase::Playing | Phase::Paused);
        Ok(Report { phase, time: s["currentTime"].as_f64(), volume })
    }

    fn stop(&mut self) -> io::Result<()> {
        // Closes the player, so that the television goes back to what it showed before.
        if let Some(a) = self.app.take() {
            self.ask(PLATFORM, RECEIVER, json!({ "type": "STOP", "sessionId": a.session }))?;
        }
        self.send(PLATFORM, CONNECTION, &json!({ "type": "CLOSE" }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn messages_survive_the_wrapping() {
        let long = "æ".repeat(300);
        let whole = packed("tv", MEDIA, &json!({ "type": "LOAD", "title": long }).to_string());
        assert_eq!(u32::from_be_bytes(whole[..4].try_into().unwrap()) as usize, whole.len() - 4);
        let m = unpacked(&whole[4..]).unwrap();
        assert_eq!((m.space.as_str(), m.body["title"].as_str()), (MEDIA, Some(long.as_str())));
        for n in 0..whole.len() - 4 {
            let _ = unpacked(&whole[4..4 + n]);
        }
    }

    /// A television of its own: answers like a Chromecast, without the TLS.
    fn television(refuses: bool) -> (Cast, std::thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let line = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        line.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let (s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let t = std::thread::spawn(move || {
            let mut tv = Cast { line: Box::new(s), got: Vec::new(), next: 1, app: None, media: None, begun: false, volume: None };
            let mut heard = Vec::new();
            let mut state = "PLAYING";
            let mut running = false;
            let mut volume = 0.4;
            while let Ok(Some(m)) = tv.receive() {
                let id = m.body["requestId"].clone();
                let kind = m.body["type"].as_str().unwrap_or("").to_string();
                heard.push(m.body.clone());
                if m.space == RECEIVER {
                    running = running || kind == "LAUNCH";
                    if let Some(v) = m.body["volume"]["level"].as_f64() {
                        volume = v;
                    }
                    // In between, it asks whether Lumen is still there.
                    tv.send(ME, HEARTBEAT, &json!({ "type": "PING" })).unwrap();
                    let apps = if running && kind != "STOP" { json!([{ "appId": PLAYER, "sessionId": "s", "transportId": "t" }]) } else { json!([]) };
                    tv.send(ME, RECEIVER, &json!({ "type": "RECEIVER_STATUS", "requestId": id, "status": { "applications": apps, "volume": { "level": volume } } })).unwrap();
                } else if m.space == MEDIA {
                    if kind == "LOAD" && refuses {
                        tv.send(ME, MEDIA, &json!({ "type": "LOAD_FAILED", "requestId": id })).unwrap();
                        continue;
                    }
                    state = if kind == "PAUSE" { "PAUSED" } else { state };
                    tv.send(ME, MEDIA, &json!({ "type": "MEDIA_STATUS", "requestId": id, "status": [{ "mediaSessionId": 7, "playerState": state, "currentTime": 12.5 }] })).unwrap();
                } else if kind == "CLOSE" {
                    break;
                }
            }
            heard
        });
        (Cast::over(Box::new(line)).unwrap(), t)
    }

    fn film() -> Film {
        Film { url: "http://pc/x.mp4".into(), mime: "video/mp4".into(), title: "Film".into(), subtitles: Some("http://pc/x.vtt".into()), start: 60.0, duration: Some(90.0) }
    }

    #[test]
    fn plays_pauses_and_stops() {
        let (mut c, tv) = television(false);
        c.load(&film()).unwrap();
        assert_eq!(c.report().unwrap(), Report { phase: Phase::Playing, time: Some(12.5), volume: Some(0.4) });
        c.pause().unwrap();
        c.set_volume(0.25).unwrap();
        assert_eq!(c.report().unwrap(), Report { phase: Phase::Paused, time: Some(12.5), volume: Some(0.25) });
        c.stop().unwrap();
        let heard = tv.join().unwrap();
        let load = heard.iter().find(|m| m["type"] == "LOAD").unwrap();
        assert_eq!((load["currentTime"].as_f64(), load["media"]["tracks"][0]["trackContentId"].as_str()), (Some(60.0), Some("http://pc/x.vtt")));
        assert!(heard.iter().any(|m| m["type"] == "PONG"));
        assert!(heard.iter().any(|m| m["type"] == "PAUSE" && m["mediaSessionId"] == 7));
        assert!(heard.iter().any(|m| m["type"] == "STOP" && m["sessionId"] == "s"));
    }

    #[test]
    fn a_film_it_cannot_play_is_an_error() {
        let (mut c, tv) = television(true);
        assert!(c.load(&film()).unwrap_err().to_string().contains("LOAD_FAILED"));
        c.stop().unwrap();
        tv.join().unwrap();
    }
}
