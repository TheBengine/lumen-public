//! "Photos on map": where the photos of a folder were taken, read from their EXIF and grouped for a
//! zoom level. Kept in memory while the map is open and dropped when it closes: nothing about where
//! someone has been is stored.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::commands::blocking;
use crate::duplicates::collect_photos;
use crate::error::MediaError;
use crate::photo_info::{location, Location};
use crate::transcode::TranscodeError;

/// Edge of a map tile at every zoom level, in CSS px.
const TILE: f64 = 256.0;
/// Photos nearer than this to each other on screen (CSS px) share one marker.
const MARKER_REACH: f64 = 56.0;
/// The deepest zoom level OpenStreetMap has.
pub const MAX_ZOOM: u8 = 19;
/// The web map's northern and southern edge.
const MAX_LAT: f64 = 85.051_128_78;
/// Photos listed for one marker at most.
const LIST_MAX: usize = 300;
/// Files read at the same time: only their first kilobytes, so more than this gains nothing.
const READERS: usize = 8;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A photo that knows where it was taken; `x` and `y` are its place on the web map (0 to 1).
#[derive(Debug, Clone, PartialEq)]
struct Placed {
    path: String,
    taken: Option<String>,
    x: f64,
    y: f64,
}

/// Latitude and longitude on the square web map, 0 to 1 from the top left.
fn project(lat: f64, lon: f64) -> (f64, f64) {
    let s = lat.clamp(-MAX_LAT, MAX_LAT).to_radians().sin();
    let y = 0.5 - ((1.0 + s) / (1.0 - s)).ln() / (4.0 * std::f64::consts::PI);
    ((lon + 180.0) / 360.0, y.clamp(0.0, 1.0))
}

/// One marker: the photos it stands for, by index, the newest first.
#[derive(Debug, Clone, PartialEq)]
struct Group {
    x: f64,
    y: f64,
    photos: Vec<usize>,
}

/// Groups photos that would overlap at `zoom`. The same photos always give the same groups, so
/// panning never regroups them.
fn group(photos: &[Placed], zoom: u8) -> Vec<Group> {
    let reach = MARKER_REACH / (TILE * f64::from(1u32 << zoom.min(MAX_ZOOM)));
    let cell = |v: f64| (v / reach).floor() as i64;
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, p) in photos.iter().enumerate() {
        cells.entry((cell(p.x), cell(p.y))).or_default().push(i);
    }
    let mut taken = vec![false; photos.len()];
    let mut out = Vec::new();
    for (i, seed) in photos.iter().enumerate() {
        if taken[i] {
            continue;
        }
        let mut members = Vec::new();
        for cx in cell(seed.x) - 1..=cell(seed.x) + 1 {
            for cy in cell(seed.y) - 1..=cell(seed.y) + 1 {
                let Some(near) = cells.get_mut(&(cx, cy)) else { continue };
                near.retain(|&j| {
                    let p = &photos[j];
                    let mine = (p.x - seed.x).hypot(p.y - seed.y) <= reach;
                    if mine {
                        taken[j] = true;
                        members.push(j);
                    }
                    !mine
                });
            }
        }
        // Photos are sorted newest first, so the lowest index is the marker's picture.
        members.sort_unstable();
        let n = members.len() as f64;
        let (x, y) = members.iter().fold((0.0, 0.0), |(x, y), &j| (x + photos[j].x, y + photos[j].y));
        out.push(Group { x: x / n, y: y / n, photos: members });
    }
    out
}

/// A rectangle on the web map, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Bounds {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

