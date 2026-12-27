//! Sound files in the film engine: a second libmpv player without a window. What plays next is
//! queued in it, so it goes on without a pause, to the sample; the page learns of it from the events
//! that then carry the next sound's number, and shows that file.

use super::*;

pub const EVENT_MUSIC: &str = "music";
/// Properties the page may change as they are.
const SETTABLE: [&str; 7] = ["pause", "speed", "volume", "mute", "loop-file", "audio-device", "audio-exclusive"];

struct Player {
    mpv: Arc<Mpv>,
    stop: Arc<AtomicBool>,
    events: Option<std::thread::JoinHandle<()>>,
}

/// One sound, with the gain that brings it to the common loudness.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    /// Higher than every sound before it.
    pub id: u64,
    pub path: String,
    /// dB; 0 leaves the sound as it is.
    #[serde(default)]
    pub gain: f64,
}

struct Inner {
    player: Option<Player>,
    /// The sound the page shows; None when none is.
    current: Option<Track>,
    /// What follows it. mpv may have gone on to it before the page says so.
    next: Option<Track>,
    effects: SoundEffects,
    closed_at: Option<Instant>,
}

impl Default for Inner {
    fn default() -> Inner {
        let effects = SoundEffects { boost: 1.0, night: false, voice: false, eq: [0.0; EQ_BANDS.len()] };
        Inner { player: None, current: None, next: None, effects, closed_at: None }
    }
}

impl Inner {
    /// Whether `id` is the sound playing; the first call for the queued one makes it that.
    fn is_current(&mut self, id: u64) -> bool {
        if self.next.as_ref().is_some_and(|n| n.id == id) {
            self.current = self.next.take();
        }
        self.current.as_ref().is_some_and(|c| c.id == id)
    }
}

/// Managed by the app.
#[derive(Default)]
pub struct Music {
    inner: Mutex<Inner>,
    /// Held while a player is made or let go of.
    building: Mutex<()>,
    files: Arc<Files>,
    /// The highest number closed: an open that comes late for it does nothing.
    closed: AtomicU64,
}

fn options() -> Vec<(&'static str, String)> {
    [
        ("config", "no"),
        ("terminal", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
        ("input-default-bindings", "no"),
        ("idle", "yes"),
        // The last sound stays open at its end, so it can be played again.
        ("keep-open", "yes"),
        // No picture: Lumen shows the cover itself.
        ("vid", "no"),
        ("vo", "null"),
        ("audio-display", "no"),
        ("sub-auto", "no"),
        ("audio-file-auto", "no"),
        ("cover-art-auto", "no"),
        // One sound runs into the next. Only a change of sample rate or channels opens the device
        // again, so every sound reaches it in its own format.
        ("gapless-audio", "weak"),
        ("prefetch-playlist", "yes"),
        ("audio-client-name", "Lumen"),
        ("media-controls", "yes"),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.to_string()))
    .collect()
}

fn start(options: &[(&str, String)]) -> Result<Mpv, String> {
    let mpv = Mpv::new(options)?;
    for name in OBSERVED {
        mpv.observe(name).map_err(|e| format!("{name}: {e}"))?;
    }
    for (key, message) in MEDIA_KEYS {
        mpv.command(&["keybind", key, &format!("script-message lumen-key {message}")])?;
    }
    Ok(mpv)
}

fn build(app: &AppHandle, files: &Arc<Files>) -> Result<Player, String> {
    if ffi::api().is_none() {
        return Err("not installed".into());
    }
    let mpv = Arc::new(start(&options())?);
    let stop = Arc::new(AtomicBool::new(false));
    let events = {
        let (app, mpv, files, stop) = (app.clone(), mpv.clone(), files.clone(), stop.clone());
        std::thread::Builder::new().name("music-events".into()).spawn(move || listen(&app, EVENT_MUSIC, &mpv, &files, &stop)).map_err(|e| e.to_string())?
    };
    Ok(Player { mpv, stop, events: Some(events) })
}

