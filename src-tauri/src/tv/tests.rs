//! The whole way to a television, with a pretended one on this computer.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::{Arc, Mutex};

use super::net::{header, request, Url};
use super::*;

#[test]
fn subtitles_follow_a_film_that_begins_later() {
    let vtt = "WEBVTT\r\n\r\n1\r\n00:01.000 --> 00:02.000\r\nover\r\n\r\n00:00:09.000 --> 00:00:12.500 line:80%\r\nhalf\r\n\r\n01:00:00.000 --> 01:00:01.000\r\nlate --> r";
    assert_eq!(shifted(vtt, 0.0), vtt);
    assert_eq!(shifted(vtt, 10.0), "WEBVTT\n\n00:00:00.000 --> 00:00:02.500 line:80%\nhalf\n\n00:59:50.000 --> 00:59:51.000\nlate --> r");
}

#[test]
fn orders_arrive_as_the_page_writes_them() {
    let of = |s: &str| serde_json::from_str::<Order>(s).unwrap();
    assert_eq!(of(r#"{"do":"seek","to":12.5}"#), Order::Seek(12.5));
    assert_eq!(of(r#"{"do":"stop"}"#), Order::Stop);
    assert!(matches!(serde_json::from_str(r#"{"file":"C:\\a.srt"}"#).unwrap(), Subtitles::File(_)));
    assert!(matches!(serde_json::from_str(r#"{"stream":3}"#).unwrap(), Subtitles::Stream(3)));
}

#[derive(Default)]
struct Set {
    state: String,
    uri: String,
    actions: Vec<String>,
    /// What it got from the film's address each time it was told to play.
    got: Vec<Vec<u8>>,
    /// Gives up on films whose address ends like this.
    hates: &'static str,
}

/// A DLNA television that fetches what it is told to play.
fn television(hates: &'static str) -> (find::Dlna, Arc<Mutex<Set>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = Url::parse(&format!("http://{}/av", listener.local_addr().unwrap())).unwrap();
    let set = Arc::new(Mutex::new(Set { state: "STOPPED".into(), hates, ..Default::default() }));
    let own = set.clone();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            let (head, body) = loop {
                let n = s.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).into_owned();
                if let Some((h, b)) = text.split_once("\r\n\r\n") {
                    if b.len() >= header(h, "content-length").unwrap().parse().unwrap() {
                        break (h.to_string(), b.to_string());
                    }
                }
            };
            let action = header(&head, "soapaction").unwrap().trim_matches('"').split('#').nth(1).unwrap().to_string();
            let field = |tag: &str| {
                let doc = roxmltree::Document::parse(&body).unwrap();
                let found = doc.descendants().find(|n| n.tag_name().name() == tag).and_then(|n| n.text()).unwrap_or("").to_string();
                found
            };
            let mut set = own.lock().unwrap();
            let mut fields = String::new();
            match action.as_str() {
                "SetAVTransportURI" => set.uri = field("CurrentURI"),
                "Play" if set.uri.ends_with(set.hates) && !set.hates.is_empty() => set.state = "HATED".into(),
                "Play" => {
                    if set.state != "PAUSED_PLAYBACK" {
                        let url = Url::parse(&set.uri).unwrap();
                        let mut film = std::net::TcpStream::connect(url.address().unwrap()).unwrap();
                        write!(film, "GET {} HTTP/1.1\r\nHost: x\r\nRange: bytes=0-\r\n\r\n", url.path).unwrap();
                        let mut all = Vec::new();
                        film.read_to_end(&mut all).unwrap();
                        let body = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                        set.got.push(all.split_off(body));
                    }
                    set.state = "PLAYING".into();
                }
                "Pause" => set.state = "PAUSED_PLAYBACK".into(),
                "Stop" => set.state = "STOPPED".into(),
                "GetTransportInfo" => {
                    let (state, status) = if set.state == "HATED" { ("STOPPED", "ERROR_OCCURRED") } else { (set.state.as_str(), "OK") };
                    fields = format!("<CurrentTransportState>{state}</CurrentTransportState><CurrentTransportStatus>{status}</CurrentTransportStatus>");
                }
                "GetPositionInfo" => fields = "<RelTime>0:00:01</RelTime>".into(),
                _ => {}
            }
            let said = if action == "Seek" { format!("Seek {}", field("Target")) } else { action };
            if !said.starts_with("Get") {
                set.actions.push(said);
            }
            drop(set);
            let xml = format!("<e><b><r>{fields}</r></b></e>");
            write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{xml}", xml.len()).unwrap();
        }
    });
    (find::Dlna { transport: at, transport_type: "urn:schemas-upnp-org:service:AVTransport:1".into(), rendering: None, connection: None }, set)
}

fn status() -> Status {
    Status { session: 1, tv: "TV".into(), state: State::Loading, time: 0.0, volume: None, converting: false, without_subtitles: false, error: None }
}

/// A 12 s film with a key frame every 4 s, or `None` (with a note) without ffmpeg.
fn film(dir: &Path, name: &str) -> Option<PathBuf> {
    let Some(tools) = ffmpeg::tools() else {
        eprintln!("skipped: no ffmpeg");
        return None;
    };
    let path = dir.join(name);
    let made = ffmpeg::command(&tools.ffmpeg)
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25:duration=12", "-f", "lavfi", "-i", "sine=duration=12"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "100", "-sc_threshold", "0", "-pix_fmt", "yuv420p", "-c:a", "ac3"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    Some(path)
}

fn job(to: To, path: PathBuf, sink: &[&str]) -> Job {
    let probe = ffmpeg::probe(&path).unwrap();
    let sink: Vec<String> = sink.iter().map(|s| s.to_string()).collect();
    Job { to, title: "Film".into(), ways: plan::ways(to, &path, Some(&probe), 0, &sink), path, probe: Some(probe), audio: 0, vtt: None }
}

/// What the television got, as ffprobe sees it.
fn probed(dir: &Path, bytes: &[u8], ending: &str) -> MediaProbe {
    let path = dir.join(format!("got.{ending}"));
    std::fs::write(&path, bytes).unwrap();
    ffmpeg::probe(&path).unwrap()
}

#[test]
fn a_television_gets_the_file_itself_and_jumps_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = film(dir.path(), "a.mkv") else { return };
    let (at, set) = television("");
    let server = Server::start(Ipv4Addr::LOCALHOST).unwrap();
    let (tx, rx) = channel();
    let told = Mutex::new(Vec::new());
    let mut st = status();
    let tell = |s: &Status| {
        let mut told = told.lock().unwrap();
        told.push(s.clone());
        match s.state {
            State::Playing => tx.send(Order::Pause).unwrap(),
            State::Paused => {
                tx.send(Order::Seek(2.0)).unwrap();
                tx.send(Order::Seek(9.0)).unwrap();
                tx.send(Order::Stop).unwrap();
            }
            _ => {}
        }
    };
    run(&mut dlna::Renders::new(at), &server, &job(To::Dlna, path.clone(), &["video/x-mkv"]), 5.0, &rx, &mut st, &tell);
    assert_eq!((st.state, st.converting), (State::Ended, false));
    let set = set.lock().unwrap();
    assert!(set.got[0] == std::fs::read(&path).unwrap(), "the same bytes");
    assert_eq!(set.actions, ["Stop", "SetAVTransportURI", "Play", "Seek 0:00:05", "Pause"], "the jumps give way to the stop after them");
    drop(set);
    let states: Vec<State> = told.lock().unwrap().iter().map(|s| s.state).collect();
    assert_eq!(states, [State::Loading, State::Playing, State::Paused, State::Ended]);
}

#[test]
fn a_television_that_cannot_play_the_file_gets_it_converted_from_a_key_frame() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = film(dir.path(), "b.mkv") else { return };
    let (at, set) = television(".mkv");
    let server = Server::start(Ipv4Addr::LOCALHOST).unwrap();
    let (tx, rx) = channel();
    let mut st = status();
    let tell = |s: &Status| {
        if s.state == State::Playing {
            tx.send(Order::Stop).unwrap();
        }
    };
    run(&mut dlna::Renders::new(at), &server, &job(To::Dlna, path, &[]), 6.0, &rx, &mut st, &tell);
    assert_eq!((st.state, st.converting), (State::Ended, true));
    assert!((st.time - 5.0).abs() < 0.05, "4 s, the key frame before 6, and the second it has played: {}", st.time);
    let p = probed(dir.path(), &set.lock().unwrap().got[0], "ts");
    assert_eq!((p.video.unwrap().codec_name.as_str(), p.audio[0].codec_name.as_str()), ("h264", "ac3"));
    assert!((p.duration.unwrap() - 8.0).abs() < 0.3, "{:?}", p.duration);
}

#[test]
fn a_chromecast_gets_an_mp4_with_aac_both_copied_and_encoded() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = film(dir.path(), "c.mkv") else { return };
    let job = job(To::Cast, path, &[]);
    assert!(matches!(job.ways[..], [Way::Copy { .. }, Way::Encode { .. }]), "{:?}", job.ways);
    let server = Server::start(Ipv4Addr::LOCALHOST).unwrap();
    for way in &job.ways {
        let args = plan::args(To::Cast, way, &job.path, job.probe.as_ref().unwrap(), 0, 4.001);
        let url = Url::parse(&server.put(Item::Pipe { args, mime: way.mime().into() }, "mp4")).unwrap();
        let mut s = std::net::TcpStream::connect(url.address().unwrap()).unwrap();
        write!(s, "GET {} HTTP/1.1\r\n\r\n", url.path).unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let body = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let p = probed(dir.path(), &all[body..], "mp4");
        assert_eq!((p.video.unwrap().codec_name.as_str(), p.audio[0].codec_name.as_str()), ("h264", "aac"), "{way:?}");
        assert!((p.duration.unwrap() - 8.0).abs() < 0.3, "{way:?}: {:?}", p.duration);
        // No later part of a film that is made on the way.
        assert_eq!(request(&url, "GET", &[("Range", "bytes=500-")], "", Duration::from_secs(5)).unwrap().0, 416);
    }
}

#[test]
fn the_ways_fit_the_television() {
    use plan::ways;
    let probe = |video: &str, pix: &str, audio: &str| {
        let json = format!(
            r#"{{"streams":[{{"index":0,"codec_type":"video","codec_name":"{video}","width":1920,"height":1080,"pix_fmt":"{pix}"}},{{"index":1,"codec_type":"audio","codec_name":"{audio}","channels":2}}],"format":{{"duration":"60"}}}}"#
        );
        ffmpeg::parse_probe(json.as_bytes(), Path::new("x")).unwrap()
    };
    let kinds = |to, name: &str, p: Option<&MediaProbe>, audio, sink: &[&str]| -> String {
        let sink: Vec<String> = sink.iter().map(|s| s.to_string()).collect();
        ways(to, Path::new(name), p, audio, &sink)
            .iter()
            .map(|w| match w {
                Way::Direct { .. } => 'd',
                Way::Copy { .. } => 'c',
                Way::Encode { .. } => 'e',
            })
            .collect()
    };
    let plain = probe("h264", "yuv420p", "aac");
    assert_eq!(kinds(To::Cast, "a.mp4", Some(&plain), 0, &[]), "dce");
    assert_eq!(kinds(To::Cast, "a.MKV", Some(&plain), 0, &[]), "ce");
    assert_eq!(kinds(To::Cast, "a.mp4", Some(&plain), 1, &[]), "ce", "another sound track");
    assert_eq!(kinds(To::Cast, "a.mp4", Some(&probe("h264", "yuv420p", "ac3")), 0, &[]), "ce");
    assert_eq!(kinds(To::Cast, "a.mkv", Some(&probe("h264", "yuv420p10le", "aac")), 0, &[]), "e", "10-bit H.264");
    assert_eq!(kinds(To::Cast, "a.mkv", Some(&probe("hevc", "yuv420p10le", "aac")), 0, &[]), "ce");
    assert_eq!(kinds(To::Dlna, "a.mkv", Some(&probe("hevc", "yuv420p10le", "eac3")), 0, &["video/x-mkv"]), "de");
    assert_eq!(kinds(To::Dlna, "a.mkv", Some(&plain), 0, &["video/mp4"]), "ce", "a television without MKV");
    assert_eq!(kinds(To::Dlna, "a.mp4", None, 0, &[]), "d", "without ffmpeg");
    assert_eq!(kinds(To::Cast, "a.mkv", None, 0, &[]), "");
}
