//! Films on the television. Lumen looks for televisions only when asked to, serves the one film to
//! the one television while it plays, and remembers neither afterwards.

pub mod cast;
pub mod dlna;
pub mod find;
pub mod net;
pub mod plan;
pub mod renderer;
pub mod serve;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::{blocking, lock};
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::ffmpeg::{self, MediaProbe};
use find::{Kind, Tv};
use plan::{To, Way};
use renderer::{Film, Phase, Renderer};
use serve::{Item, Server};

/// How often the television is asked where it is.
const TICK: Duration = Duration::from_millis(1000);
/// A television that has not begun after this long gets the film another way.
const BEGIN: Duration = Duration::from_secs(30);
/// Questions in a row without an answer before the television counts as gone.
const LOST: u32 = 5;

static FOUND: Mutex<Vec<Tv>> = Mutex::new(Vec::new());
static ORDERS: Mutex<Option<(u64, Sender<Order>)>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TvInfo {
    pub id: String,
    pub name: String,
    /// "Chromecast" or "DLNA": a television with both is listed twice.
    pub kind: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Loading,
    Playing,
    Paused,
    /// Over: the film ended, or was stopped here or at the television.
    Ended,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub session: u64,
    pub tv: String,
    pub state: State,
    /// Seconds into the film.
    pub time: f64,
    pub volume: Option<f64>,
    /// It is converted on the way.
    pub converting: bool,
    /// Subtitles were chosen but this television gets none.
    pub without_subtitles: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", tag = "do", content = "to")]
pub enum Order {
    Play,
    Pause,
    Seek(f64),
    Volume(f64),
    Stop,
}

/// The chosen subtitles: a file next to the film, or a stream inside it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Subtitles {
    File(String),
    Stream(u32),
}

struct Job {
    to: To,
    path: PathBuf,
    title: String,
    probe: Option<MediaProbe>,
    audio: usize,
    ways: Vec<Way>,
    vtt: Option<String>,
}

/// "00:01:02.500" or "01:02.500".
fn vtt_time(s: &str) -> Option<f64> {
    let parts: Vec<f64> = s.split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (2..=3).contains(&parts.len()).then(|| parts.iter().fold(0.0, |sum, p| sum * 60.0 + p))
}

