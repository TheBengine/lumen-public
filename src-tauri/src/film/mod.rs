//! The film engine: libmpv draws the video in a window of its own under the webview, which is
//! see-through where the picture goes. Lumen's controls, notes and menus stay the web page's.
//!
//! One player is kept for the whole run of films (a new one costs about half a second) and let go
//! of a while after the last film closed. The page numbers every film it opens; calls and events
//! carry that number, so nothing meant for a film already left reaches the next one.

pub mod display;
pub mod ffi;
pub mod music;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use windows::Win32::Foundation::HWND;

use crate::commands::blocking;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::protocol::ProtocolState;
use ffi::{Happened, Mpv};

pub const EVENT_FILM: &str = "film";
/// The player is let go of this long after the last film closed.
const KEEP_PLAYER: Duration = Duration::from_secs(20);
/// The playing time is told at most this often.
const TIME_STEP: Duration = Duration::from_millis(100);

/// What the page is told about by itself.
const OBSERVED: [&str; 8] = ["time-pos", "duration", "pause", "eof-reached", "track-list", "chapter-list", "video-params", "container-fps"];

/// Properties the page may change as they are. Everything that names a file or a filter has a
/// command of its own.
const SETTABLE: [&str; 28] = [
    "pause", "alang", "speed", "volume", "mute", "aid", "sid", "secondary-sid", "audio-delay", "sub-delay", "sub-scale", "sub-pos", "sub-visibility",
    "sub-ass-override", "loop-file", "deinterlace", "video-rotate", "video-zoom", "video-pan-x", "video-pan-y", "video-aspect-override", "brightness",
    "contrast", "saturation", "audio-device", "audio-exclusive", "audio-spdif", "audio-channels",
];
/// Properties the page may ask for.
const READABLE: [&str; 9] = [
    "audio-device-list", "frame-drop-count", "decoder-frame-drop-count", "video-params", "video-target-params", "hwdec-current", "audio-params",
    "audio-out-params", "deinterlace-active",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FilmEvent {
    id: u64,
    name: String,
    value: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

struct Player {
    mpv: Arc<Mpv>,
    host: isize,
    stop: Arc<AtomicBool>,
    events: Option<std::thread::JoinHandle<()>>,
}

#[derive(Default)]
struct Inner {
    player: Option<Player>,
    /// The film on screen; 0 when none is.
    current: u64,
    closed_at: Option<Instant>,
}

/// Managed by the app.
#[derive(Default)]
pub struct Film {
    inner: Mutex<Inner>,
    /// Held while a player is made or let go of. Never taken on the main thread, which both need.
    building: Mutex<()>,
    /// The highest film number closed: an open that comes late for it does nothing.
    closed: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn engine(e: String) -> MediaError {
    MediaError::Decode(format!("film engine: {e}"))
}

/// Runs `f` on the main thread, which owns every window, and waits for its answer.
fn on_main<T: Send + 'static>(app: &AppHandle, f: impl FnOnce(&WebviewWindow) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let r = handle.get_webview_window("main").ok_or_else(|| "the main window is gone".to_string()).and_then(|w| f(&w));
        // The caller waits for exactly this answer; it can only be gone when Lumen is closing.
        let _ = tx.send(r);
    })
    .map_err(|e| e.to_string())?;
    rx.recv().map_err(|_| "the main thread did not answer".to_string())?
}

