//! Tauri commands and the managed application state. Every command does its blocking work
//! (filesystem, database, thumbnail queue) on the async runtime's blocking pool, never on the UI thread.

use crate::db::{Db, ViewState};
use crate::edit::export::ExportQueue;
use crate::error::MediaError;
use crate::fileops::journal::Journal;
use crate::launch::{self, LaunchTarget};
use crate::protocol::AllowList;
use crate::db::SortKey;
use crate::scan::{self, Entry, FolderListing};
use crate::thumbs::{EventBatcher, Priority, ThumbBatch, ThumbCache, ThumbEvent, ThumbQueue};
use crate::watch::{FolderChange, FolderWatcher};
use crate::library::FileMeta;
use crate::tab_session::TabSession;
use crate::views::{OpenViews, BOOT_VIEW};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

/// Thumbnails that became ready or failed, batched (`ThumbBatch`).
pub const EVENT_THUMBS: &str = "thumbs-ready";
/// Files came, went or changed in the folder a view shows (`ViewChange`).
pub const EVENT_FOLDER_CHANGED: &str = "folder-changed";
/// Live updates could not start for the folder a view shows (`WatchFailed`).
pub const EVENT_WATCH_FAILED: &str = "folder-watch-failed";
pub const EVENT_LAUNCH_TARGET: &str = "launch-target";

/// At most one thumbnail batch per this interval (about two frames).
const THUMB_FLUSH: Duration = Duration::from_millis(24);

pub const RECENT_LIMIT: usize = 10;

pub struct AppState {
    pub db: Mutex<Db>,
    pub allow: Arc<AllowList>,
    pub thumbs: Arc<ThumbQueue>,
    pub cache: Arc<ThumbCache>,
    /// The folder watcher of each view on screen (views.rs).
    pub watchers: Mutex<HashMap<String, FolderWatcher>>,
    pub launch: Mutex<Option<LaunchTarget>>,
    /// The newest `open_folder` of each view; a superseded open skips its side effects, so the
    /// newest folder of a view owns that view's allow-list entry, thumbnail work and watcher.
    pub views: OpenViews,
    pub export: ExportQueue,
    /// Undo journal of file batches; held for the whole run of a file operation.
    pub journal: Mutex<Journal>,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenResult {
    pub listing: FolderListing,
    pub fell_back_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStatus {
    pub memory_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WatchFailed {
    pub view: String,
    pub folder: String,
    pub message: String,
}

/// A watcher's change, with the view whose folder it is about.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewChange<'a> {
    pub view: &'a str,
    pub folder: &'a str,
    #[serde(flatten)]
    pub change: &'a FolderChange,
}

static THUMB_EVENTS: OnceLock<EventBatcher> = OnceLock::new();

/// Forwards a thumbnail queue event to the frontend. Events are batched: one webview message per
/// `THUMB_FLUSH` however many thumbnails finished, so a fast queue never floods the UI thread.
pub fn emit_thumb_event(app: &AppHandle, ev: ThumbEvent) {
    THUMB_EVENTS
        .get_or_init(|| {
            let app = app.clone();
            EventBatcher::new(THUMB_FLUSH, move |batch: ThumbBatch| {
                if let Err(e) = app.emit(EVENT_THUMBS, &batch) {
                    eprintln!("lumen: could not emit {} thumbnail event(s): {e}", batch.ready.len() + batch.failed.len());
                }
            })
        })
        .push(ev);
}

/// Sets each entry's `thumb` flag from the cache index (no file system access once the index
/// is loaded).
fn mark_cached(cache: &ThumbCache, listing: &mut FolderListing) {
    for f in &mut listing.files {
        f.thumb = cache.has_version(Path::new(&f.path), f.size, f.modified_ms);
    }
    for d in &mut listing.folders {
        d.thumb = cache.has_version(Path::new(&d.path), d.size, d.modified_ms);
    }
}

/// The order background thumbnails are made in: the folder's saved sort (the grid shows the
/// top of that order first), uncached files only, then the folders' previews. Rating order
/// is not known here; it falls back to names (the listing's own order).
fn background_order(listing: &FolderListing, sort: SortKey, desc: bool) -> Vec<PathBuf> {
    let mut files: Vec<&Entry> = listing.files.iter().filter(|f| !f.thumb).collect();
    match sort {
        // Date taken is mostly close to the modified time (cameras write once); good enough here.
        SortKey::Modified | SortKey::Taken => files.sort_by_key(|f| f.modified_ms),
        SortKey::Size => files.sort_by_key(|f| f.size),
        SortKey::Type => files.sort_by(|a, b| (a.kind as u8).cmp(&(b.kind as u8)).then_with(|| a.ext.cmp(&b.ext))),
        SortKey::Name | SortKey::Rating => {}
    }
    if desc && sort != SortKey::Rating {
        files.reverse();
    }
    let folders = listing.folders.iter().filter(|d| !d.thumb).map(|d| PathBuf::from(&d.path));
    // Folder previews first when they are few (they are at the top of the grid).
    let (few, many): (Vec<PathBuf>, Vec<PathBuf>) = (folders.collect(), files.iter().map(|f| PathBuf::from(&f.path)).collect());
    if few.len() <= 64 {
        few.into_iter().chain(many).collect()
    } else {
        many.into_iter().chain(few).collect()
    }
}

/// Runs `f` on the blocking pool with access to the managed state.
pub(crate) async fn blocking<T, F>(app: &AppHandle, f: F) -> Result<T, MediaError>
where
    T: Send + 'static,
    F: FnOnce(&AppHandle, &AppState) -> Result<T, MediaError> + Send + 'static,
{
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.try_state::<AppState>().ok_or_else(|| {
            MediaError::Io("application state is not ready yet".to_string())
        })?;
        f(&app, &state)
    })
    .await
    .map_err(|e| MediaError::Io(format!("background task failed: {e}")))?
}