/// The subtitles for a film that begins `offset` seconds in: earlier, and without those already over.
fn shifted(vtt: &str, offset: f64) -> String {
    if offset <= 0.0 {
        return vtt.to_string();
    }
    let print = |t: f64| {
        let ms = (t.max(0.0) * 1000.0).round() as u64;
        format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    let text = vtt.replace("\r\n", "\n");
    let blocks = text.split("\n\n").filter_map(|block| {
        let Some((line, a, b, rest)) = block.lines().find_map(|l| {
            let (a, b) = l.split_once("-->")?;
            let b = b.trim_start();
            let (b, rest) = b.split_once(' ').unwrap_or((b, ""));
            Some((l, vtt_time(a.trim())?, vtt_time(b)?, rest))
        }) else {
            return Some(block.to_string());
        };
        (b > offset).then(|| block.replacen(line, format!("{} --> {} {rest}", print(a - offset), print(b - offset)).trim_end(), 1))
    });
    blocks.collect::<Vec<_>>().join("\n\n")
}

/// Sends the film the way `way` says, from `at` on. Gives the film's time at the start of what the
/// television gets.
fn send(tv: &mut dyn Renderer, server: &Server, job: &Job, way: &Way, at: f64) -> Result<f64, MediaError> {
    server.clear();
    let mime = way.mime().to_string();
    let (item, offset, ending) = match (way, &job.probe) {
        (Way::Direct { .. }, _) => (
            Item::File { path: job.path.clone(), mime: mime.clone() },
            0.0,
            job.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
        ),
        (_, None) => return Err(MediaError::Unsupported(ffmpeg::MISSING.into())),
        (_, Some(probe)) => {
            let from = if matches!(way, Way::Copy { .. }) { plan::key_frame(&job.path, probe, at)? } else { at };
            let args = plan::args(job.to, way, &job.path, probe, job.audio, from);
            (Item::Pipe { args, mime: mime.clone() }, from, if job.to == To::Cast { "mp4" } else { "ts" }.to_string())
        }
    };
    let url = server.put(item, &ending);
    let subtitles = job.vtt.as_ref().filter(|_| job.to == To::Cast).map(|v| server.put(Item::Text { text: shifted(v, offset), mime: "text/vtt; charset=utf-8".into() }, "vtt"));
    let duration = job.probe.as_ref().and_then(|p| p.duration).map(|d| (d - offset).max(0.0));
    let start = (at - offset).max(0.0);
    // A converted film can only be played from where it begins.
    let start = if matches!(way, Way::Direct { .. }) { start } else { 0.0 };
    tv.load(&Film { url, mime, title: job.title.clone(), subtitles, start, duration }).map_err(|e| MediaError::Io(e.to_string()))?;
    Ok(offset)
}

/// Plays `job` until it ends or is stopped. Every change goes to `tell`.
fn run(tv: &mut dyn Renderer, server: &Server, job: &Job, at: f64, orders: &Receiver<Order>, status: &mut Status, tell: &dyn Fn(&Status)) {
    let mut ways = job.ways.iter().peekable();
    let mut why = "the television can't play this film".to_string();
    status.time = at;
    'way: while let Some(way) = ways.next() {
        let direct = matches!(way, Way::Direct { .. });
        status.converting = !direct;
        status.state = State::Loading;
        tell(status);
        let mut offset = match send(tv, server, job, way, status.time) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("lumen: the television did not take the film ({way:?}): {e}");
                why = e.to_string();
                continue;
            }
        };
        let mut sent = Instant::now();
        let mut begun = false;
        let mut silent = 0;
        loop {
            let order = match orders.recv_timeout(TICK) {
                Ok(o) => Some(o),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Order::Stop),
            };
            // Dragging along the bar gives many: only the last of them counts.
            let order = order.map(|mut o| {
                while let (Order::Seek(_), Ok(next)) = (o, orders.try_recv()) {
                    o = next;
                }
                o
            });
            let done = match order {
                None => Ok(()),
                Some(Order::Stop) => {
                    status.state = State::Ended;
                    tell(status);
                    return;
                }
                Some(Order::Play) => tv.play(),
                Some(Order::Pause) => tv.pause(),
                Some(Order::Volume(v)) => tv.set_volume(v.clamp(0.0, 1.0)),
                Some(Order::Seek(t)) => {
                    status.time = t.max(0.0);
                    if direct {
                        tv.seek(status.time)
                    } else {
                        status.state = State::Loading;
                        tell(status);
                        (sent, begun) = (Instant::now(), false);
                        send(tv, server, job, way, status.time).map(|o| offset = o).map_err(|e| io::Error::other(e.to_string()))
                    }
                }
            };
            if let Err(e) = done {
                eprintln!("lumen: the television refused {order:?}: {e}");
            }
            let report = match tv.report() {
                Ok(r) => r,
                Err(e) => {
                    silent += 1;
                    if silent < LOST {
                        continue;
                    }
                    eprintln!("lumen: the television stopped answering: {e}");
                    status.state = State::Failed;
                    status.error = Some("The TV stopped answering".into());
                    tell(status);
                    return;
                }
            };
            silent = 0;
            let was = status.clone();
            status.volume = report.volume.or(status.volume);
            match report.phase {
                Phase::Playing | Phase::Paused => {
                    begun = true;
                    status.state = if report.phase == Phase::Playing { State::Playing } else { State::Paused };
                    if let Some(t) = report.time {
                        status.time = offset + t;
                    }
                }
                Phase::Ended if begun => {
                    status.state = State::Ended;
                    tell(status);
                    return;
                }
                Phase::Failed | Phase::Ended => {
                    why = "the television gave up on the film".into();
                    eprintln!("lumen: the television gave up on the film ({way:?})");
                    continue 'way;
                }
                Phase::Loading if !begun && sent.elapsed() > BEGIN => {
                    why = "the film did not begin on the television".into();
                    eprintln!("lumen: the film did not begin on the television ({way:?})");
                    continue 'way;
                }
                Phase::Loading => status.state = State::Loading,
            }
            if *status != was {
                tell(status);
            }
        }
    }
    status.state = State::Failed;
    status.error = Some(if job.probe.is_none() { ffmpeg::MISSING.into() } else { why });
    tell(status);
}

/// The computer stays awake while its film plays on the television; its own screen may turn off.
/// The request belongs to this thread and ends with it.
fn stay_awake() {
    use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
    // SAFETY: plain Win32 call on this thread; 0 means it failed.
    if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) }.0 == 0 {
        eprintln!("lumen: could not keep the computer awake for the television");
    }
}

fn connect(tv: &Tv) -> Result<(Box<dyn Renderer>, To, Vec<String>), MediaError> {
    Ok(match &tv.kind {
        Kind::Cast { port } => (Box::new(cast::Cast::connect(tv.ip, *port)?), To::Cast, Vec::new()),
        Kind::Dlna(d) => (Box::new(dlna::Renders::new(d.clone())), To::Dlna, dlna::sink(d)),
    })
}