/// Lets go of the player once no sound has been open for `KEEP_PLAYER`.
fn let_go_later(app: AppHandle) {
    let res = std::thread::Builder::new().name("music-idle".into()).spawn(move || {
        std::thread::sleep(KEEP_PLAYER);
        let music = app.state::<Music>();
        let _building = lock(&music.building);
        let player = {
            let mut inner = lock(&music.inner);
            let idle = inner.current.is_none() && inner.closed_at.is_some_and(|t| t.elapsed() >= KEEP_PLAYER);
            if idle { inner.player.take() } else { None }
        };
        let Some(mut p) = player else { return };
        p.stop.store(true, Ordering::Release);
        p.mpv.wake();
        if p.events.take().is_some_and(|t| t.join().is_err()) {
            eprintln!("lumen: the music events thread panicked");
        }
    });
    if let Err(e) = res {
        eprintln!("lumen: the idle music player stays loaded: {e}");
    }
}

/// How long `music_open` waits for mpv to have the sound.
const ANSWER_WAIT: Duration = Duration::from_secs(3);

/// The options of one file. The filters are its own, so each sound has its own gain from its first
/// sample to its last.
fn own_options(track: &Track, effects: SoundEffects, start: f64) -> String {
    let af = sound_filters(effects, track.gain);
    // %n%: the length, so the commas in the filters don't end the option.
    let mut set = format!("af=%{}%{af}", af.len());
    if start > 0.0 {
        set.push_str(&format!(",start={start:.4}"));
    }
    set
}

/// Queues `next` after the sound playing, in place of `old`. False when `old` is playing already:
/// then nothing changes, and the page hears of it from its events.
fn queue(mpv: &Mpv, files: &Files, next: Option<&Track>, old: Option<u64>, effects: SoundEffects) -> Result<bool, String> {
    if let Some(old) = old {
        let list = mpv.get("playlist")?;
        let playing = list.as_array().and_then(|l| l.iter().find(|e| e["current"] == true)).and_then(|e| e["id"].as_i64());
        let mut films = lock(&files.of);
        if playing.is_some_and(|entry| films.get(&entry) == Some(&old)) {
            return Ok(false);
        }
        // Taken out before it played, so no event will forget its number.
        films.retain(|_, id| *id != old);
    }
    mpv.command(&["playlist-clear"])?;
    if let Some(n) = next {
        // The entry's number is known to the events thread before mpv's first event about it is read.
        let mut of = lock(&files.of);
        let entry = mpv.command(&["loadfile", &n.path, "append", "-1", &own_options(n, effects, 0.0)])?;
        let entry = entry.get("playlist_entry_id").and_then(Value::as_i64).ok_or("no playlist entry")?;
        of.insert(entry, n.id);
    }
    Ok(true)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenSound {
    pub track: Track,
    /// Where it starts, seconds.
    #[serde(default)]
    pub start: f64,
    pub effects: SoundEffects,
    /// Properties set before the first sample, from `SETTABLE`.
    pub set: Vec<(String, String)>,
}

fn settable(name: &str) -> Result<(), MediaError> {
    if SETTABLE.contains(&name) {
        Ok(())
    } else {
        Err(MediaError::Unsupported(format!("sound setting {name}")))
    }
}

/// Plays a sound; what follows comes as `music` events with its number.
#[tauri::command]
pub async fn music_open(app: AppHandle, sound: OpenSound) -> Result<(), MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &sound.track.path)?;
        for (name, _) in &sound.set {
            settable(name)?;
        }
        let music = app.state::<Music>();
        let _building = lock(&music.building);
        let late = || sound.track.id <= music.closed.load(Ordering::Acquire);
        if late() {
            return Ok(());
        }
        if lock(&music.inner).player.is_none() {
            let p = build(app, &music.files).map_err(engine)?;
            lock(&music.inner).player = Some(p);
        }
        let mpv = {
            let mut inner = lock(&music.inner);
            // Closed while the player was being made.
            if late() {
                inner.closed_at = Some(Instant::now());
                let_go_later(app.clone());
                return Ok(());
            }
            inner.current = Some(sound.track.clone());
            inner.next = None;
            inner.effects = sound.effects;
            inner.closed_at = None;
            inner.player.as_ref().ok_or_else(|| engine("the player is gone".into()))?.mpv.clone()
        };
        for (name, value) in &sound.set {
            mpv.set_later(name, value).map_err(engine)?;
        }
        mpv.load_later(sound.track.id, &sound.track.path, &own_options(&sound.track, sound.effects, sound.start)).map_err(engine)?;
        // What follows is queued with direct calls, which would pass this one and be lost with the
        // playlist it replaces.
        let t0 = Instant::now();
        while music.files.answered.load(Ordering::Acquire) < sound.track.id && t0.elapsed() < ANSWER_WAIT {
            std::thread::sleep(Duration::from_millis(1));
        }
        // Closed meanwhile: `music_close` may have stopped the sound before this one started.
        if late() {
            mpv.command_later(&["stop"]).map_err(engine)?;
        }
        Ok(())
    })
    .await
}