mod host {
    //! The black window the picture is drawn in: a child of Lumen's window, below the webview.
    use super::Area;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SetWindowPos, HWND_BOTTOM, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SWP_SHOWWINDOW, WINDOW_EX_STYLE, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    };

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }

    pub fn create(parent: HWND) -> Result<isize, String> {
        static CLASS: std::sync::Once = std::sync::Once::new();
        // SAFETY: called on the main thread, which owns `parent`; the class lives as long as Lumen.
        unsafe {
            let module = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            CLASS.call_once(|| {
                let class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(proc),
                    hInstance: module.into(),
                    hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    lpszClassName: w!("LumenFilm"),
                    ..Default::default()
                };
                if RegisterClassExW(&class) == 0 {
                    eprintln!("lumen: the film window's class could not be registered: {}", windows::core::Error::from_thread());
                }
            });
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("LumenFilm"),
                w!(""),
                // Not WS_CLIPSIBLINGS: that leaves out all that lies under the webview, which is everything.
                WS_CHILD | WS_CLIPCHILDREN,
                0,
                0,
                16,
                16,
                Some(parent),
                None,
                Some(module.into()),
                None,
            )
            .map(|h| h.0 as isize)
            .map_err(|e| e.to_string())
        }
    }
    fn hwnd(host: isize) -> HWND {
        HWND(host as *mut _)
    }
    pub fn place(host: isize, a: Area) {
        // SAFETY: this process's own window, on the thread that made it.
        if let Err(e) = unsafe { SetWindowPos(hwnd(host), Some(HWND_BOTTOM), a.x, a.y, a.width.max(1), a.height.max(1), SWP_NOACTIVATE | SWP_SHOWWINDOW) } {
            eprintln!("lumen: the film window could not be placed: {e}");
        }
    }
    pub fn hide(host: isize) {
        // SAFETY: as above.
        if let Err(e) = unsafe { SetWindowPos(hwnd(host), None, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_HIDEWINDOW) } {
            eprintln!("lumen: the film window could not be hidden: {e}");
        }
    }
    pub fn destroy(host: isize) {
        // SAFETY: as above; mpv let go of it before.
        if let Err(e) = unsafe { DestroyWindow(hwnd(host)) } {
            eprintln!("lumen: the film window could not be closed: {e}");
        }
    }
}

/// Makes the webview see-through where the page paints nothing (or solid again).
fn see_through(window: &WebviewWindow, on: bool) {
    let res = window.with_webview(move |wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Controller2, COREWEBVIEW2_COLOR};
        use windows::core::Interface;
        // The solid colour is the window's own (tauri.conf.json, --bg).
        let color = if on { COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 } } else { COREWEBVIEW2_COLOR { A: 255, R: 0x0e, G: 0x0e, B: 0x0f } };
        // SAFETY: COM calls on the webview's own controller, on the thread `with_webview` runs us on.
        if let Err(e) = unsafe { wv.controller().cast::<ICoreWebView2Controller2>().and_then(|c| c.SetDefaultBackgroundColor(color)) } {
            eprintln!("lumen: the webview's background could not be changed: {e}");
        }
    });
    if let Err(e) = res {
        eprintln!("lumen: could not reach the webview to change its background: {e}");
    }
}

fn options(host: isize) -> Vec<(&'static str, String)> {
    [
        ("config", "no"),
        ("terminal", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
        ("osc", "no"),
        ("osd-level", "0"),
        ("input-default-bindings", "no"),
        ("input-vo-keyboard", "no"),
        ("input-cursor", "no"),
        ("cursor-autohide", "no"),
        ("idle", "yes"),
        ("keep-open", "yes"),
        ("vo", "gpu-next"),
        ("gpu-api", "d3d11"),
        ("hwdec", "auto-safe"),
        ("deinterlace", "auto"),
        ("background", "color"),
        ("background-color", "#000000"),
        // Lumen finds the files next to a film itself.
        ("sub-auto", "no"),
        ("audio-file-auto", "no"),
        ("cover-art-auto", "no"),
        // Plain text subtitles look like Lumen's: white on a see-through black box. Styled ones
        // (ASS) keep the look their makers gave them.
        ("sub-font", "Segoe UI"),
        ("sub-font-size", "42"),
        ("sub-color", "#FFFFFFFF"),
        ("sub-border-style", "background-box"),
        ("sub-back-color", "#99000000"),
        ("sub-outline-size", "0"),
        ("sub-shadow-offset", "6"),
        ("audio-client-name", "Lumen"),
        ("volume-max", "150"),
        ("screenshot-format", "png"),
        ("screenshot-high-bit-depth", "no"),
        ("screenshot-png-compression", "3"),
        // The keyboard's media keys and Windows' media overlay; the keys come back as messages.
        ("media-controls", "yes"),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.to_string()))
    .chain([("wid", host.to_string())])
    .collect()
}

