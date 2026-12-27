//! Smart televisions without Chromecast: UPnP's AVTransport and RenderingControl, over SOAP.

use std::io;
use std::time::Duration;

use super::find::Dlna;
use super::net::{request, Url};
use super::renderer::{Film, Phase, Renderer, Report};

const WAIT: Duration = Duration::from_secs(10);

pub struct Renders {
    at: Dlna,
    /// Where to jump to once it plays: televisions refuse to jump before.
    start: f64,
    begun: bool,
}

fn escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            // XML has no way to write these.
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// "1:02:03.5"; `None` for "NOT_IMPLEMENTED".
fn seconds(clock: &str) -> Option<f64> {
    let parts: Vec<f64> = clock.trim().split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (parts.len() == 3).then(|| parts.iter().fold(0.0, |sum, p| sum * 60.0 + p))
}

fn call(url: &Url, service: &str, action: &str, args: &[(&str, &str)]) -> io::Result<String> {
    let args: String = args.iter().map(|(n, v)| format!("<{n}>{}</{n}>", escaped(v))).collect();
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{service}\">{args}</u:{action}></s:Body></s:Envelope>"
    );
    let soap = format!("\"{service}#{action}\"");
    let (status, text) = request(url, "POST", &[("Content-Type", "text/xml; charset=\"utf-8\""), ("SOAPACTION", &soap)], &body, WAIT)?;
    if status == 200 {
        return Ok(text);
    }
    let why = value(&text, "errorDescription").or_else(|| value(&text, "errorCode")).unwrap_or_default();
    Err(io::Error::other(format!("the television answered {status} to {action} {why}")))
}

fn value(xml: &str, tag: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let found = doc.descendants().find(|n| n.tag_name().name() == tag)?;
    Some(found.text().unwrap_or("").to_string())
}

/// The file types a television says it plays ("http-get:*:video/mp4:*, …"); empty when it does not say.
pub fn sink(at: &Dlna) -> Vec<String> {
    let Some((url, service)) = &at.connection else {
        return Vec::new();
    };
    match call(url, service, "GetProtocolInfo", &[]) {
        Ok(xml) => types(&value(&xml, "Sink").unwrap_or_default()),
        Err(e) => {
            eprintln!("lumen: the television does not say what it plays: {e}");
            Vec::new()
        }
    }
}

fn types(sink: &str) -> Vec<String> {
    let mut all: Vec<String> = sink.split(',').filter_map(|p| p.trim().split(':').nth(2)).map(|m| m.split(';').next().unwrap_or(m).trim().to_lowercase()).filter(|m| !m.is_empty()).collect();
    all.sort();
    all.dedup();
    all
}

fn describes(film: &Film) -> String {
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>{}</dc:title><upnp:class>object.item.videoItem.movie</upnp:class><res protocolInfo=\"http-get:*:{}:*\"{}>{}</res></item></DIDL-Lite>",
        escaped(&film.title),
        escaped(&film.mime),
        film.duration.map(|d| format!(" duration=\"{}.000\"", clock(d))).unwrap_or_default(),
        escaped(&film.url),
    )
}

impl Renders {
    pub fn new(at: Dlna) -> Renders {
        Renders { at, start: 0.0, begun: false }
    }

    fn transport(&self, action: &str, args: &[(&str, &str)]) -> io::Result<String> {
        let args: Vec<_> = std::iter::once(("InstanceID", "0")).chain(args.iter().copied()).collect();
        call(&self.at.transport, &self.at.transport_type, action, &args)
    }

    fn jump(&self, to: f64) -> io::Result<()> {
        self.transport("Seek", &[("Unit", "REL_TIME"), ("Target", &clock(to))]).map(|_| ())
    }

    fn volume(&self) -> Option<f64> {
        let (url, service) = self.at.rendering.as_ref()?;
        let xml = call(url, service, "GetVolume", &[("InstanceID", "0"), ("Channel", "Master")]).ok()?;
        value(&xml, "CurrentVolume")?.trim().parse::<f64>().ok().map(|v| (v / 100.0).clamp(0.0, 1.0))
    }
}