/// `%NAME%` variables in a typed path (`%USERPROFILE%\Pictures`), as Explorer's address bar
/// expands them. Unknown names and lone `%` stay as typed.
pub(crate) fn expand_env(path: &str, var: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match var(name) {
                    Some(value) => out.push_str(&value),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The name of `p` as stored on disk (its case), or `None` if it cannot be found.
fn disk_name(p: &Path) -> Option<std::ffi::OsString> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: `data` is a valid out struct; the find handle is closed right away.
    let handle = unsafe { FindFirstFileW(&windows::core::HSTRING::from(p.as_os_str()), &mut data) }.ok()?;
    // SAFETY: `handle` came from FindFirstFileW.
    if let Err(e) = unsafe { FindClose(handle) } {
        eprintln!("lumen: could not close a find handle: {e}");
    }
    let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
    Some(std::ffi::OsString::from_wide(&data.cFileName[..len]))
}

/// `path` with the drive letter upper-cased and every existing component in its on-disk case
/// (`c:\photos` → `C:\Photos`), so one folder has one recent entry and one saved view whatever
/// spelling a shortcut, terminal or Explorer verb used. Junctions, mapped drives and 8.3 aliases
/// are not resolved (only the case of each name changes); missing components stay as given.
pub(crate) fn on_disk_case(path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    let mut out = PathBuf::new();
    // Once a name is not found, nothing below it can be: the rest keeps its spelling without a
    // lookup (each one would wait out the same timeout on an offline share).
    let mut found = true;
    for c in path.components() {
        match c {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) => out.push(format!("{}:", (d as char).to_ascii_uppercase())),
                _ => out.push(p.as_os_str()),
            },
            Component::RootDir => out.push("\\"),
            Component::Normal(name) if !found => out.push(name),
            Component::Normal(name) => {
                let typed = out.join(name);
                let real = disk_name(&typed);
                found = real.is_some();
                let same = |real: &std::ffi::OsString| real.to_string_lossy().to_lowercase() == name.to_string_lossy().to_lowercase();
                let real = real.filter(same);
                // A differing name means an 8.3 alias was typed (PROGRA~1): keep what was typed.
                match real {
                    Some(real) => out.push(real),
                    None => out.push(name),
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A path as typed in the address bar or the palette: `%NAME%` variables expanded and `/` turned
/// into `\`. Only typed paths are expanded; a real folder may be named `%APPDATA%`.
pub(crate) fn typed_path(typed: &str) -> String {
    expand_env(typed.trim(), |name| std::env::var(name).ok()).replace('/', "\\")
}

#[tauri::command]
pub async fn expand_path(typed: String) -> String {
    typed_path(&typed)
}

/// Whether the drive or share `path` is on is not there (unplugged, not ready, offline).
fn root_is_away(path: &Path) -> bool {
    path.ancestors().last().is_some_and(|root| !root.as_os_str().is_empty() && !root.exists())
}

/// Scans `path` (separators normalised to `\`, names in their on-disk case; `%NAME%` is not
/// expanded, see `typed_path`). If it is missing or unreadable, scans the nearest existing
/// readable ancestor instead and reports the original path as `fell_back_from`.
pub(crate) fn scan_with_fallback(path: &str) -> Result<OpenResult, MediaError> {
    let requested = launch::display(&on_disk_case(Path::new(&path.trim().replace('/', "\\"))));
    let first_err = match scan::scan_folder(Path::new(&requested)) {
        Ok(listing) => return Ok(OpenResult { listing, fell_back_from: None }),
        Err(e) => e,
    };
    // A drive that is not ready (a disk being ejected, a card reader without a card) answers with
    // other errors than "not found"; to the page it is the same thing: nothing of the path is there.
    let first_err = if !matches!(first_err, MediaError::NotFound(_) | MediaError::AccessDenied(_)) && root_is_away(Path::new(&requested)) {
        MediaError::NotFound(format!("{requested}: its drive is not there ({first_err})"))
    } else {
        first_err
    };
    if !matches!(first_err, MediaError::NotFound(_) | MediaError::AccessDenied(_)) {
        return Err(first_err);
    }
    let mut candidate = Path::new(&requested).parent().and_then(scan::nearest_existing);
    while let Some(dir) = candidate {
        match scan::scan_folder(&dir) {
            Ok(listing) => {
                eprintln!("lumen: cannot open {requested} ({first_err}); showing {} instead", listing.path);
                return Ok(OpenResult { listing, fell_back_from: Some(requested) });
            }
            Err(e) => {
                eprintln!("lumen: fallback folder {} is not readable either: {e}", dir.display());
                candidate = dir.parent().and_then(scan::nearest_existing);
            }
        }
    }
    Err(first_err)
}

/// Files added or modified by a watcher change, to (re)thumbnail at once: they are few, and a
/// modified file on screen must not wait behind the whole background queue.
fn changed_thumb_paths(change: &FolderChange) -> Vec<PathBuf> {
    change.added.iter().chain(&change.modified).map(|e| PathBuf::from(&e.path)).collect()
}

/// Watcher and background thumbnails for the folder `view` just listed. Runs after `open_folder`
/// has returned, so the grid paints first; skipped when the view has opened another folder or was
/// closed meanwhile.
fn setup_folder(app: &AppHandle, st: &AppState, view: &str, seq: u64, generation: u64, listing: &FolderListing) {
    if !st.views.is_current(view, seq) {
        return;
    }
    let (sort, desc) = match lock(&st.db).view_state(&listing.path) {
        Ok(Some(v)) => (v.sort, v.sort_desc),
        Ok(None) => (SortKey::Name, false),
        Err(e) => {
            eprintln!("lumen: saved view of {} unreadable, thumbnails follow name order: {e}", listing.path);
            (SortKey::Name, false)
        }
    };
    // Dropped by the queue when the view was opened again or closed meanwhile (the DB lock above
    // can wait).
    st.thumbs.enqueue_uncached(view, background_order(listing, sort, desc), generation);

    let folder = PathBuf::from(&listing.path);
    let handle = app.clone();
    let queue = st.thumbs.clone();
    let id = view.to_string();
    let watched = listing.path.clone();
    // Runs on the debouncer thread. Emit first so the UI knows the entries before their
    // thumbnail events; modified files re-decode because their cache key changes.
    let started = FolderWatcher::start(&folder, move |change| {
        if let Err(e) = handle.emit(EVENT_FOLDER_CHANGED, ViewChange { view: &id, folder: &watched, change: &change }) {
            eprintln!("lumen: could not emit folder change: {e}");
        }
        let changed = changed_thumb_paths(&change);
        if !changed.is_empty() {
            queue.enqueue(&id, changed, Priority::Visible);
        }
    });
    match started {
        // Kept only if this is still the view's newest open; otherwise it is dropped right here.
        // The watcher it replaces (none, unless a refresh raced this one) stops outside the lock.
        Ok(w) => drop(st.views.if_current(view, seq, || lock(&st.watchers).insert(view.to_string(), w))),
        Err(e) => {
            eprintln!("lumen: live updates unavailable for {}: {e}", folder.display());
            if !st.views.is_current(view, seq) {
                return;
            }
            let payload = WatchFailed { view: view.to_string(), folder: listing.path.clone(), message: e.to_string() };
            if let Err(e) = app.emit(EVENT_WATCH_FAILED, &payload) {
                eprintln!("lumen: could not emit watch failure: {e}");
            }
        }
    }
}

/// Makes `folder` (just listed) the folder `view` shows, for the allow list and the thumbnail
/// queue, and returns the queue generation for its background work. Opening another folder in the
/// view drops that view's waiting thumbnail work. Listing the same folder again (F5, a watcher
/// rescan, a new subfolder, a tab coming back) keeps requested work: the filmstrip and the
/// duplicates dialog ask for it only once. Other views keep everything.
fn take_folder(allow: &AllowList, thumbs: &ThumbQueue, view: &str, folder: &str) -> u64 {
    allow.set_view_folder(view, PathBuf::from(folder));
    thumbs.open_view(view, Path::new(folder))
}

/// Opens `path` in `view` (with the fallback of `scan_with_fallback`): the view's newest open owns
/// its allow-list entry and thumbnail work, and the folder becomes the most recent one. The
/// watcher and the background thumbnails start on a thread afterwards (`setup_folder`), so the
/// grid paints first. Other views are not touched.
pub(crate) fn open_folder_impl(app: &AppHandle, st: &AppState, view: &str, path: &str) -> Result<OpenResult, MediaError> {
    let seq = st.views.begin(view);
    let mut result = scan_with_fallback(path)?;
    // The view's old watcher stops now (after the lock is released): its events would be about
    // the folder the view has just left.
    let taken = st.views.if_current(view, seq, || {
        let generation = take_folder(&st.allow, &st.thumbs, view, &result.listing.path);
        (generation, lock(&st.watchers).remove(view))
    });
    let Some((generation, _old_watcher)) = taken else {
        // A newer open_folder of this view has started (or the view was closed); it owns the
        // view's state now.
        return Ok(result);
    };
    mark_cached(&st.cache, &mut result.listing);

    let recent = lock(&st.db).touch_recent(&result.listing.path);
    let listing = result.listing.clone();
    let handle = app.clone();
    let id = view.to_string();
    if let Err(e) = std::thread::Builder::new().name("folder-setup".into()).spawn(move || match handle.try_state::<AppState>() {
        Some(st) => setup_folder(&handle, &st, &id, seq, generation, &listing),
        None => eprintln!("lumen: folder setup ran before startup finished"),
    }) {
        eprintln!("lumen: could not start live updates and thumbnails for {}: {e}", result.listing.path);
    }
    // Relinking and missing-marking run in the background, after this command's own database
    // write so they never delay the listing.
    crate::library::relink_job::spawn_relink(app, view.to_string(), seq, result.listing.path.clone(), result.listing.files.clone());
    recent?;
    crate::jumplist::schedule_rebuild(app);
    Ok(result)
}

/// Lists `path` in the pane `view` (an id the web layer chose). Two panes are two views: each
/// keeps its own folder, thumbnail work and watcher.
#[tauri::command]
pub async fn open_folder(app: AppHandle, view: String, path: String) -> Result<OpenResult, MediaError> {
    blocking(&app, move |app, st| open_folder_impl(app, st, &view, &path)).await
}

/// Takes away what `view` holds while it is on screen: its watcher and its waiting thumbnail
/// work. With `forget` its folder also leaves the allow list (the view is closed, not suspended).
pub(crate) fn release_view(views: &OpenViews, allow: &AllowList, thumbs: &ThumbQueue, watchers: &Mutex<HashMap<String, FolderWatcher>>, view: &str, forget: bool) {
    let watcher = views.end(view, || {
        if forget {
            allow.close_view(view);
        }
        thumbs.close_view(view);
        lock(watchers).remove(view)
    });
    drop(watcher); // stops watching; outside the lock
}

/// The pane `view` is gone (its tab was closed, or the split was): its folder is no longer
/// readable through it, its thumbnail work is dropped and its watcher stops.
#[tauri::command]
pub async fn close_view(app: AppHandle, view: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        release_view(&st.views, &st.allow, &st.thumbs, &st.watchers, &view, true);
        Ok(())
    })
    .await
}

/// The pane `view` left the screen with its tab: no watcher and no thumbnail work while it is in
/// the background. Its folder stays readable, so its pictures are there the moment the tab
/// returns; `open_folder` then lists it again.
#[tauri::command]
pub async fn suspend_view(app: AppHandle, view: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        release_view(&st.views, &st.allow, &st.thumbs, &st.watchers, &view, false);
        Ok(())
    })
    .await
}