/// Media keys mpv gets from Windows, handed to the page.
const MEDIA_KEYS: [(&str, &str); 6] = [("NEXT", "next"), ("PREV", "prev"), ("PLAYPAUSE", "toggle"), ("PLAY", "play"), ("PAUSE", "pause"), ("STOP", "pause")];

/// Holds playing time back to one message per `TIME_STEP`; the last one always gets through.
struct TimeGate {
    last: Option<Instant>,
    held: Option<Value>,
}
impl TimeGate {
    fn pass(&mut self, value: Value, now: Instant) -> Option<Value> {
        if self.last.is_some_and(|t| now.duration_since(t) < TIME_STEP) {
            self.held = Some(value);
            return None;
        }
        self.last = Some(now);
        self.held = None;
        Some(value)
    }
    fn flush(&mut self, now: Instant) -> Option<Value> {
        let v = self.held.take()?;
        self.last = Some(now);
        Some(v)
    }
}

/// How long mpv must say that a file is over before it is believed away from the file's end.
const END_CONFIRM: Duration = Duration::from_millis(200);

/// Whether the file has ended. While a file starts, mpv says for a moment that it has.
#[derive(Default)]
struct EndCheck {
    due: Option<Instant>,
}

impl EndCheck {
    /// mpv said so: true when it is certain, else `confirm` tells later.
    fn told(&mut self, mpv: &Mpv, now: Instant) -> bool {
        let number = |name| mpv.get(name).ok().and_then(|v| v.as_f64());
        let there = matches!((number("time-pos"), number("duration")), (Some(t), Some(d)) if d - t <= (d / 2.0).min(0.5));
        self.due = if there { None } else { Some(now + END_CONFIRM) };
        there
    }
    fn confirm(&mut self, mpv: &Mpv, now: Instant) -> bool {
        if self.due.is_none_or(|due| now < due) {
            return false;
        }
        self.due = None;
        mpv.get("eof-reached").is_ok_and(|v| v == true)
    }
    /// How long to wait for the next event, at most `most`.
    fn wait(&self, most: f64) -> f64 {
        self.due.map_or(most, |due| due.saturating_duration_since(Instant::now()).as_secs_f64().min(most))
    }
}

/// The files one player was given.
#[derive(Default)]
struct Files {
    /// mpv's number for each file, and the page's.
    of: Mutex<HashMap<i64, u64>>,
    /// The newest of the page's numbers `load_later` has been answered for.
    answered: AtomicU64,
}