fn bounds<'a>(photos: impl IntoIterator<Item = &'a Placed>) -> Option<Bounds> {
    photos.into_iter().fold(None, |b: Option<Bounds>, p| {
        let b = b.unwrap_or(Bounds { left: p.x, top: p.y, right: p.x, bottom: p.y });
        Some(Bounds { left: b.left.min(p.x), top: b.top.min(p.y), right: b.right.max(p.x), bottom: b.bottom.max(p.y) })
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapSummary {
    /// Photos looked at, and those among them that say where they were taken.
    pub scanned: usize,
    pub placed: usize,
    /// More photos than are looked at: only the first `scanned` were.
    pub capped: bool,
    /// Photos left out because they are only in the cloud: reading them would download them.
    pub online: usize,
    /// Around every placed photo; `None` without one.
    pub bounds: Option<Bounds>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    /// Names the marker for `photo_map_photos`, together with the zoom level.
    pub id: usize,
    pub x: f64,
    pub y: f64,
    pub count: usize,
    /// Its newest photo.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkerPhotos {
    /// The newest photos, at most `LIST_MAX`.
    pub paths: Vec<String>,
    pub total: usize,
    pub bounds: Bounds,
}

struct Photos {
    photos: Vec<Placed>,
    /// Groups per zoom level, made when a level is first shown.
    levels: Mutex<HashMap<u8, Arc<Vec<Group>>>>,
}

impl Photos {
    /// Newest first; photos without a date last.
    fn new(mut photos: Vec<Placed>) -> Photos {
        photos.sort_by(|a, b| b.taken.cmp(&a.taken).then_with(|| a.path.cmp(&b.path)));
        Photos { photos, levels: Mutex::default() }
    }

    fn level(&self, zoom: u8) -> Arc<Vec<Group>> {
        let zoom = zoom.min(MAX_ZOOM);
        lock(&self.levels).entry(zoom).or_insert_with(|| Arc::new(group(&self.photos, zoom))).clone()
    }

    fn markers(&self, zoom: u8, area: Bounds) -> Vec<Marker> {
        self.level(zoom)
            .iter()
            .enumerate()
            .filter(|(_, g)| g.x >= area.left && g.x <= area.right && g.y >= area.top && g.y <= area.bottom)
            .map(|(id, g)| Marker { id, x: g.x, y: g.y, count: g.photos.len(), path: self.photos[g.photos[0]].path.clone() })
            .collect()
    }

    fn listed(&self, zoom: u8, id: usize) -> Option<MarkerPhotos> {
        let level = self.level(zoom);
        let g = level.get(id)?;
        Some(MarkerPhotos {
            paths: g.photos.iter().take(LIST_MAX).map(|&i| self.photos[i].path.clone()).collect(),
            total: g.photos.len(),
            bounds: bounds(g.photos.iter().map(|&i| &self.photos[i]))?,
        })
    }
}

/// Reads where each photo was taken, on a few threads. A file that cannot be read has no place.
fn read_places(files: &[String], cancel: &AtomicBool, progress: &(dyn Fn(usize, usize) + Sync), read: &(dyn Fn(&Path) -> Option<Location> + Sync)) -> Vec<Placed> {
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let out = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..READERS.min(files.len()) {
            s.spawn(|| {
                while !cancel.load(Ordering::Relaxed) {
                    let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(Path::new(path)))) {
                        Ok(Some(l)) => {
                            let (x, y) = project(l.latitude, l.longitude);
                            lock(&out).push(Placed { path: path.clone(), taken: l.taken, x, y });
                        }
                        Ok(None) => {}
                        Err(_) => eprintln!("lumen: photo map: reading {path} panicked; leaving it out"),
                    }
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_multiple_of(50) || n == files.len() {
                        progress(n, files.len());
                    }
                }
            });
        }
    });
    out.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// The one map that is open, if any. Ids only grow.
#[derive(Default)]
struct Open {
    id: u64,
    /// Maps up to this id are closed: one closed before its `open` got here never opens.
    closed: u64,
    cancel: Arc<AtomicBool>,
    photos: Option<Arc<Photos>>,
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);

fn begin(state: &mut Option<Open>, id: u64) -> Option<Arc<AtomicBool>> {
    let open = state.get_or_insert_with(Open::default);
    if id <= open.closed || id < open.id {
        return None;
    }
    open.cancel.store(true, Ordering::Relaxed);
    *open = Open { id, closed: open.closed, ..Default::default() };
    Some(open.cancel.clone())
}