/// Looks for televisions for about three seconds.
#[tauri::command]
pub async fn tv_search(app: AppHandle) -> Result<Vec<TvInfo>, MediaError> {
    blocking(&app, |_, _| {
        let found = find::search();
        let list = found
            .iter()
            .map(|t| TvInfo { id: t.id.clone(), name: t.name.clone(), kind: if matches!(t.kind, Kind::Cast { .. }) { "Chromecast" } else { "DLNA" } })
            .collect();
        *lock(&FOUND) = found;
        Ok(list)
    })
    .await
}

/// Plays the film on the television `id` of the last search. Returns the session's number at once;
/// what happens comes as "tv-status" events. A film already on a television is stopped.
#[tauri::command]
pub async fn tv_play(app: AppHandle, id: String, path: String, at: f64, audio: usize, subtitles: Option<Subtitles>) -> Result<u64, MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        if let Some(Subtitles::File(file)) = &subtitles {
            check_allowed(&st.allow, file)?;
        }
        let tv = lock(&FOUND).iter().find(|t| t.id == id).cloned().ok_or_else(|| MediaError::NotFound("the television".into()))?;
        let session = NEXT.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        if let Some((_, old)) = lock(&ORDERS).replace((session, tx)) {
            let _ = old.send(Order::Stop);
        }
        let app = app.clone();
        std::thread::Builder::new()
            .name("tv".into())
            .spawn(move || {
                let tell = |s: &Status| {
                    if let Err(e) = app.emit("tv-status", s) {
                        eprintln!("lumen: no tv-status event: {e}");
                    }
                };
                let mut status = Status {
                    session,
                    tv: tv.name.clone(),
                    state: State::Loading,
                    time: at,
                    volume: None,
                    converting: false,
                    without_subtitles: false,
                    error: None,
                };
                tell(&status);
                stay_awake();
                if let Err(e) = play(&app, &tv, PathBuf::from(path), at, audio, subtitles, &rx, &mut status, &tell) {
                    eprintln!("lumen: no film on the television: {e}");
                    status.state = State::Failed;
                    status.error = Some(e.to_string());
                    tell(&status);
                }
                let mut now = lock(&ORDERS);
                if now.as_ref().is_some_and(|(s, _)| *s == session) {
                    *now = None;
                }
            })
            .map_err(MediaError::from)?;
        Ok(session)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
fn play(app: &AppHandle, tv: &Tv, path: PathBuf, at: f64, audio: usize, subtitles: Option<Subtitles>, orders: &Receiver<Order>, status: &mut Status, tell: &dyn Fn(&Status)) -> Result<(), MediaError> {
    let probe = match ffmpeg::probe(&path) {
        Ok(p) => Some(p),
        // Without ffmpeg the television still gets files it plays by itself.
        Err(MediaError::Unsupported(m)) if m == ffmpeg::MISSING => None,
        Err(e) => return Err(e),
    };
    let (mut renderer, to, sink) = connect(tv)?;
    let vtt = match subtitles {
        Some(_) if to == To::Dlna => {
            status.without_subtitles = true;
            None
        }
        Some(Subtitles::File(file)) => Some(crate::movie::read_subtitles(Path::new(&file))?),
        Some(Subtitles::Stream(n)) => {
            // Pictures of text (Blu-ray, DVD) can't be sent: the film goes without.
            let read = app.state::<crate::subtitle_store::SubtitleStore>().get(&path, n, &|_| {});
            status.without_subtitles = read.is_err();
            read.map_err(|e| eprintln!("lumen: no subtitles for the television: {e}")).ok()
        }
        None => None,
    };
    let job = Job {
        to,
        title: path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        ways: plan::ways(to, &path, probe.as_ref(), audio, &sink),
        path,
        probe,
        audio,
        vtt,
    };
    let server = Server::start(tv.ip)?;
    run(renderer.as_mut(), &server, &job, at, orders, status, tell);
    if let Err(e) = renderer.stop() {
        eprintln!("lumen: the television was not told to stop: {e}");
    }
    Ok(())
}

/// An order for the film `session`; ignored when that one is over.
#[tauri::command]
pub fn tv_order(session: u64, order: Order) {
    if let Some((s, tx)) = lock(&ORDERS).as_ref() {
        if *s == session {
            let _ = tx.send(order);
        }
    }
}

#[cfg(test)]
mod tests;