/// Tells the page what one player does, as `event`s.
fn listen(app: &AppHandle, event: &str, mpv: &Mpv, files: &Files, stop: &AtomicBool) {
    let mut id = 0u64;
    let mut end = EndCheck::default();
    let mut gate = TimeGate { last: None, held: None };
    let send = |id: u64, name: &str, value: Value| {
        if id == 0 {
            return;
        }
        if let Err(e) = app.emit(event, FilmEvent { id, name: name.into(), value }) {
            eprintln!("lumen: a film event could not be sent: {e}");
        }
    };
    // A property that has no value yet is told once it has one.
    let tell = |id: u64, name: &str| {
        if let Ok(value) = mpv.get(name) {
            send(id, name, value);
        }
    };
    while !stop.load(Ordering::Acquire) {
        let happened = mpv.wait(end.wait(if gate.held.is_some() { TIME_STEP.as_secs_f64() } else { 3600.0 }));
        if end.confirm(mpv, Instant::now()) {
            send(id, "eof-reached", Value::Bool(true));
        }
        let is_time = matches!(&happened, Happened::Property { name, .. } if name == "time-pos");
        if !is_time {
            if let Some(v) = gate.flush(Instant::now()) {
                send(id, "time-pos", v);
            }
        }
        match happened {
            Happened::Nothing => {}
            Happened::Shutdown => return,
            Happened::Log { prefix, level, text } => eprintln!("lumen: mpv {level} [{prefix}] {text}"),
            Happened::Refused(e) => eprintln!("lumen: the film engine refused a request: {e}"),
            Happened::Overflow => eprintln!("lumen: film events were lost"),
            Happened::Entry { id: film, entry } => {
                lock(&files.of).insert(entry, film);
                files.answered.fetch_max(film, Ordering::AcqRel);
            }
            Happened::NotOpened { id: film, error } => {
                files.answered.fetch_max(film, Ordering::AcqRel);
                send(film, "failed", Value::String(error));
            }
            Happened::StartFile(entry) => {
                id = lock(&files.of).get(&entry).copied().unwrap_or(0);
                end = EndCheck::default();
                gate = TimeGate { last: None, held: None };
            }
            Happened::EndFile { entry, error } => {
                let film = lock(&files.of).remove(&entry).unwrap_or(0);
                if let Some(e) = error {
                    send(film, "failed", Value::String(e));
                }
                id = 0;
            }
            Happened::Loaded => {
                // mpv only tells changes: what is the same as in the film before is told here.
                for name in OBSERVED.into_iter().filter(|n| *n != "eof-reached") {
                    tell(id, name);
                }
                send(id, "eof-reached", Value::Bool(false));
                send(id, "loaded", Value::Null);
            }
            Happened::Restarted => {
                tell(id, "video-params");
                send(id, "shown", Value::Null);
            }
            Happened::Property { name, value } if is_time => {
                if let Some(v) = gate.pass(value, Instant::now()) {
                    send(id, &name, v);
                }
            }
            Happened::Property { name, value } if name == "eof-reached" && value == true => {
                if end.told(mpv, Instant::now()) {
                    send(id, &name, value);
                }
            }
            Happened::Property { name, value } => send(id, &name, value),
            Happened::Message(args) => {
                if let [what, key] = args.as_slice() {
                    if what == "lumen-key" {
                        send(id, "key", Value::String(key.clone()));
                    }
                }
            }
        }
    }
}