fn end(state: &mut Option<Open>, id: u64) {
    let open = state.get_or_insert_with(Open::default);
    open.closed = open.closed.max(id);
    if open.id <= id {
        open.cancel.store(true, Ordering::Relaxed);
        open.photos = None;
    }
}

/// Whether a map with photos on it is on screen: only then may map pictures be fetched.
pub fn is_open() -> bool {
    lock(&OPEN).as_ref().is_some_and(|o| o.photos.is_some())
}

fn shown(id: u64) -> Result<Arc<Photos>, MediaError> {
    lock(&OPEN).as_ref().filter(|o| o.id == id).and_then(|o| o.photos.clone()).ok_or_else(cancelled)
}

fn cancelled() -> MediaError {
    MediaError::Io("cancelled".into())
}

#[derive(Clone, Serialize)]
struct Progress {
    done: usize,
    total: usize,
}

/// Reads the places of the photos in `folder`, which must be open, for the map `id`.
#[tauri::command]
pub async fn photo_map_open(app: AppHandle, id: u64, folder: String, recursive: bool) -> Result<MapSummary, MediaError> {
    blocking(&app, move |app, st| {
        if !st.allow.is_open_folder(Path::new(&folder)) {
            return Err(MediaError::AccessDenied(format!("{folder} is not the open folder")));
        }
        let cancel = begin(&mut lock(&OPEN), id).ok_or_else(cancelled)?;
        let found = collect_photos(Path::new(&folder), recursive, &cancel).map_err(|e| match e {
            TranscodeError::Cancelled => cancelled(),
            TranscodeError::Failed(e) => e,
        })?;
        let files: Vec<String> = found.files.into_iter().map(|e| e.path).collect();
        let progress = |done, total| {
            if let Err(e) = app.emit("photo-map-progress", Progress { done, total }) {
                eprintln!("lumen: could not emit photo map progress: {e}");
            }
        };
        let placed = read_places(&files, &cancel, &progress, &|p| {
            location(p).unwrap_or_else(|e| {
                eprintln!("lumen: photo map: {}: {e}", p.display());
                None
            })
        });
        let summary = MapSummary { scanned: files.len(), placed: placed.len(), capped: found.capped, online: found.online, bounds: bounds(&placed) };
        let mut state = lock(&OPEN);
        let Some(open) = state.as_mut().filter(|o| o.id == id && !cancel.load(Ordering::Relaxed)) else {
            return Err(cancelled());
        };
        // Thumbnails and the viewer may show them, also from subfolders.
        for p in &placed {
            st.allow.allow_file(PathBuf::from(&p.path));
        }
        open.photos = Some(Arc::new(Photos::new(placed)));
        Ok(summary)
    })
    .await
}

/// The map `id` closed (or searches again under a new id): its places are forgotten.
#[tauri::command]
pub async fn photo_map_close(id: u64) -> Result<(), MediaError> {
    end(&mut lock(&OPEN), id);
    Ok(())
}

/// The markers of a zoom level inside an area.
#[tauri::command]
pub async fn photo_map_markers(app: AppHandle, id: u64, zoom: u8, left: f64, top: f64, right: f64, bottom: f64) -> Result<Vec<Marker>, MediaError> {
    blocking(&app, move |_, _| Ok(shown(id)?.markers(zoom, Bounds { left, top, right, bottom }))).await
}