/// The pane `view` is the active one: its thumbnails are made before the other pane's.
#[tauri::command]
pub async fn focus_view(app: AppHandle, view: String) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        st.thumbs.focus_view(&view);
        Ok(())
    })
    .await
}

/// Remembers the open tabs for the next start (tab_session.rs).
#[tauri::command]
pub async fn save_tabs(app: AppHandle, session: TabSession) -> Result<(), MediaError> {
    blocking(&app, move |_, st| crate::tab_session::save(&lock(&st.db), session)).await
}

/// Everything the first screen needs, in one call: the remembered tabs, the launch target (else
/// the active tab's folder) opened in `BOOT_VIEW`, its saved view and the ratings of its files,
/// plus the settings the shell shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupState {
    pub launch: Option<LaunchTarget>,
    /// The tabs of the last session (only when Lumen starts where it left off). Just the folder
    /// in `open` is listed here; the other tabs are listed when they are first shown.
    pub tabs: Option<TabSession>,
    pub open: Option<OpenResult>,
    pub view: Option<ViewState>,
    pub meta: HashMap<String, FileMeta>,
    /// Why the folder to show could not be opened (the start screen shows instead).
    pub open_error: Option<MediaError>,
    /// The folder that failed, so it can be retried.
    pub failed_folder: Option<String>,
    /// A network folder to open, not opened here: an offline share can take many seconds to
    /// answer, so the web layer opens it while the start screen stays usable (and cancellable).
    pub pending_folder: Option<String>,
    pub show_hidden: bool,
    pub private_window: bool,
    pub cache_memory_only: bool,
    /// Windows' text size (1.0 = 100 %), see text_scale.rs.
    pub text_scale: f64,
}