fn build(app: &AppHandle) -> Result<Player, String> {
    if ffi::api().is_none() {
        return Err("not installed".into());
    }
    let host = on_main(app, |w| host::create(w.hwnd().map_err(|e| e.to_string())?))?;
    let made = Mpv::new(&options(host)).and_then(|mpv| {
        for name in OBSERVED {
            mpv.observe(name).map_err(|e| format!("{name}: {e}"))?;
        }
        for (key, message) in MEDIA_KEYS {
            mpv.command(&["keybind", key, &format!("script-message lumen-key {message}")])?;
        }
        Ok(mpv)
    });
    let mpv = match made {
        Ok(m) => Arc::new(m),
        Err(e) => {
            on_main(app, move |_| {
                host::destroy(host);
                Ok(())
            })?;
            return Err(e);
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let events = {
        let (app, mpv, stop) = (app.clone(), mpv.clone(), stop.clone());
        std::thread::Builder::new().name("film-events".into()).spawn(move || listen(&app, EVENT_FILM, &mpv, &Files::default(), &stop)).map_err(|e| e.to_string())?
    };
    Ok(Player { mpv, host, stop, events: Some(events) })
}

/// Ends a player and closes its window. Not on the main thread, which mpv needs meanwhile.
fn let_go(app: &AppHandle, mut p: Player) {
    p.stop.store(true, Ordering::Release);
    p.mpv.wake();
    if let Some(t) = p.events.take() {
        if t.join().is_err() {
            eprintln!("lumen: the film events thread panicked");
        }
    }
    let host = p.host;
    drop(p);
    if let Err(e) = on_main(app, move |_| {
        host::destroy(host);
        Ok(())
    }) {
        eprintln!("lumen: the film window could not be closed: {e}");
    }
}

/// Lets go of the player once no film has been open for `KEEP_PLAYER`.
fn let_go_later(app: AppHandle) {
    let res = std::thread::Builder::new().name("film-idle".into()).spawn(move || {
        std::thread::sleep(KEEP_PLAYER);
        let film = app.state::<Film>();
        let _building = lock(&film.building);
        let player = {
            let mut inner = lock(&film.inner);
            let idle = inner.current == 0 && inner.closed_at.is_some_and(|t| t.elapsed() >= KEEP_PLAYER);
            if idle { inner.player.take() } else { None }
        };
        if let Some(p) = player {
            let_go(&app, p);
        }
    });
    if let Err(e) = res {
        eprintln!("lumen: the idle film engine stays loaded: {e}");
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenFilm {
    pub id: u64,
    pub path: String,
    pub area: Area,
    /// Properties set before the first frame (volume, track languages …), from `SETTABLE`.
    pub set: Vec<(String, String)>,
}

fn settable(name: &str) -> Result<(), MediaError> {
    if SETTABLE.contains(&name) {
        Ok(())
    } else {
        Err(MediaError::Unsupported(format!("film setting {name}")))
    }
}

fn open(app: &AppHandle, film: &Film, o: &OpenFilm) -> Result<(), MediaError> {
    for (name, _) in &o.set {
        settable(name)?;
    }
    let _building = lock(&film.building);
    let late = |film: &Film| o.id <= film.closed.load(Ordering::Acquire);
    if late(film) {
        return Ok(());
    }
    if lock(&film.inner).player.is_none() {
        let p = build(app).map_err(engine)?;
        lock(&film.inner).player = Some(p);
    }
    let (mpv, host) = {
        let mut inner = lock(&film.inner);
        // Closed while the player was being made.
        if late(film) {
            inner.closed_at = Some(Instant::now());
            let_go_later(app.clone());
            return Ok(());
        }
        inner.current = o.id;
        inner.closed_at = None;
        let p = inner.player.as_ref().ok_or_else(|| engine("the player is gone".into()))?;
        (p.mpv.clone(), p.host)
    };
    let area = o.area;
    on_main(app, move |w| {
        host::place(host, area);
        see_through(w, true);
        Ok(())
    })
    .map_err(engine)?;
    for (name, value) in &o.set {
        mpv.set_later(name, value).map_err(engine)?;
    }
    mpv.set_later("pause", "no").map_err(engine)?;
    mpv.load_later(o.id, &o.path, "").map_err(engine)?;
    // Closed meanwhile: `film_close` may have stopped the film before this one started.
    if late(film) {
        mpv.command_later(&["stop"]).map_err(engine)?;
    }
    Ok(())
}

/// Runs `f` with the player while film `id` is on screen; a call for a film already left does nothing.
fn with_player(app: &AppHandle, id: u64, f: impl FnOnce(&Player) -> Result<(), String>) -> Result<(), MediaError> {
    let film = app.state::<Film>();
    let inner = lock(&film.inner);
    match &inner.player {
        Some(p) if inner.current == id => f(p).map_err(engine),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FilmStatus {
    pub available: bool,
}

#[tauri::command]
pub async fn film_status(app: AppHandle) -> Result<FilmStatus, MediaError> {
    blocking(&app, |_, _| Ok(FilmStatus { available: ffi::installed() })).await
}

/// Opens a film; what follows comes as `film` events with its number.
#[tauri::command]
pub async fn film_open(app: AppHandle, film: OpenFilm) -> Result<(), MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &film.path)?;
        open(app, &app.state::<Film>(), &film)
    })
    .await
}

// These run on the main thread, so they keep the order the page sent them in. None of them waits
// for mpv: every call is queued.

#[tauri::command]
pub fn film_close(app: AppHandle, id: u64) -> Result<(), MediaError> {
    let film = app.state::<Film>();
    film.closed.fetch_max(id, Ordering::AcqRel);
    let mut inner = lock(&film.inner);
    if inner.current != id {
        return Ok(());
    }
    inner.current = 0;
    inner.closed_at = Some(Instant::now());
    if let Some(w) = app.get_webview_window("main") {
        see_through(&w, false);
    }
    if let Some(p) = &inner.player {
        host::hide(p.host);
        p.mpv.command_later(&["stop"]).map_err(engine)?;
    }
    drop(inner);
    let_go_later(app.clone());
    Ok(())
}

#[tauri::command]
pub fn film_place(app: AppHandle, id: u64, area: Area) -> Result<(), MediaError> {
    with_player(&app, id, |p| {
        host::place(p.host, area);
        Ok(())
    })
}

#[tauri::command]
pub fn film_set(app: AppHandle, id: u64, name: String, value: String) -> Result<(), MediaError> {
    settable(&name)?;
    with_player(&app, id, |p| p.mpv.set_later(&name, &value))
}

/// Jumps to the exact frame at `time` seconds.
#[tauri::command]
pub fn film_seek(app: AppHandle, id: u64, time: f64) -> Result<(), MediaError> {
    if !time.is_finite() {
        return Err(MediaError::Unsupported("film time".into()));
    }
    with_player(&app, id, |p| p.mpv.command_later(&["seek", &format!("{time:.4}"), "absolute+exact"]))
}

/// One frame forward or back; the film stays paused.
#[tauri::command]
pub fn film_step(app: AppHandle, id: u64, forward: bool) -> Result<(), MediaError> {
    with_player(&app, id, |p| p.mpv.command_later(&[if forward { "frame-step" } else { "frame-back-step" }]))
}

/// Adds a subtitle file; it shows up in the film's track list with its path.
#[tauri::command]
pub fn film_add_subtitles(app: AppHandle, id: u64, path: String) -> Result<(), MediaError> {
    check_allowed(&app.state::<ProtocolState>().allow, &path)?;
    with_player(&app, id, |p| p.mpv.command_later(&["sub-add", &path, "auto"]))
}

/// What changes the sound itself, on top of the volume.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct SoundEffects {
    /// 1 to 3.
    pub boost: f64,
    pub night: bool,
    pub voice: bool,
    /// The equalizer's bands (`EQ_BANDS`), dB; all 0 is off.
    #[serde(default)]
    pub eq: [f64; EQ_BANDS.len()],
}

/// The equalizer's bands, Hz: a low shelf, three bells two octaves wide, a high shelf. Must match
/// `EQ_BANDS` in src/viewer/player/equalizer.ts.
pub const EQ_BANDS: [u32; 5] = [80, 250, 1000, 4000, 10_000];
/// The most a band is turned up or down, dB.
pub const EQ_MAX_DB: f64 = 12.0;

fn equalizer(eq: &[f64; EQ_BANDS.len()]) -> Vec<String> {
    let last = EQ_BANDS.len() - 1;
    let bands = eq.iter().zip(EQ_BANDS).enumerate().filter(|(_, (g, _))| g.is_finite() && **g != 0.0);
    bands
        .map(|(i, (g, hz))| {
            let g = g.clamp(-EQ_MAX_DB, EQ_MAX_DB);
            match i {
                0 => format!("lowshelf=f={hz}:t=s:w=1:g={g:.1}"),
                i if i == last => format!("highshelf=f={hz}:t=s:w=1:g={g:.1}"),
                _ => format!("equalizer=f={hz}:t=o:w=2:g={g:.1}"),
            }
        })
        .collect()
}

/// mpv's filter list for the sound effects and `gain_db` (even loudness, 0 for films); empty when
/// there is nothing to do. All channels are kept.
fn sound_filters(e: SoundEffects, gain_db: f64) -> String {
    let mut chain = Vec::new();
    if gain_db.is_finite() && gain_db != 0.0 {
        chain.push(format!("volume={gain_db:.2}dB"));
    }
    // Turning down alone can't clip.
    let only_quieter = gain_db < 0.0;
    let before = chain.len();
    chain.extend(equalizer(&e.eq));
    if e.voice {
        chain.push("equalizer=f=2500:t=q:w=1:g=6".to_string());
    }
    if e.night {
        // As the webview player's: from −30 dB, 6:1, with the same make-up gain.
        chain.push("acompressor=threshold=0.0316:ratio=6:attack=5:release=250:knee=8:makeup=1.5".to_string());
    }
    let boost = if e.boost.is_finite() { e.boost.clamp(1.0, 3.0) } else { 1.0 };
    if boost > 1.0 {
        chain.push(format!("volume={boost:.2}"));
    }
    if chain.is_empty() {
        return String::new();
    }
    // Louder never means clipped. `latency` keeps the sound in step: without it the limiter eats
    // the last 5 ms, a gap between two songs that belong together.
    if !(only_quieter && chain.len() == before) {
        chain.push("alimiter=limit=0.97:level=false:latency=true".into());
    }
    format!("lavfi=[{}]", chain.join(","))
}

#[tauri::command]
pub fn film_sound(app: AppHandle, id: u64, effects: SoundEffects) -> Result<(), MediaError> {
    with_player(&app, id, |p| p.mpv.set_later("af", &sound_filters(effects, 0.0)))
}

/// The shader files, written to Lumen's data folder (mpv only reads shaders from files).
fn shader(dir: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
    let path = dir.join(name);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text) {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&path, text)?;
    }
    Ok(path)
}

