pub mod animation;
pub mod audio;
pub mod audio_commands;
pub mod avif_header;
pub mod cloud;
pub mod commands;
pub mod db;
pub mod decode;
pub mod disk;
pub mod duplicates;
pub mod edit;
pub mod edit_commands;
pub mod error;
pub mod ffmpeg;
pub mod ffmpeg_commands;
pub mod file_commands;
pub mod fileops;
pub mod addons;
pub mod contact_sheet;
pub mod film;
pub mod frames;
pub mod histogram;
pub mod hover_commands;
pub mod hover_strip;
pub mod icc;
pub mod image_clipboard;
pub mod image_commands;
pub mod image_header;
pub mod image_view;
pub mod intro;
pub mod jumplist;
pub mod launch;
pub mod library;
pub mod logfile;
pub mod map_tiles;
pub mod media_info;
pub mod mini;
pub mod movie;
pub mod name_order;
pub mod ocr;
pub mod photo_info;
pub mod photo_map;
pub mod places;
pub mod protocol;
pub mod psd;
pub mod raw_preview;
pub mod scan;
pub mod sealed;
pub mod settings;
pub mod shell_thumb;
pub mod sound_cache;
pub mod sound_stream;
pub mod start_places;
pub mod speech;
pub mod speech_commands;
pub mod subtitle_store;
pub mod tab_session;
pub mod text_scale;
pub mod thumbs;
pub mod tonemap;
pub mod mp4_edits;
pub mod transcode;
pub mod tv;
pub mod video_cache;
pub mod video_commands;
pub mod video_cut;
pub mod video_edit;
pub mod vector;
pub mod video_gif;
pub mod video_stretch;
pub mod video_strip;
pub mod video_info;
pub mod views;
pub mod wallpaper;
pub mod watch;
pub mod wic;
pub mod window_state;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::Manager;

/// Thumbnail cache size cap, enforced once per start in the background.
const THUMB_CACHE_MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// Converted videos kept for replay, enforced once per start in the background.
const VIDEO_CACHE_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Lossless copies of sound the webview can't play.
const AUDIO_CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Decoded sound tracks of videos (AC-3, E-AC-3, DTS, TrueHD) the webview plays silently.
const SOUND_CACHE_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// `%LOCALAPPDATA%\Lumen` (global constraint; `app_local_data_dir()` would use the identifier).
fn data_dir(app: &tauri::App) -> tauri::Result<PathBuf> {
    Ok(app.path().local_data_dir()?.join("Lumen"))
}

fn thumb_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .saturating_sub(1)
        .max(1)
}

fn open_db(path: &Path) -> Result<db::Db, error::MediaError> {
    match db::Db::open(path) {
        Ok(db) => Ok(db),
        Err(e) => {
            eprintln!(
                "lumen: could not open database {} ({e}); recent folders and views will not be saved this session",
                path.display()
            );
            db::Db::open_in_memory()
        }
    }
}