pub(crate) fn startup_state_impl(app: &AppHandle, st: &AppState) -> Result<StartupState, MediaError> {
    let launch = lock(&st.launch).take();
    if let Some(LaunchTarget::File { file, .. }) = &launch {
        st.allow.allow_file(PathBuf::from(file));
    }
    let (tabs, last) = {
        let db = lock(&st.db);
        match crate::settings::startup_mode(&db)? {
            crate::settings::StartupMode::LastFolder => (crate::tab_session::load(&db), db.last_folder()?),
            crate::settings::StartupMode::StartScreen => (None, None),
        }
    };
    let folder = first_folder(launch.as_ref(), tabs.as_ref(), last);
    let mut state = StartupState {
        launch,
        tabs,
        open: None,
        view: None,
        meta: HashMap::new(),
        open_error: None,
        failed_folder: None,
        pending_folder: None,
        show_hidden: crate::scan::show_hidden(),
        private_window: crate::file_commands::get_private_window_impl(&st.db).unwrap_or_else(|e| {
            eprintln!("lumen: could not read the private-window setting: {e}");
            false
        }),
        cache_memory_only: st.cache.is_memory_only(),
        text_scale: crate::text_scale::read_or_default(),
    };
    let Some(folder) = folder else { return Ok(state) };
    if open_later(&folder) {
        state.pending_folder = Some(folder);
        return Ok(state);
    }
    match open_folder_impl(app, st, BOOT_VIEW, &folder) {
        Ok(res) => {
            state.view = lock(&st.db).view_state(&res.listing.path).unwrap_or_else(|e| {
                eprintln!("lumen: ignoring unreadable saved view for {}: {e}", res.listing.path);
                None
            });
            let paths: Vec<String> = res.listing.files.iter().map(|f| f.path.clone()).collect();
            match crate::file_commands::get_meta_impl(&st.allow, &st.db, &paths) {
                Ok(m) => state.meta = m,
                Err(e) => eprintln!("lumen: could not load ratings for {}: {e}", res.listing.path),
            }
            state.open = Some(res);
        }
        Err(e) => {
            eprintln!("lumen: could not open {folder} at start: {e}");
            state.open_error = Some(e);
            state.failed_folder = Some(folder);
        }
    }
    Ok(state)
}

/// The folder start-up opens before the first screen: the launch target's, else the one the active
/// tab showed (none when that tab was the start screen), else, without remembered tabs, the last
/// folder.
pub(crate) fn first_folder(launch: Option<&LaunchTarget>, tabs: Option<&TabSession>, last: Option<String>) -> Option<String> {
    match (launch, tabs) {
        (Some(LaunchTarget::Folder { folder } | LaunchTarget::File { folder, .. }), _) => Some(folder.clone()),
        (None, Some(tabs)) => tabs.active_folder().map(str::to_string),
        (None, None) => last,
    }
}

/// Whether start-up leaves `folder` to the web layer instead of opening it before the first
/// screen: network shares and mapped network drives (a drive type query, no network access).
pub(crate) fn open_later(folder: &str) -> bool {
    crate::start_places::is_remote(Path::new(folder))
}

#[tauri::command]
pub async fn startup_state(app: AppHandle) -> Result<StartupState, MediaError> {
    blocking(&app, startup_state_impl).await
}

#[tauri::command]
pub async fn recent_folders_info(app: AppHandle) -> Result<Vec<crate::start_places::RecentFolder>, MediaError> {
    blocking(&app, |_, st| {
        let paths = lock(&st.db).recent_folders(RECENT_LIMIT)?;
        Ok(crate::start_places::recent_info(paths))
    })
    .await
}

/// What a path dropped on the start screen opens: a folder, or a file in its folder. A file must
/// already be allowed, which only the native drop handler does (lib.rs): the web layer cannot
/// make a file readable by naming it here.
pub(crate) fn resolve_dropped_impl(allow: &crate::protocol::AllowList, path: String) -> Result<Option<LaunchTarget>, MediaError> {
    let target = launch::parse_launch_args(&["lumen".to_string(), path]);
    if let Some(LaunchTarget::File { file, .. }) = &target {
        if !allow.is_allowed(Path::new(file)) {
            return Err(MediaError::AccessDenied(format!("{file} was not dropped on Lumen")));
        }
    }
    Ok(target)
}

#[tauri::command]
pub async fn resolve_dropped(app: AppHandle, path: String) -> Result<Option<LaunchTarget>, MediaError> {
    blocking(&app, move |_, st| resolve_dropped_impl(&st.allow, path)).await
}

#[tauri::command]
pub async fn forget_recent(app: AppHandle, path: String) -> Result<(), MediaError> {
    blocking(&app, move |app, st| {
        lock(&st.db).forget_recent(&path)?;
        crate::jumplist::schedule_rebuild(app);
        Ok(())
    })
    .await
}

/// Splits requested paths into those inside an open folder and logs the rest.
fn allowed_paths(st: &AppState, paths: Vec<String>) -> Vec<PathBuf> {
    let (allowed, denied): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().map(PathBuf::from).partition(|p| st.allow.is_allowed(p));
    if let Some(first) = denied.first() {
        eprintln!(
            "lumen: ignoring {} thumbnail request(s) outside the open folders (e.g. {})",
            denied.len(),
            first.display()
        );
    }
    allowed
}

/// Asks for thumbnails outside the grid (the editor's filmstrip, the duplicates dialog): ahead of
/// the background, and a grid's set_visible_thumbs never demotes them. They belong to no view
/// and wait as long as some view shows their folder.
#[tauri::command]
pub async fn request_thumbs(app: AppHandle, paths: Vec<String>) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        st.thumbs.enqueue("", allowed_paths(st, paths), Priority::Requested);
        Ok(())
    })
    .await
}