impl Renderer for Renders {
    fn load(&mut self, film: &Film) -> io::Result<()> {
        // Many refuse a new film while one plays; one that plays nothing may refuse to stop.
        let _ = self.transport("Stop", &[]);
        self.begun = false;
        self.start = film.start;
        self.transport("SetAVTransportURI", &[("CurrentURI", &film.url), ("CurrentURIMetaData", &describes(film))])?;
        self.play()
    }

    fn play(&mut self) -> io::Result<()> {
        self.transport("Play", &[("Speed", "1")]).map(|_| ())
    }

    fn pause(&mut self) -> io::Result<()> {
        self.transport("Pause", &[]).map(|_| ())
    }

    fn seek(&mut self, to: f64) -> io::Result<()> {
        if !self.begun {
            self.start = to;
            return Ok(());
        }
        self.jump(to)
    }

    fn set_volume(&mut self, level: f64) -> io::Result<()> {
        let Some((url, service)) = &self.at.rendering else {
            return Err(io::Error::other("this television's volume can't be changed from here"));
        };
        let level = format!("{:.0}", level.clamp(0.0, 1.0) * 100.0);
        call(url, service, "SetVolume", &[("InstanceID", "0"), ("Channel", "Master"), ("DesiredVolume", &level)]).map(|_| ())
    }

    fn report(&mut self) -> io::Result<Report> {
        let xml = self.transport("GetTransportInfo", &[])?;
        let state = value(&xml, "CurrentTransportState").unwrap_or_default();
        let failed = value(&xml, "CurrentTransportStatus").is_some_and(|s| s == "ERROR_OCCURRED");
        let phase = match state.as_str() {
            _ if failed && !self.begun => Phase::Failed,
            "PLAYING" => Phase::Playing,
            "PAUSED_PLAYBACK" => Phase::Paused,
            // Before it began, some are briefly "stopped" while they open the film.
            "STOPPED" | "NO_MEDIA_PRESENT" if self.begun => Phase::Ended,
            _ => Phase::Loading,
        };
        if phase == Phase::Playing && !self.begun {
            self.begun = true;
            if self.start > 0.0 {
                self.jump(self.start)?;
                return Ok(Report { phase: Phase::Loading, time: None, volume: self.volume() });
            }
        }
        let time = match phase {
            Phase::Playing | Phase::Paused => value(&self.transport("GetPositionInfo", &[])?, "RelTime").as_deref().and_then(seconds),
            _ => None,
        };
        Ok(Report { phase, time, volume: self.volume() })
    }

    fn stop(&mut self) -> io::Result<()> {
        self.transport("Stop", &[]).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_go_both_ways() {
        assert_eq!(clock(3723.9), "1:02:03");
        assert_eq!(seconds("01:02:03"), Some(3723.0));
        assert_eq!(seconds("0:00:01.500"), Some(1.5));
        assert_eq!(seconds("NOT_IMPLEMENTED"), None);
        assert_eq!(seconds(""), None);
    }

    #[test]
    fn reads_what_a_television_plays() {
        assert_eq!(types("http-get:*:video/mp4:DLNA.ORG_PN=AVC,http-get:*:video/x-MKV:*, http-get:*:video/mp4:*,rubbish"), ["video/mp4", "video/x-mkv"]);
        assert!(types("").is_empty());
    }

    #[test]
    fn titles_cannot_break_the_description() {
        let film = Film { url: "http://pc/x?a&b".into(), mime: "video/mp4".into(), title: "Tom & <Jerry>\u{1}".into(), subtitles: None, start: 0.0, duration: Some(61.0) };
        let xml = describes(&film);
        assert_eq!(value(&xml, "title").as_deref(), Some("Tom & <Jerry>"));
        assert_eq!(value(&xml, "res").as_deref(), Some("http://pc/x?a&b"));
        assert!(xml.contains("duration=\"0:01:01.000\""));
    }
}