/// `%LOCALAPPDATA%\Lumen\logs`, known before Tauri starts (the log must catch setup failures).
fn log_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Lumen").join("logs"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    window_state::mark_process_start();
    jumplist::set_app_id();
    match log_dir().map(|d| logfile::init(&d)) {
        Some(Ok(_)) => {}
        Some(Err(e)) => eprintln!("lumen: no log file this session: {e}"),
        None => eprintln!("lumen: no log file this session: LOCALAPPDATA is not set"),
    }
    eprintln!(
        "lumen: start {} on Windows {} with WebView2 {}",
        env!("CARGO_PKG_VERSION"),
        logfile::os_build().unwrap_or_else(|| "(unknown)".into()),
        tauri::webview_version().unwrap_or_else(|e| format!("(unknown: {e})"))
    );
    tauri::Builder::default()
        // Must be registered first.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            commands::on_second_instance(app, &args, &cwd);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = data_dir(app)?;
            if let Err(e) = std::fs::create_dir_all(&data_dir) {
                eprintln!("lumen: could not create data folder {}: {e}", data_dir.display());
            }

            let protocol_state = protocol::ProtocolState {
                allow: Arc::new(protocol::AllowList::new()),
                map_tiles: data_dir.join(map_tiles::FOLDER),
                thumbs: Arc::new(thumbs::ThumbCache::new(data_dir.join("thumbs"))),
                previews: protocol::PreviewCache::new(),
                frames: protocol::PreviewCache::frames(),
                images: image_view::ViewCaches::new(),
                frame_jobs: frames::FrameJobs::new(),
                hover: Arc::new(hover_strip::HoverStrips::new(data_dir.join("hover"))),
                videos: Arc::new(video_cache::VideoCache::new(data_dir.join("video"))),
                audios: Arc::new(video_cache::VideoCache::audio(data_dir.join("audio"))),
                sounds: Arc::new(sound_cache::SoundCache::new(data_dir.join("sound")).with_max_bytes(SOUND_CACHE_MAX_BYTES)),
            };
            let videos = protocol_state.videos.clone();
            let audios = protocol_state.audios.clone();
            let sounds = protocol_state.sounds.clone();
            let allow = protocol_state.allow.clone();
            let cache = protocol_state.thumbs.clone();
            let hover = protocol_state.hover.clone();
            let map_dir = protocol_state.map_tiles.clone();
            app.manage(protocol_state);
            app.manage(settings::DataDir(data_dir.clone()));
            addons::init(&data_dir);
            app.manage(film::Film::default());
            app.manage(film::music::Music::default());
            app.manage(speech::Speech::default());
            app.manage(subtitle_store::SubtitleStore::new(data_dir.join("subtitles")));

            let handle = app.handle().clone();
            let queue = thumbs::ThumbQueue::new(cache.clone(), thumb_workers(), move |ev| {
                commands::emit_thumb_event(&handle, ev)
            });
            let args: Vec<String> =
                std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
            app.manage(commands::AppState {
                db: Mutex::new(open_db(&data_dir.join("lumen.db"))?),
                allow,
                thumbs: Arc::new(queue),
                cache: cache.clone(),
                watchers: Mutex::new(std::collections::HashMap::new()),
                launch: Mutex::new(launch::parse_launch_args(&args)),
                views: views::OpenViews::new(),
                export: edit::export::ExportQueue::new(thumb_workers()),
                journal: Mutex::new(fileops::journal::Journal::open(data_dir.join("file-journal"))),
            });

            // The window starts hidden: placement and private mode are applied before anyone sees it,
            // and the page shows it once it has painted (`app_ready`), or a fallback after 3 s.
            app.manage(window_state::WindowMemory::new());
            let state = app.state::<commands::AppState>();
            match app.get_webview_window("main") {
                Some(w) => {
                    window_state::configure_webview(&w);
                    window_state::restore(&w, &commands::lock(&state.db));
                }
                None => eprintln!("lumen: main window missing at setup"),
            }
            window_state::spawn_show_fallback(app.handle());
            if let Err(e) = file_commands::load_show_hidden(&state.db) {
                eprintln!("lumen: could not read the hidden-files setting: {e}");
            }
            let private = file_commands::get_private_window_impl(&state.db).unwrap_or_else(|e| {
                eprintln!("lumen: could not read the private-window setting: {e}");
                false
            });
            if private {
                if let Err(e) = file_commands::apply_private_window(app.handle(), true) {
                    eprintln!("lumen: {e}");
                }
            }

            // A batch rename a crash interrupted is finished before any folder is shown.
            fileops::rename::init_pending(data_dir.join("pending-rename.json"));

            let handle = app.handle().clone();
            std::thread::Builder::new().name("shell-prune".into()).spawn(move || {
                let st = handle.state::<commands::AppState>();
                let pruned = commands::lock(&st.db).prune_shell_tables(db::now_ms());
                match pruned {
                    Ok((0, 0)) => {}
                    Ok((recent, views)) => eprintln!("lumen: pruned {recent} old recent folder(s) and {views} saved view(s)"),
                    Err(e) => eprintln!("lumen: could not prune recent folders: {e}"),
                }
            })?;

            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("library-prune".into())
                .spawn(move || library::relink_job::prune_missing_rows(&handle))?;

            std::thread::Builder::new()
                .name("thumb-prune".into())
                .spawn(move || {
                    cache.prune(THUMB_CACHE_MAX_BYTES);
                    hover.prune();
                    map_tiles::prune(&map_dir, map_tiles::MAX_BYTES);
                })?;
            std::thread::Builder::new()
                .name("video-prune".into())
                .spawn(move || {
                    videos.prune(VIDEO_CACHE_MAX_BYTES);
                    audios.prune(AUDIO_CACHE_MAX_BYTES);
                    sounds.prune(SOUND_CACHE_MAX_BYTES);
                })?;
            jumplist::schedule_rebuild(app.handle());
            text_scale::watch(app.handle());
            fileops::cut_watch::watch(app.handle());
            window_state::mark_setup_done();
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("media", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let state = app.state::<protocol::ProtocolState>();
                let response = protocol::handle(&request, &state);
                responder.respond(response.map(std::borrow::Cow::Owned));
            });
        })
        .invoke_handler(tauri::generate_handler![
            commands::open_folder,
            mini::mini_player,
            intro::find_intro,
            intro::cancel_intro,
            intro::get_skip_intro,
            intro::set_skip_intro,
            tv::tv_search,
            tv::tv_play,
            tv::tv_order,
            commands::close_view,
            commands::suspend_view,
            commands::focus_view,
            commands::save_tabs,
            commands::request_thumbs,
            commands::set_visible_thumbs,
            media_info::media_info,
            media_info::dates_taken,
            commands::get_grid_prefs,
            commands::set_grid_prefs,
            places::places,
            places::drive_letters,
            places::pin_folder,
            places::unpin_folder,
            places::move_pin,
            places::pinned_status,
            places::clear_recent_folders,
            places::complete_folder,
            places::resolve_location,
            commands::pick_folder,
            commands::last_folder,
            commands::recent_folders,
            commands::get_view_state,
            commands::save_view_state,
            commands::save_folder_sort,
            commands::take_launch_target,
            commands::cache_status,
            commands::startup_state,
            commands::recent_folders_info,
            commands::forget_recent,
            commands::resolve_dropped,
            commands::expand_path,
            start_places::start_places,
            logfile::log_frontend,
            logfile::open_log_folder,
            window_state::app_ready,
            window_state::close_blockers,
            window_state::stop_saves,
            settings::get_shell_settings,
            settings::set_startup_mode,
            settings::cache_usage,
            settings::clear_cache,
            settings::about_info,
            addons::addon_status,
            addons::addon_install,
            addons::addon_stop,
            addons::addon_remove,
            speech_commands::speech_listen,
            speech_commands::speech_want,
            speech_commands::speech_stop,
            speech_commands::speech_save,
            edit_commands::edit_info,
            edit_commands::edit_infos,
            edit_commands::auto_adjust,
            edit_commands::edit_histogram,
            edit_commands::auto_straighten,
            edit_commands::list_presets,
            edit_commands::save_preset,
            edit_commands::delete_preset,
            edit_commands::get_edits,
            edit_commands::save_edit,
            edit_commands::clear_edit,
            edit_commands::get_edit_settings,
            edit_commands::set_edit_settings,
            edit_commands::export_edits,
            edit_commands::cancel_export,
            file_commands::get_meta,
            file_commands::set_rating,
            file_commands::set_rejected,
            file_commands::add_tag,
            file_commands::remove_tag,
            file_commands::all_tags,
            file_commands::folder_tags,
            file_commands::search_library,
            file_commands::move_files,
            file_commands::copy_files,
            file_commands::rename_file,
            file_commands::preview_rename,
            file_commands::apply_rename,
            file_commands::recycle_files,
            file_commands::drive_has_recycle_bin,
            file_commands::undo_file_batch,
            file_commands::redo_file_batch,
            file_commands::next_undo,
            file_commands::file_history,
            file_commands::cancel_file_job,
            file_commands::compare_conflict,
            file_commands::create_folder,
            file_commands::get_confirm_recycle,
            file_commands::set_confirm_recycle,
            file_commands::show_properties,
            file_commands::open_with,
            file_commands::clipboard_set,
            fileops::cut_watch::cut_files,
            file_commands::clipboard_paste,
            file_commands::clipboard_paste_image,
            file_commands::clipboard_copy_image,
            file_commands::get_quick_folders,
            file_commands::set_quick_folders,
            file_commands::get_recent_targets,
            file_commands::get_viewer_prefs,
            file_commands::set_viewer_prefs,
            file_commands::save_screenshot,
            audio_commands::audio_info,
            audio_commands::analyze_audio,
            audio_commands::prepare_audio,
            audio_commands::cancel_audio,
            audio_commands::export_audio,
            audio_commands::cancel_analysis,
            audio_commands::audio_normalize_gain,
            audio_commands::audio_peaks,
            audio_commands::audio_silence_bounds,
            audio_commands::audio_queue_order,
            audio_commands::audio_spectrum,
            audio_commands::write_audio_tags,
            video_commands::export_video,
            video_commands::cancel_video_export,
            video_commands::video_edit_probe,
            video_commands::video_keyframe,
            video_commands::save_video_frame,
            video_commands::video_strip,
            hover_commands::hover_strip,
            hover_commands::cancel_hover_strip,
            hover_commands::get_hover_preview,
            hover_commands::set_hover_preview,
            file_commands::drag_out,
            file_commands::find_duplicates,
            file_commands::cancel_duplicates,
            photo_map::photo_map_open,
            photo_map::photo_map_close,
            photo_map::photo_map_markers,
            photo_map::photo_map_photos,
            file_commands::video_info,
            file_commands::photo_info,
            image_commands::image_header,
            image_commands::save_image_region,
            image_commands::copy_image,
            image_commands::keep_display_awake,
            image_commands::image_text,
            image_commands::animation_info,
            image_commands::image_histogram,
            image_commands::set_wallpaper,
            file_commands::get_position,
            file_commands::continue_watching,
            file_commands::forget_position,
            file_commands::set_position,
            file_commands::find_subtitles,
            file_commands::read_subtitles,
            file_commands::open_default_apps,
            file_commands::get_show_hidden,
            file_commands::set_show_hidden,
            file_commands::get_private_window,
            file_commands::set_private_window,
            file_commands::prepare_video,
            file_commands::cancel_video,
            ffmpeg_commands::ffmpeg_status,
            ffmpeg_commands::media_probe,
            ffmpeg_commands::prepare_sound,
            ffmpeg_commands::cancel_sound,
            ffmpeg_commands::embedded_subtitles,
            ffmpeg_commands::cancel_subtitles,
            film::music::music_open,
            film::music::music_next,
            film::music::music_sound,
            film::music::music_set,
            film::music::music_seek,
            film::music::music_close,
            film::music::music_devices,
            audio_commands::sound_gain,
            contact_sheet::save_contact_sheet,
            film::film_status,
            film::film_open,
            film::film_close,
            film::film_place,
            film::film_set,
            film::film_seek,
            film::film_step,
            film::film_add_subtitles,
            film::film_sound,
            film::film_picture,
            film::film_get,
            film::film_capture,
            film::film_match_rate,
            film::film_restore_rate,
            film::film_power,
        ])
        // Files dropped from Explorer: the keys held and the dropped paths (only those are allowed).
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::DragDrop(e) => {
                file_commands::on_drag_drop(window.app_handle(), &window.state::<commands::AppState>().allow, e);
            }
            // Placement is kept in memory while the window moves and stored when it closes.
            tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                if let Some(w) = window.app_handle().get_webview_window(window.label()) {
                    window_state::remember(&w);
                }
            }
            // Captured here, written on a worker thread (the database may be busy): see save().
            tauri::WindowEvent::CloseRequested { .. } => {
                if let Some(w) = window.app_handle().get_webview_window(window.label()) {
                    window_state::save(&w);
                }
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                window_state::finish_save(app);
            }
        });
}