/// What plays after sound `id`, without a pause; null for nothing. False when it is too late: the
/// sound queued before is playing.
#[tauri::command]
pub async fn music_next(app: AppHandle, id: u64, next: Option<Track>) -> Result<bool, MediaError> {
    blocking(&app, move |app, st| {
        if let Some(n) = &next {
            check_allowed(&st.allow, &n.path)?;
        }
        let music = app.state::<Music>();
        // One change of the playlist at a time.
        let _building = lock(&music.building);
        let (mpv, old, effects) = {
            let mut inner = lock(&music.inner);
            if !inner.is_current(id) {
                return Ok(false);
            }
            let Some(p) = &inner.player else { return Ok(false) };
            (p.mpv.clone(), inner.next.as_ref().map(|n| n.id), inner.effects)
        };
        let queued = queue(&mpv, &music.files, next.as_ref(), old, effects).map_err(engine)?;
        if queued {
            let mut inner = lock(&music.inner);
            // Not when the page left the sound meanwhile.
            if inner.is_current(id) {
                inner.next = next;
            }
        }
        Ok(queued)
    })
    .await
}

/// Changes the effects of all sounds and the gain of sound `id` while it plays.
#[tauri::command]
pub async fn music_sound(app: AppHandle, id: u64, effects: SoundEffects, gain: f64) -> Result<(), MediaError> {
    blocking(&app, move |app, _| {
        let music = app.state::<Music>();
        let _building = lock(&music.building);
        let (mpv, next, again) = {
            let mut inner = lock(&music.inner);
            if !inner.is_current(id) {
                return Ok(());
            }
            if let Some(c) = &mut inner.current {
                c.gain = gain;
            }
            let again = std::mem::replace(&mut inner.effects, effects) != effects;
            let Some(p) = &inner.player else { return Ok(()) };
            (p.mpv.clone(), inner.next.clone(), again)
        };
        mpv.set_later("af", &sound_filters(effects, gain)).map_err(engine)?;
        match &next {
            // Its filters were given when it was queued.
            Some(n) if again => queue(&mpv, &music.files, Some(n), Some(n.id), effects).map(|_| ()).map_err(engine),
            _ => Ok(()),
        }
    })
    .await
}

// These run on the main thread, so they keep the order the page sent them in; every call is queued.

fn with_player(app: &AppHandle, id: u64, f: impl FnOnce(&Mpv) -> Result<(), String>) -> Result<(), MediaError> {
    let music = app.state::<Music>();
    let mut inner = lock(&music.inner);
    if !inner.is_current(id) {
        return Ok(());
    }
    inner.player.as_ref().map_or(Ok(()), |p| f(&p.mpv).map_err(engine))
}

#[tauri::command]
pub fn music_set(app: AppHandle, id: u64, name: String, value: String) -> Result<(), MediaError> {
    settable(&name)?;
    with_player(&app, id, |mpv| mpv.set_later(&name, &value))
}

#[tauri::command]
pub fn music_seek(app: AppHandle, id: u64, time: f64) -> Result<(), MediaError> {
    if !time.is_finite() {
        return Err(MediaError::Unsupported("sound time".into()));
    }
    with_player(&app, id, |mpv| mpv.command_later(&["seek", &format!("{time:.4}"), "absolute+exact"]))
}

/// The sound devices, as mpv names them.
#[tauri::command]
pub async fn music_devices(app: AppHandle, id: u64) -> Result<Value, MediaError> {
    blocking(&app, move |app, _| {
        let mpv = {
            let music = app.state::<Music>();
            let mut inner = lock(&music.inner);
            let current = inner.is_current(id);
            inner.player.as_ref().filter(|_| current).map(|p| p.mpv.clone())
        };
        mpv.ok_or_else(|| engine("this sound is closed".into()))?.get("audio-device-list").map_err(engine)
    })
    .await
}