/// Sharpening (0 to 1) and mirroring, done on the graphics card.
#[tauri::command]
pub async fn film_picture(app: AppHandle, id: u64, sharpen: f64, mirror: bool) -> Result<(), MediaError> {
    blocking(&app, move |app, _| {
        let dir = app.state::<crate::settings::DataDir>().0.join("film");
        let mut files = Vec::new();
        if mirror {
            files.push(shader(&dir, "mirror.glsl", include_str!("shaders/mirror.glsl"))?);
        }
        let sharpen = if sharpen.is_finite() { sharpen.clamp(0.0, 1.0) } else { 0.0 };
        if sharpen > 0.0 {
            files.push(shader(&dir, "sharpen.glsl", include_str!("shaders/sharpen.glsl"))?);
        }
        with_player(app, id, |p| {
            p.mpv.command_later(&["change-list", "glsl-shaders", "clr", ""])?;
            for f in &files {
                p.mpv.command_later(&["change-list", "glsl-shaders", "append", &f.to_string_lossy()])?;
            }
            p.mpv.set_later("glsl-shader-opts", &format!("lumen_sharpen={sharpen:.2}"))
        })
    })
    .await
}

fn current_mpv(app: &AppHandle, id: u64) -> Result<Arc<Mpv>, MediaError> {
    let film = app.state::<Film>();
    let inner = lock(&film.inner);
    inner.player.as_ref().filter(|_| inner.current == id).map(|p| p.mpv.clone()).ok_or_else(|| engine("this film is closed".into()))
}