/// The tiles on screen in the grid of `view` that still need a thumbnail, in order: they replace
/// that view's visible tier, so work for rows scrolled past falls back to its background. The
/// other pane's tier is its own.
#[tauri::command]
pub async fn set_visible_thumbs(app: AppHandle, view: String, paths: Vec<String>) -> Result<(), MediaError> {
    blocking(&app, move |_, st| {
        st.thumbs.set_visible(&view, allowed_paths(st, paths));
        Ok(())
    })
    .await
}

/// Date headings in folders sorted by a date: none, one per day or one per month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DateSplit {
    #[default]
    Off,
    Day,
    Month,
}

/// Grid display choices from the ⋯ menu, remembered in the settings table.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridPrefs {
    /// Image tiles show their names all the time (setting `grid.names`, off by default).
    pub names: bool,
    /// The places sidebar is open (setting `places.open`, on by default).
    pub places: bool,
    /// "Photos on map" is offered (setting `map.enabled`, off by default: its map comes from the internet).
    #[serde(default)]
    pub map: bool,
    /// Folders sorted by a date are split by date (setting `grid.dates`, off by default).
    #[serde(default)]
    pub dates: DateSplit,
}

const SETTING_PHOTO_MAP: &str = "map.enabled";
const SETTING_GRID_NAMES: &str = "grid.names";
const SETTING_PLACES_OPEN: &str = "places.open";
const SETTING_GRID_DATES: &str = "grid.dates";

pub(crate) fn get_grid_prefs_impl(db: &crate::db::Db) -> Result<GridPrefs, MediaError> {
    Ok(GridPrefs {
        names: db.get_setting(SETTING_GRID_NAMES)?.as_deref() == Some("1"),
        places: db.get_setting(SETTING_PLACES_OPEN)?.as_deref() != Some("0"),
        map: db.get_setting(SETTING_PHOTO_MAP)?.as_deref() == Some("1"),
        dates: match db.get_setting(SETTING_GRID_DATES)?.as_deref() {
            Some("day") => DateSplit::Day,
            Some("month") => DateSplit::Month,
            _ => DateSplit::Off,
        },
    })
}

pub(crate) fn set_grid_prefs_impl(db: &crate::db::Db, prefs: &GridPrefs) -> Result<(), MediaError> {
    let flag = |b: bool| if b { "1" } else { "0" };
    db.set_setting(SETTING_GRID_NAMES, flag(prefs.names))?;
    db.set_setting(SETTING_PLACES_OPEN, flag(prefs.places))?;
    db.set_setting(SETTING_PHOTO_MAP, flag(prefs.map))?;
    db.set_setting(
        SETTING_GRID_DATES,
        match prefs.dates {
            DateSplit::Off => "off",
            DateSplit::Day => "day",
            DateSplit::Month => "month",
        },
    )
}

#[tauri::command]
pub async fn get_grid_prefs(app: AppHandle) -> Result<GridPrefs, MediaError> {
    blocking(&app, |_, st| get_grid_prefs_impl(&lock(&st.db))).await
}