#[tauri::command]
pub fn music_close(app: AppHandle, id: u64) -> Result<(), MediaError> {
    let music = app.state::<Music>();
    music.closed.fetch_max(id, Ordering::AcqRel);
    let mut inner = lock(&music.inner);
    if !inner.is_current(id) {
        return Ok(());
    }
    inner.current = None;
    inner.next = None;
    inner.closed_at = Some(Instant::now());
    if let Some(p) = &inner.player {
        p.mpv.command_later(&["stop"]).map_err(engine)?;
    }
    drop(inner);
    let_go_later(app.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    /// Tones that go on over the joins, so a lost, added or silent sample shows.
    fn wave(frames: std::ops::Range<usize>) -> Vec<i16> {
        frames.flat_map(|i| [197.0, 331.0].map(|hz: f64| ((i as f64 * hz * std::f64::consts::TAU / RATE as f64).sin() * 12_000.0) as i16)).collect()
    }
    fn write(path: &Path, samples: &[i16]) {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = crate::audio::encode::wav_header(RATE, 2, crate::audio::encode::WavSamples::Int16, data.len() as u32, 3);
        out.extend(data);
        std::fs::write(path, out).unwrap();
    }

    struct Run {
        _dir: tempfile::TempDir,
        paths: Vec<String>,
        out: PathBuf,
        mpv: Mpv,
        files: Files,
        cuts: [usize; 4],
    }
    /// Three sounds cut from one, and a player that writes what it would play to a file.
    fn run() -> Option<Run> {
        if ffi::api().is_none() {
            eprintln!("skipped: no {}", ffi::DLL);
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        // Lengths that fit no codec or buffer block.
        let cuts = [0, 40_123, 81_007, 120_001];
        let paths = cuts
            .windows(2)
            .enumerate()
            .map(|(i, w)| {
                let p = dir.path().join(format!("{i}, part.wav"));
                write(&p, &wave(w[0]..w[1]));
                p.to_string_lossy().into_owned()
            })
            .collect();
        let out = dir.path().join("out.raw");
        let mut o = options();
        o.retain(|(k, _)| *k != "media-controls");
        for (k, v) in [("ao", "pcm"), ("ao-pcm-waveheader", "no"), ("ao-pcm-file", &out.to_string_lossy()), ("audio-format", "float"), ("pause", "yes")] {
            o.push((k, v.to_string()));
        }
        Some(Run { mpv: start(&o).unwrap(), _dir: dir, paths, out, files: Files::default(), cuts })
    }
    impl Run {
        fn track(&self, i: usize, gain: f64) -> Track {
            Track { id: i as u64 + 1, path: self.paths[i].clone(), gain }
        }
        /// Opens the first sound as `music_open` does.
        fn open(&self, gain: f64, e: SoundEffects) {
            let t = self.track(0, gain);
            self.mpv.load_later(t.id, &t.path, &own_options(&t, e, 0.0)).unwrap();
            let t0 = Instant::now();
            loop {
                assert!(t0.elapsed() < Duration::from_secs(20), "the sound was never opened");
                if let Happened::Entry { id, entry } = self.mpv.wait(1.0) {
                    lock(&self.files.of).insert(entry, id);
                    return;
                }
            }
        }
        /// Plays to the end; the numbers of the sounds in the order they started, and what came out.
        fn play(self) -> (Vec<u64>, Vec<f32>) {
            self.mpv.command(&["set", "pause", "no"]).unwrap();
            let (mut heard, mut end) = (Vec::new(), EndCheck::default());
            let t0 = Instant::now();
            loop {
                assert!(t0.elapsed() < Duration::from_secs(20), "the sounds never ended: {heard:?}");
                let happened = self.mpv.wait(end.wait(1.0));
                if end.confirm(&self.mpv, Instant::now()) {
                    break;
                }
                match happened {
                    Happened::StartFile(entry) => {
                        heard.push(lock(&self.files.of).get(&entry).copied().unwrap_or(0));
                        end = EndCheck::default();
                    }
                    Happened::Property { name, value } if name == "eof-reached" && value == true => {
                        if end.told(&self.mpv, Instant::now()) {
                            break;
                        }
                    }
                    Happened::Refused(e) => panic!("refused: {e}"),
                    _ => {}
                }
            }
            drop(self.mpv);
            let bytes = std::fs::read(&self.out).unwrap();
            (heard, bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
        }
    }
    fn effects(eq: [f64; 5]) -> SoundEffects {
        SoundEffects { boost: 1.0, night: false, voice: false, eq }
    }

    #[test]
    fn sounds_run_into_each_other_to_the_sample_each_with_its_own_gain() {
        let Some(r) = run() else { return };
        let (e, gains) = (effects([0.0; 5]), [-6.0, 2.0, 0.0]);
        r.open(gains[0], e);
        for i in [1, 2] {
            let t = r.track(i, gains[i]);
            let entry = r.mpv.command(&["loadfile", &t.path, "append", "-1", &own_options(&t, e, 0.0)]).unwrap();
            lock(&r.files.of).insert(entry["playlist_entry_id"].as_i64().unwrap(), t.id);
        }
        let cuts = r.cuts;
        let (heard, out) = r.play();
        assert_eq!(heard, [1, 2, 3]);
        let whole = wave(0..cuts[3]);
        assert_eq!(out.len(), whole.len());
        for (i, (got, was)) in out.iter().zip(&whole).enumerate() {
            let part = cuts.iter().rposition(|c| *c <= i / 2).unwrap();
            let want = *was as f64 / 32768.0 * 10f64.powf(gains[part] / 20.0);
            assert!((*got as f64 - want).abs() < 1e-3, "frame {}: {got} instead of {want}", i / 2);
        }
    }

    #[test]
    fn the_equalizer_leaves_no_silence_between_sounds() {
        let Some(r) = run() else { return };
        let e = effects([6.0, 3.0, 0.0, 0.0, 4.0]);
        r.open(0.0, e);
        assert!(queue(&r.mpv, &r.files, Some(&r.track(1, 0.0)), None, e).unwrap());
        let cuts = r.cuts;
        let (_, out) = r.play();
        assert_eq!(out.len(), cuts[2] * 2);
        // The loudest sample of every 5 ms around the join stays near what it is elsewhere.
        let peak = |from: usize, n: usize| out[from * 2..(from + n) * 2].iter().fold(0f32, |m, s| m.max(s.abs()));
        let usual = peak(20_000, 2_000);
        for at in (cuts[1] - 660..cuts[1] + 660).step_by(220) {
            let p = peak(at, 220);
            assert!(p > usual * 0.45 && p < usual * 1.4, "at {at}: {p}, usually {usual}");
        }
    }

    #[test]
    fn another_next_sound_takes_the_place_of_the_queued_one() {
        let Some(r) = run() else { return };
        let e = effects([0.0; 5]);
        r.open(0.0, e);
        assert!(queue(&r.mpv, &r.files, Some(&r.track(1, 0.0)), None, e).unwrap());
        assert!(queue(&r.mpv, &r.files, Some(&r.track(2, 0.0)), Some(2), e).unwrap());
        assert_eq!(lock(&r.files.of).len(), 2);
        let frames = r.cuts[1] + r.cuts[3] - r.cuts[2];
        let (heard, out) = r.play();
        assert_eq!((heard, out.len()), (vec![1, 3], frames * 2));
    }

    #[test]
    fn the_first_word_about_the_next_sound_makes_it_the_current_one() {
        let t = |id| Some(Track { id, path: String::new(), gain: 0.0 });
        let mut i = Inner { current: t(4), next: t(5), ..Default::default() };
        assert!(!i.is_current(6));
        assert!(i.is_current(4) && i.next.is_some());
        assert!(i.is_current(5) && i.next.is_none());
        assert!(!i.is_current(4));
    }

    #[test]
    fn the_engine_knows_every_setting() {
        let Some(r) = run() else { return };
        for name in SETTABLE {
            assert!(r.mpv.get(&format!("option-info/{name}/name")).is_ok(), "{name}");
        }
        for (name, _) in options() {
            assert!(r.mpv.get(&format!("option-info/{name}/name")).is_ok(), "{name}");
        }
    }
}