#[tauri::command]
pub async fn film_get(app: AppHandle, id: u64, name: String) -> Result<Value, MediaError> {
    if !READABLE.contains(&name.as_str()) {
        return Err(MediaError::Unsupported(format!("film value {name}")));
    }
    blocking(&app, move |app, _| current_mpv(app, id)?.get(&name).map_err(engine)).await
}

/// The picture on screen as a PNG in the film's own size, without subtitles.
#[tauri::command]
pub async fn film_capture(app: AppHandle, id: u64) -> Result<tauri::ipc::Response, MediaError> {
    blocking(&app, move |app, _| {
        let mpv = current_mpv(app, id)?;
        let dir = app.state::<crate::settings::DataDir>().0.join("film");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("capture-{}-{id}.png", std::process::id()));
        let shot = mpv.command(&["screenshot-to-file", &file.to_string_lossy(), "video"]).map_err(engine).and_then(|_| Ok(std::fs::read(&file)?));
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => eprintln!("lumen: {} could not be removed: {e}", file.display()),
            _ => {}
        }
        Ok(tauri::ipc::Response::new(shot?))
    })
    .await
}

fn main_hwnd(app: &AppHandle) -> Result<HWND, MediaError> {
    let w = app.get_webview_window("main").ok_or_else(|| engine("the main window is gone".into()))?;
    w.hwnd().map_err(|e| engine(e.to_string()))
}

/// Switches the screen Lumen is on to a rate that suits `fps`; the rate set, or null when it stays.
#[tauri::command]
pub async fn film_match_rate(app: AppHandle, fps: f64) -> Result<Option<u32>, MediaError> {
    blocking(&app, move |app, _| display::match_rate(main_hwnd(app)?, fps).map_err(engine)).await
}

/// Puts the screen's own rate back.
#[tauri::command]
pub async fn film_restore_rate(app: AppHandle) -> Result<(), MediaError> {
    blocking(&app, |_, _| display::restore_rate().map_err(engine)).await
}

/// What happens when a film has ended, as the viewer chose it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AfterFilm {
    Sleep,
    ShutDown,
}