/// The photos behind one marker.
#[tauri::command]
pub async fn photo_map_photos(app: AppHandle, id: u64, zoom: u8, marker: usize) -> Result<MarkerPhotos, MediaError> {
    blocking(&app, move |_, _| shown(id)?.listed(zoom, marker).ok_or_else(|| MediaError::NotFound("that marker".into()))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str, lat: f64, lon: f64, taken: &str) -> Placed {
        let (x, y) = project(lat, lon);
        Placed { path: path.into(), taken: (!taken.is_empty()).then(|| taken.into()), x, y }
    }

    const WORLD: Bounds = Bounds { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 };

    #[test]
    fn projects_onto_the_web_map() {
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6;
        assert!(near(project(0.0, 0.0), (0.5, 0.5)));
        assert!(near(project(MAX_LAT, -180.0), (0.0, 0.0)));
        assert!(near(project(-90.0, 180.0), (1.0, 1.0)));
        // Copenhagen's town hall is on tile 14/8763/5128 (floor of the position times 2^14).
        let (x, y) = project(55.6761, 12.5683);
        assert_eq!(((x * 16384.0) as u32, (y * 16384.0) as u32), (8763, 5128));
    }

    #[test]
    fn photos_group_when_far_out_and_part_when_near() {
        let p = Photos::new(vec![
            at("cph1", 55.6761, 12.5683, "2026:07:01 10:00:00"),
            at("cph2", 55.6800, 12.5900, "2026:07:03 10:00:00"),
            at("aarhus", 56.1629, 10.2039, "2026:07:02 10:00:00"),
            at("sydney", -33.8688, 151.2093, ""),
        ]);
        let far = p.markers(3, WORLD);
        assert_eq!(far.iter().map(|m| (m.path.as_str(), m.count)).collect::<Vec<_>>(), [("cph2", 3), ("sydney", 1)]);
        assert_eq!(p.markers(8, WORLD).len(), 3);
        assert_eq!(p.markers(16, WORLD).len(), 4);
        let listed = p.listed(3, far[0].id).unwrap();
        assert_eq!(listed.paths, ["cph2", "aarhus", "cph1"]);
        assert!(listed.bounds.right > listed.bounds.left);
        assert_eq!(p.listed(3, 99), None);
        // Only what is in the area.
        let north = Bounds { bottom: 0.5, ..WORLD };
        assert_eq!(p.markers(3, north).len(), 1);
    }

    #[test]
    fn every_photo_is_behind_exactly_one_marker() {
        let photos: Vec<Placed> = (0..2000).map(|i| at(&format!("p{i:04}"), 55.0 + f64::from(i % 45) * 0.013, 9.0 + f64::from(i % 37) * 0.017, "")).collect();
        for zoom in [0, 5, 9, 12, MAX_ZOOM] {
            let mut seen: Vec<usize> = group(&photos, zoom).into_iter().flat_map(|g| g.photos).collect();
            seen.sort_unstable();
            assert_eq!(seen, (0..2000).collect::<Vec<_>>(), "zoom {zoom}");
        }
    }

    #[test]
    fn reads_every_file_and_survives_a_broken_one() {
        let files: Vec<String> = (0..120).map(|i| format!("{i}")).collect();
        let last = AtomicUsize::new(0);
        let read = |p: &Path| match p.to_str().unwrap().parse::<u32>().unwrap() {
            7 => panic!("broken"),
            n if n % 2 == 0 => Some(Location { latitude: 1.0, longitude: 2.0, taken: None }),
            _ => None,
        };
        let progress = |done: usize, _: usize| {
            last.fetch_max(done, Ordering::Relaxed);
        };
        assert_eq!(read_places(&files, &AtomicBool::new(false), &progress, &read).len(), 60);
        assert_eq!(last.into_inner(), 120);
        assert!(read_places(&files, &AtomicBool::new(true), &|_, _| {}, &read).is_empty());
    }

    #[test]
    fn a_closed_map_is_forgotten_and_never_opens_late() {
        let mut s = None;
        let first = begin(&mut s, 5).unwrap();
        s.as_mut().unwrap().photos = Some(Arc::new(Photos::new(vec![])));
        // A newer search stops the older one, and closing the older leaves the newer alone.
        let second = begin(&mut s, 6).unwrap();
        assert!(first.load(Ordering::Relaxed));
        end(&mut s, 5);
        assert!(!second.load(Ordering::Relaxed));
        s.as_mut().unwrap().photos = Some(Arc::new(Photos::new(vec![])));
        end(&mut s, 6);
        assert!(second.load(Ordering::Relaxed));
        assert!(s.as_ref().unwrap().photos.is_none());
        // Closed before its opening arrived.
        end(&mut s, 8);
        assert!(begin(&mut s, 8).is_none());
        assert!(begin(&mut s, 9).is_some());
    }
}
