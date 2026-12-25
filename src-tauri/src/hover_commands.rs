//! Commands for scrubbing a video on its grid tile: the strip (hover_strip.rs), stopping it, and
//! the setting that turns it off.

use std::path::Path;
use std::sync::Mutex;

use tauri::{AppHandle, Manager};

use crate::commands::{blocking, lock};
use crate::db::Db;
use crate::edit_commands::check_allowed;
use crate::error::MediaError;
use crate::hover_strip::StripReply;
use crate::protocol::ProtocolState;

/// "false" turns the previews off; on when unset.
pub const SETTING_HOVER_PREVIEW: &str = "grid.hover_preview";

pub(crate) fn get_hover_preview_impl(db: &Mutex<Db>) -> Result<bool, MediaError> {
    Ok(match lock(db).get_setting(SETTING_HOVER_PREVIEW)?.as_deref() {
        None | Some("true") => true,
        Some("false") => false,
        Some(other) => {
            eprintln!("lumen: ignoring unreadable setting {SETTING_HOVER_PREVIEW} ({other})");
            true
        }
    })
}

pub(crate) fn set_hover_preview_impl(db: &Mutex<Db>, on: bool) -> Result<(), MediaError> {
    lock(db).set_setting(SETTING_HOVER_PREVIEW, if on { "true" } else { "false" })
}

/// The strip of the video at `path` for the grid's request number `request` (they only grow):
/// ready at once when it is cached, else made now. Resolves to `cancelled` when a newer request
/// or `cancel_hover_strip` stopped it, and to `none` for a video that gets no strip (the reason is
/// in the log, not shown).
#[tauri::command]
pub async fn hover_strip(app: AppHandle, path: String, request: u64) -> Result<StripReply, MediaError> {
    blocking(&app, move |app, st| {
        check_allowed(&st.allow, &path)?;
        let state = app.try_state::<ProtocolState>().ok_or_else(|| MediaError::Io("application state is not ready yet".to_string()))?;
        Ok(state.hover.strip(Path::new(&path), request))
    })
    .await
}

/// The pointer left the tile: request `request` (and any before it) is no longer wanted. Not sent
/// to the blocking pool, so it is never queued behind the strip it stops.
#[tauri::command]
pub fn cancel_hover_strip(app: AppHandle, request: u64) {
    if let Some(st) = app.try_state::<ProtocolState>() {
        st.hover.cancel(request);
    }
}

#[tauri::command]
pub async fn get_hover_preview(app: AppHandle) -> Result<bool, MediaError> {
    blocking(&app, |_, st| get_hover_preview_impl(&st.db)).await
}

#[tauri::command]
pub async fn set_hover_preview(app: AppHandle, on: bool) -> Result<(), MediaError> {
    blocking(&app, move |_, st| set_hover_preview_impl(&st.db, on)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_previews_are_on_until_turned_off() {
        let db = Mutex::new(Db::open_in_memory().unwrap());
        assert!(get_hover_preview_impl(&db).unwrap());
        set_hover_preview_impl(&db, false).unwrap();
        assert!(!get_hover_preview_impl(&db).unwrap());
        set_hover_preview_impl(&db, true).unwrap();
        assert!(get_hover_preview_impl(&db).unwrap());
        lock(&db).set_setting(SETTING_HOVER_PREVIEW, "maybe").unwrap();
        assert!(get_hover_preview_impl(&db).unwrap());
    }
}