/// Puts the computer to sleep or shuts it down. The page counts down first, with a Cancel.
#[tauri::command]
pub async fn film_power(app: AppHandle, action: AfterFilm) -> Result<(), MediaError> {
    blocking(&app, move |_, _| display::power(action).map_err(engine)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_effects_become_one_filter_chain() {
        let off = SoundEffects { boost: 1.0, night: false, voice: false, eq: [0.0; 5] };
        assert_eq!(sound_filters(off, 0.0), "");
        assert_eq!(sound_filters(off, -4.25), "lavfi=[volume=-4.25dB]");
        assert_eq!(sound_filters(off, 3.0), "lavfi=[volume=3.00dB,alimiter=limit=0.97:level=false:latency=true]");
        assert_eq!(
            sound_filters(SoundEffects { eq: [6.0, 0.0, -2.5, f64::NAN, 40.0], ..off }, -1.0),
            "lavfi=[volume=-1.00dB,lowshelf=f=80:t=s:w=1:g=6.0,equalizer=f=1000:t=o:w=2:g=-2.5,highshelf=f=10000:t=s:w=1:g=12.0,alimiter=limit=0.97:level=false:latency=true]"
        );
        assert_eq!(sound_filters(SoundEffects { boost: 2.0, ..off }, 0.0), "lavfi=[volume=2.00,alimiter=limit=0.97:level=false:latency=true]");
        let all = sound_filters(SoundEffects { boost: 9.0, night: true, voice: true, eq: [0.0; 5] }, 0.0);
        assert!(all.starts_with("lavfi=[equalizer=") && all.contains("acompressor") && all.contains("volume=3.00"), "{all}");
        assert_eq!(sound_filters(SoundEffects { boost: f64::NAN, ..off }, 0.0), "");
    }

    #[test]
    fn playing_time_is_held_back_but_never_lost() {
        let t0 = Instant::now();
        let mut g = TimeGate { last: None, held: None };
        assert_eq!(g.pass(1.into(), t0), Some(1.into()));
        assert_eq!(g.pass(2.into(), t0 + Duration::from_millis(40)), None);
        assert_eq!(g.pass(3.into(), t0 + Duration::from_millis(80)), None);
        assert_eq!(g.flush(t0 + Duration::from_millis(90)), Some(3.into()));
        assert_eq!(g.flush(t0 + Duration::from_millis(91)), None);
        assert_eq!(g.pass(4.into(), t0 + Duration::from_millis(100)), None);
        assert_eq!(g.pass(5.into(), t0 + Duration::from_millis(190)), Some(5.into()));
        assert_eq!(g.flush(t0 + Duration::from_millis(191)), None);
    }

    #[test]
    fn the_page_cannot_set_what_names_files_or_programs() {
        for name in ["af", "vf", "glsl-shaders", "sub-files", "log-file", "scripts", "stream-open-filename", "wid"] {
            assert!(settable(name).is_err(), "{name}");
        }
        assert!(settable("volume").is_ok());
    }

    /// The engine takes every filter chain, option and property Lumen uses (only where it is installed).
    #[test]
    fn the_engine_knows_what_lumen_asks_for() {
        if ffi::api().is_none() {
            eprintln!("skipped: no {}", ffi::DLL);
            return;
        }
        let mpv = Mpv::new(&[("vo", "null".into()), ("ao", "null".into()), ("idle", "yes".into())]).unwrap();
        for (name, value) in options(0).iter().filter(|(n, _)| !matches!(*n, "wid" | "vo" | "gpu-api" | "config" | "ytdl" | "load-scripts" | "osc")) {
            mpv.command(&["set", name, value]).unwrap_or_else(|e| panic!("{name}={value}: {e}"));
        }
        let af = sound_filters(SoundEffects { boost: 2.0, night: true, voice: true, eq: [3.0; 5] }, 2.0);
        mpv.command(&["set", "af", &af]).unwrap();
        for name in OBSERVED {
            mpv.observe(name).unwrap();
        }
        for name in SETTABLE {
            assert!(mpv.get(&format!("option-info/{name}/name")).is_ok(), "{name}");
        }
    }
}