#[tauri::command]
pub async fn set_grid_prefs(app: AppHandle, prefs: GridPrefs) -> Result<(), MediaError> {
    blocking(&app, move |app, st| {
        set_grid_prefs_impl(&lock(&st.db), &prefs)?;
        // Off leaves nothing behind that shows which places were looked at.
        if !prefs.map {
            crate::settings::clear_cache_impl(&crate::settings::data_dir(app)?, crate::settings::CacheKind::Map)?;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Result<Option<String>, MediaError> {
    blocking(&app, |app, _| {
        let mut dialog = app.dialog().file().set_title("Open folder");
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        match dialog.blocking_pick_folder() {
            None => Ok(None),
            Some(picked) => picked
                .into_path()
                .map(|p| Some(launch::display(&p)))
                .map_err(|e| MediaError::Io(format!("folder picker returned an unusable path: {e}"))),
        }
    })
    .await
}

#[tauri::command]
pub async fn last_folder(app: AppHandle) -> Result<Option<String>, MediaError> {
    blocking(&app, |_, st| lock(&st.db).last_folder()).await
}

#[tauri::command]
pub async fn recent_folders(app: AppHandle) -> Result<Vec<String>, MediaError> {
    blocking(&app, |_, st| lock(&st.db).recent_folders(RECENT_LIMIT)).await
}

#[tauri::command]
pub async fn get_view_state(app: AppHandle, folder: String) -> Result<Option<ViewState>, MediaError> {
    blocking(&app, move |_, st| match lock(&st.db).view_state(&folder) {
        Ok(v) => Ok(v),
        Err(e) => {
            // A bad saved view must not block opening the folder.
            eprintln!("lumen: ignoring unreadable saved view for {folder}: {e}");
            Ok(None)
        }
    })
    .await
}

#[tauri::command]
pub async fn save_view_state(app: AppHandle, state: ViewState) -> Result<(), MediaError> {
    blocking(&app, move |_, st| lock(&st.db).save_view_state(&state)).await
}

/// The user chose what to sort `folder` by.
#[tauri::command]
pub async fn save_folder_sort(app: AppHandle, folder: String, sort: SortKey, sort_desc: bool) -> Result<(), MediaError> {
    blocking(&app, move |_, st| lock(&st.db).save_folder_sort(&folder, sort, sort_desc)).await
}

#[tauri::command]
pub async fn take_launch_target(app: AppHandle) -> Result<Option<LaunchTarget>, MediaError> {
    blocking(&app, |_, st| {
        let target = lock(&st.launch).take();
        if let Some(LaunchTarget::File { file, .. }) = &target {
            st.allow.allow_file(PathBuf::from(file));
        }
        Ok(target)
    })
    .await
}

#[tauri::command]
pub async fn cache_status(app: AppHandle) -> Result<CacheStatus, MediaError> {
    blocking(&app, |_, st| Ok(CacheStatus { memory_only: st.cache.is_memory_only() })).await
}

/// Single-instance callback: a second launch forwards its target here and focuses the window.
pub fn on_second_instance(app: &AppHandle, args: &[String], cwd: &str) {
    let args = launch::resolve_args(args, cwd);
    if let Some(target) = launch::parse_launch_args(&args) {
        match app.try_state::<AppState>() {
            Some(st) => {
                if let LaunchTarget::File { file, .. } = &target {
                    st.allow.allow_file(PathBuf::from(file));
                }
            }
            None => eprintln!("lumen: second instance arrived before startup finished; {target:?} may not be viewable"),
        }
        if let Err(e) = app.emit(EVENT_LAUNCH_TARGET, &target) {
            eprintln!("lumen: could not forward launch target {target:?}: {e}");
        }
    }
    match app.get_webview_window("main") {
        Some(w) => {
            for (what, res) in [("unminimize", w.unminimize()), ("show", w.show()), ("focus", w.set_focus())] {
                if let Err(e) = res {
                    eprintln!("lumen: could not {what} the main window: {e}");
                }
            }
        }
        None => eprintln!("lumen: second instance: main window not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::MediaKind;
    use std::fs;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn existing_folder_opens_without_fallback() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.jpg"), b"x").unwrap();
        let r = scan_with_fallback(&s(dir.path())).unwrap();
        assert_eq!(r.listing.path, s(dir.path()));
        assert_eq!(r.fell_back_from, None);
        assert_eq!(r.listing.files.len(), 1);
    }

    #[test]
    fn forward_slashes_and_trailing_separator_are_normalised() {
        let dir = tempfile::tempdir().unwrap();
        let slashed = format!("{}/", s(dir.path()).replace('\\', "/"));
        let r = scan_with_fallback(&slashed).unwrap();
        assert_eq!(r.listing.path, s(dir.path()));
        assert_eq!(r.fell_back_from, None);
    }

    #[test]
    fn any_spelling_opens_with_the_on_disk_case() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("Ferie Æblerne");
        fs::create_dir(&real).unwrap();
        let typed = dir.path().join("ferie æBLERNE");
        let mut typed = s(&typed);
        typed.replace_range(0..1, &typed[0..1].to_ascii_lowercase());
        let r = scan_with_fallback(&typed).unwrap();
        assert_eq!(r.listing.path, s(&real));
        assert_eq!(r.fell_back_from, None);
    }

    #[test]
    fn environment_variables_expand() {
        let var = |n: &str| (n == "USERPROFILE").then(|| r"C:\Users\b".to_string());
        assert_eq!(expand_env(r"%USERPROFILE%\Pictures", var), r"C:\Users\b\Pictures");
        assert_eq!(expand_env(r"%NOPE%\x", var), r"%NOPE%\x");
        assert_eq!(expand_env(r"C:\100% sure\%", var), r"C:\100% sure\%");
        assert_eq!(expand_env(r"C:\a%%b", var), r"C:\a%%b");
        assert_eq!(expand_env(r"C:\plain", var), r"C:\plain");
    }

    #[test]
    fn missing_components_keep_their_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("Not There").join("deeper");
        assert_eq!(on_disk_case(&p), p);
        assert_eq!(on_disk_case(Path::new(r"c:\")), PathBuf::from(r"C:\"));
    }

    #[test]
    fn startup_payload_serializes_camel_case() {
        let st = StartupState {
            launch: None,
            tabs: Some(TabSession {
                tabs: vec![crate::tab_session::SavedTab { left: Some("C:\\x".into()), right: None, split: false, right_active: false, ratio: 0.5 }],
                active: 0,
            }),
            open: None,
            view: None,
            meta: HashMap::new(),
            open_error: Some(MediaError::NotFound("x".into())),
            failed_folder: Some("C:\\x".into()),
            pending_folder: Some(r"\\nas\photos".into()),
            show_hidden: true,
            private_window: false,
            cache_memory_only: false,
            text_scale: 1.25,
        };
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!(v["textScale"], 1.25);
        assert_eq!(v["openError"]["kind"], "NotFound");
        assert_eq!(v["failedFolder"], "C:\\x");
        assert_eq!(v["cacheMemoryOnly"], false);
        assert_eq!(v["pendingFolder"], r"\\nas\photos");
        assert_eq!(v["tabs"]["tabs"][0]["rightActive"], false);
        assert_eq!(v["tabs"]["active"], 0);
    }

    #[test]
    fn network_folders_open_after_the_first_screen() {
        assert!(open_later(r"\\nas\photos\2026\trip"));
        assert!(open_later(r"\\?\UNC\nas\photos"));
        assert!(!open_later(r"C:\Windows"));
        let dir = tempfile::tempdir().unwrap();
        assert!(!open_later(&s(dir.path())));
    }

    #[test]
    fn only_typed_paths_expand_variables() {
        let dir = tempfile::tempdir().unwrap();
        // A real folder named like a variable opens as itself.
        let named = dir.path().join("%USERPROFILE%");
        fs::create_dir(&named).unwrap();
        fs::write(named.join("a.jpg"), b"x").unwrap();
        let r = scan_with_fallback(&s(&named)).unwrap();
        assert_eq!(r.listing.path, s(&named));
        assert_eq!(r.fell_back_from, None);
        // Typed, it is the variable.
        let home = std::env::var("USERPROFILE").unwrap();
        assert_eq!(typed_path(" %USERPROFILE%/Pictures "), format!(r"{home}\Pictures"));
    }

    #[test]
    fn names_below_a_missing_one_are_not_looked_up() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("Real")).unwrap();
        // "real" gets its case; "gone" is missing, so nothing below it is looked up.
        let typed = dir.path().join("real").join("gone").join("deeper");
        assert_eq!(on_disk_case(&typed), dir.path().join("Real").join("gone").join("deeper"));
    }

    #[test]
    fn dropped_files_must_come_from_a_native_drop() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("id.jpg");
        fs::write(&file, b"x").unwrap();
        let allow = crate::protocol::AllowList::new();
        assert!(matches!(resolve_dropped_impl(&allow, s(&file)), Err(MediaError::AccessDenied(_))));
        assert!(!allow.is_allowed(&file), "resolving never widens the allow list");
        allow.allow_file(file.clone());
        assert!(matches!(resolve_dropped_impl(&allow, s(&file)), Ok(Some(LaunchTarget::File { .. }))));
        // A folder needs no allow entry: opening it is what the drop asks for.
        let fresh = crate::protocol::AllowList::new();
        assert!(matches!(resolve_dropped_impl(&fresh, s(dir.path())), Ok(Some(LaunchTarget::Folder { .. }))));
    }

    #[test]
    fn a_folder_on_a_drive_that_is_not_there_is_not_found_and_nothing_else_is_shown() {
        let letter = ('D'..='Z').rev().find(|l| !Path::new(&format!("{l}:\\")).exists()).expect("a drive letter that is not in use");
        let gone = format!("{letter}:\\Film\\Ferie");
        assert!(root_is_away(Path::new(&gone)));
        assert!(matches!(scan_with_fallback(&gone), Err(MediaError::NotFound(_))));
        let t = tempfile::tempdir().unwrap();
        assert!(!root_is_away(t.path()));
        assert!(!root_is_away(&t.path().join("missing")));
    }

    #[test]
    fn missing_folder_falls_back_to_nearest_existing() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone").join("deeper");
        let r = scan_with_fallback(&s(&missing)).unwrap();
        assert_eq!(r.listing.path, s(dir.path()));
        assert_eq!(r.fell_back_from, Some(s(&missing)));
    }

    #[test]
    fn nothing_existing_returns_original_error() {
        assert!(matches!(scan_with_fallback(""), Err(MediaError::NotFound(_))));
    }

    #[test]
    fn non_fallback_errors_propagate() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        fs::write(&file, b"x").unwrap();
        // A file is not a folder: not NotFound/AccessDenied, so no fallback.
        let err = scan_with_fallback(&s(&file)).unwrap_err();
        assert!(!matches!(err, MediaError::NotFound(_) | MediaError::AccessDenied(_)), "{err:?}");
    }

    #[test]
    fn watcher_changes_queue_added_and_modified_media() {
        let entry = |path: &str, kind| crate::scan::Entry {
            path: path.into(),
            name: path.into(),
            kind,
            ext: "x".into(),
            size: 1,
            modified_ms: 0,
            thumb: false,
            online: false,
            sort_key: String::new(),
        };
        let change = FolderChange {
            added: vec![entry("C:\\a\\new.jpg", MediaKind::Image), entry("C:\\a\\clip.mp4", MediaKind::Video)],
            removed: vec!["C:\\a\\gone.jpg".into()],
            modified: vec![entry("C:\\a\\edited.png", MediaKind::Image), entry("C:\\a\\song.mp3", MediaKind::Audio)],
            folders_changed: false,
            rescan: false,
        };
        assert_eq!(
            changed_thumb_paths(&change),
            vec![
                PathBuf::from("C:\\a\\new.jpg"),
                PathBuf::from("C:\\a\\clip.mp4"),
                PathBuf::from("C:\\a\\edited.png"),
                PathBuf::from("C:\\a\\song.mp3"),
            ]
        );
    }

    fn file(name: &str, size: u64, modified_ms: i64, thumb: bool) -> Entry {
        Entry {
            path: format!("C:\\f\\{name}"),
            name: name.into(),
            kind: MediaKind::Image,
            ext: "jpg".into(),
            size,
            modified_ms,
            thumb,
            online: false,
            sort_key: crate::name_order::sort_key(name),
        }
    }

    #[test]
    fn background_thumbnails_follow_the_saved_sort_and_skip_cached() {
        let listing = FolderListing {
            path: "C:\\f".into(),
            folders: vec![crate::scan::FolderEntry { path: "C:\\f\\sub".into(), name: "sub".into(), modified_ms: 0, size: 0, thumb: false, sort_key: crate::name_order::sort_key("sub") }],
            files: vec![file("a.jpg", 30, 3, false), file("b.jpg", 10, 1, true), file("c.jpg", 20, 2, false)],
        };
        let names = |v: Vec<PathBuf>| v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names(background_order(&listing, SortKey::Name, false)), ["sub", "a.jpg", "c.jpg"]);
        assert_eq!(names(background_order(&listing, SortKey::Size, false)), ["sub", "c.jpg", "a.jpg"]);
        assert_eq!(names(background_order(&listing, SortKey::Modified, true)), ["sub", "a.jpg", "c.jpg"]);
        assert_eq!(names(background_order(&listing, SortKey::Rating, true)), ["sub", "a.jpg", "c.jpg"]);
    }

    #[test]
    fn listing_entries_learn_which_thumbnails_are_cached() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ThumbCache::new(dir.path().join("thumbs"));
        let photo = dir.path().join("a.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&photo).unwrap();
        fs::write(dir.path().join("b.png"), b"not a picture").unwrap();
        let mut listing = scan::scan_folder(dir.path()).unwrap();
        mark_cached(&cache, &mut listing);
        assert!(listing.files.iter().all(|f| !f.thumb));
        // Make a's thumbnail through a queue sharing the cache.
        let shared = Arc::new(cache);
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let q = ThumbQueue::new(shared.clone(), 1, move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        q.enqueue("", vec![photo.clone()], Priority::Requested);
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        mark_cached(&shared, &mut listing);
        let thumb: Vec<(&str, bool)> = listing.files.iter().map(|f| (f.name.as_str(), f.thumb)).collect();
        assert_eq!(thumb, [("a.png", true), ("b.png", false)]);
    }

    #[test]
    fn refreshing_the_open_folder_keeps_requested_thumbnails() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(ThumbCache::new(dir.path().join("thumbs")));
        let q = ThumbQueue::idle(cache);
        let allow = AllowList::new();
        let folder = dir.path().join("Photos");
        let other = dir.path().join("Other");
        let folder_s = folder.to_string_lossy().to_string();
        let generation = take_folder(&allow, &q, "left", &folder_s);
        // The duplicates dialog asks once for a file in a subfolder; the grid shows a tile.
        q.enqueue("left", vec![folder.join("sub").join("dup.jpg")], Priority::Requested);
        q.set_visible("left", vec![folder.join("tile.jpg")]);
        q.enqueue_uncached("left", vec![folder.join("bg.jpg")], generation);
        assert_eq!(q.waiting(), 3);

        // F5 (or a new subfolder) lists the same folder again, spelled differently.
        let refreshed = take_folder(&allow, &q, "left", &folder_s.to_uppercase());
        assert_ne!(refreshed, generation);
        assert_eq!(q.waiting(), 1);
        assert!(allow.is_open_folder(&folder));

        take_folder(&allow, &q, "left", &other.to_string_lossy());
        assert_eq!(q.waiting(), 0);
        assert!(allow.is_open_folder(&other));
        assert!(!allow.is_open_folder(&folder));
    }

    #[test]
    fn a_second_pane_leaves_the_first_ones_folder_and_work_alone() {
        let dir = tempfile::tempdir().unwrap();
        let q = ThumbQueue::idle(Arc::new(ThumbCache::new(dir.path().join("thumbs"))));
        let allow = AllowList::new();
        let left = dir.path().join("Left");
        let right = dir.path().join("Right");
        let generation = take_folder(&allow, &q, "left", &left.to_string_lossy());
        q.set_visible("left", vec![left.join("tile.jpg")]);
        q.enqueue_uncached("left", vec![left.join("bg.jpg")], generation);

        // The right pane opens a folder, then another one.
        take_folder(&allow, &q, "right", &right.to_string_lossy());
        q.set_visible("right", vec![right.join("r.jpg")]);
        take_folder(&allow, &q, "right", &dir.path().join("Elsewhere").to_string_lossy());
        assert!(allow.is_open_folder(&left) && allow.is_allowed(&left.join("tile.jpg")));
        assert!(!allow.is_open_folder(&right));
        let order: Vec<PathBuf> = std::iter::from_fn(|| q.pop_waiting()).collect();
        assert_eq!(order, [left.join("tile.jpg"), left.join("bg.jpg")]);
    }

    #[test]
    fn a_tab_in_the_background_keeps_its_folder_readable_but_no_work() {
        let dir = tempfile::tempdir().unwrap();
        let q = ThumbQueue::idle(Arc::new(ThumbCache::new(dir.path().join("thumbs"))));
        let allow = AllowList::new();
        let views = OpenViews::new();
        let watchers = Mutex::new(HashMap::new());
        let folder = dir.path().join("Photos");
        std::fs::create_dir(&folder).unwrap();
        let open = |view: &str| {
            let seq = views.begin(view);
            let generation = take_folder(&allow, &q, view, &folder.to_string_lossy());
            let w = FolderWatcher::start(&folder, |_| {}).unwrap();
            lock(&watchers).insert(view.to_string(), w);
            (seq, generation)
        };
        let (seq, generation) = open("tab1");
        q.set_visible("tab1", vec![folder.join("tile.jpg")]);

        // The tab goes to the background.
        release_view(&views, &allow, &q, &watchers, "tab1", false);
        assert!(allow.is_allowed(&folder.join("tile.jpg")), "its pictures stay readable");
        assert_eq!(q.waiting(), 0);
        assert!(lock(&watchers).is_empty());
        assert!(!views.is_current("tab1", seq), "a setup still running must not bring the watcher back");
        q.enqueue_uncached("tab1", vec![folder.join("bg.jpg")], generation);
        assert_eq!(q.waiting(), 0);

        // It comes back (listed again), then is closed for good.
        open("tab1");
        assert_eq!(lock(&watchers).len(), 1);
        release_view(&views, &allow, &q, &watchers, "tab1", true);
        assert!(!allow.is_open_folder(&folder) && !allow.is_allowed(&folder.join("tile.jpg")));
        assert!(lock(&watchers).is_empty());
    }

    #[test]
    fn start_up_opens_the_launch_target_else_the_active_tab() {
        use crate::tab_session::SavedTab;
        let tab = |left: Option<&str>| SavedTab { left: left.map(str::to_string), right: None, split: false, right_active: false, ratio: 0.5 };
        let tabs = TabSession { tabs: vec![tab(Some("C:\\A")), tab(Some("C:\\B"))], active: 1 };
        let launch = LaunchTarget::File { folder: "D:\\Film".into(), file: "D:\\Film\\a.mp4".into(), start_ms: None };
        let last = || Some("C:\\Last".to_string());
        assert_eq!(first_folder(Some(&launch), Some(&tabs), last()), Some("D:\\Film".into()));
        assert_eq!(first_folder(None, Some(&tabs), last()), Some("C:\\B".into()));
        // The active tab was the start screen: nothing is opened, the last folder is not put there.
        let start = TabSession { tabs: vec![tab(Some("C:\\A")), tab(None)], active: 1 };
        assert_eq!(first_folder(None, Some(&start), last()), None);
        // No remembered tabs (the first start after tabs arrived): as before, the last folder.
        assert_eq!(first_folder(None, None, last()), Some("C:\\Last".into()));
        assert_eq!(first_folder(None, None, None), None);
    }

    #[test]
    fn grid_prefs_roundtrip() {
        let db = crate::db::Db::open_in_memory().unwrap();
        assert_eq!(get_grid_prefs_impl(&db).unwrap(), GridPrefs { names: false, places: true, map: false, dates: DateSplit::Off });
        let all = GridPrefs { names: true, places: false, map: true, dates: DateSplit::Month };
        set_grid_prefs_impl(&db, &all).unwrap();
        assert_eq!(get_grid_prefs_impl(&db).unwrap(), all);
        let p: GridPrefs = serde_json::from_value(serde_json::json!({ "names": false, "places": true })).unwrap();
        set_grid_prefs_impl(&db, &p).unwrap();
        assert_eq!(get_grid_prefs_impl(&db).unwrap(), p);
    }

    #[test]
    fn payloads_serialize_camel_case() {
        let r = OpenResult {
            listing: FolderListing { path: "C:\\a".into(), folders: vec![], files: vec![] },
            fell_back_from: Some("C:\\a\\b".into()),
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["fellBackFrom"], "C:\\a\\b");
        assert_eq!(v["listing"]["path"], "C:\\a");
        let v = serde_json::to_value(CacheStatus { memory_only: true }).unwrap();
        assert_eq!(v["memoryOnly"], true);
        let v = serde_json::to_value(WatchFailed { view: "v3".into(), folder: "C:\\a".into(), message: "no".into() }).unwrap();
        assert_eq!(v["folder"], "C:\\a");
        assert_eq!(v["view"], "v3");
        // A folder change names its view and folder beside the change's own fields.
        let change = FolderChange { removed: vec!["C:\\a\\gone.jpg".into()], folders_changed: true, ..FolderChange::default() };
        let v = serde_json::to_value(ViewChange { view: "v3", folder: "C:\\a", change: &change }).unwrap();
        assert_eq!(v["view"], "v3");
        assert_eq!(v["folder"], "C:\\a");
        assert_eq!(v["removed"][0], "C:\\a\\gone.jpg");
        assert_eq!(v["foldersChanged"], true);
    }
}
