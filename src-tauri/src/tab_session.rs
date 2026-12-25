//! The tabs that were open, remembered across restarts: one JSON value in the settings table
//! (`tabs.session`), written by the web layer whenever a tab, a folder or a split changes.

use crate::db::Db;
use crate::error::MediaError;
use serde::{Deserialize, Serialize};

const SETTING_TABS: &str = "tabs.session";
/// More tabs than this are not remembered (the strip scrolls long before).
pub const MAX_TABS: usize = 64;
/// The divider of a split tab stays between these shares of the width.
pub const MIN_RATIO: f64 = 0.2;
pub const MAX_RATIO: f64 = 0.8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTab {
    /// The folder of the left (or only) pane; `None` is the start screen.
    pub left: Option<String>,
    /// The folder of the right pane; kept while the tab is not split, so splitting again returns
    /// to it.
    #[serde(default)]
    pub right: Option<String>,
    #[serde(default)]
    pub split: bool,
    /// The right pane is the active one (only while split).
    #[serde(default)]
    pub right_active: bool,
    /// The left pane's share of the width.
    #[serde(default = "half")]
    pub ratio: f64,
}

fn half() -> f64 {
    0.5
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabSession {
    pub tabs: Vec<SavedTab>,
    /// Index of the active tab.
    #[serde(default)]
    pub active: usize,
}

impl TabSession {
    /// The session as it is stored and handed out: at most `MAX_TABS` tabs, the active index
    /// inside the list, sane ratios, and no split without a right folder. `None` without tabs.
    pub fn sanitized(mut self) -> Option<TabSession> {
        self.tabs.truncate(MAX_TABS);
        if self.tabs.is_empty() {
            return None;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        for t in &mut self.tabs {
            t.ratio = if t.ratio.is_finite() { t.ratio.clamp(MIN_RATIO, MAX_RATIO) } else { 0.5 };
            t.split = t.split && t.left.is_some() && t.right.is_some();
            t.right_active = t.right_active && t.split;
        }
        Some(self)
    }

    /// The folder the active tab's active pane shows: the one start-up opens before the first
    /// screen. `None` when that tab is the start screen.
    pub fn active_folder(&self) -> Option<&str> {
        let t = self.tabs.get(self.active)?;
        if t.split && t.right_active { t.right.as_deref() } else { t.left.as_deref() }
    }
}

/// The remembered tabs; `None` when there are none or the stored value cannot be read (the app
/// then starts as it did before tabs: with the last folder).
pub fn load(db: &Db) -> Option<TabSession> {
    let raw = match db.get_setting(SETTING_TABS) {
        Ok(Some(raw)) => raw,
        Ok(None) => return None,
        Err(e) => {
            eprintln!("lumen: could not read the remembered tabs: {e}");
            return None;
        }
    };
    match serde_json::from_str::<TabSession>(&raw) {
        Ok(session) => session.sanitized(),
        Err(e) => {
            eprintln!("lumen: ignoring the remembered tabs (unreadable): {e}");
            None
        }
    }
}

pub fn save(db: &Db, session: TabSession) -> Result<(), MediaError> {
    let Some(session) = session.sanitized() else {
        return Err(MediaError::Io("no tabs to remember".into()));
    };
    let raw = serde_json::to_string(&session).map_err(|e| MediaError::Io(format!("could not store the tabs: {e}")))?;
    db.set_setting(SETTING_TABS, &raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(left: Option<&str>) -> SavedTab {
        SavedTab { left: left.map(str::to_string), right: None, split: false, right_active: false, ratio: 0.5 }
    }

    #[test]
    fn tabs_roundtrip_through_the_settings_table() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(load(&db), None);
        let session = TabSession {
            tabs: vec![
                tab(Some("C:\\Photos")),
                SavedTab { left: Some("C:\\A".into()), right: Some("D:\\B".into()), split: true, right_active: true, ratio: 0.3 },
                tab(None),
            ],
            active: 1,
        };
        save(&db, session.clone()).unwrap();
        assert_eq!(load(&db), Some(session.clone()));
        assert_eq!(session.active_folder(), Some("D:\\B"));
        // The web layer's spelling.
        let raw = db.get_setting(SETTING_TABS).unwrap().unwrap();
        assert!(raw.contains("\"rightActive\":true") && raw.contains("\"active\":1"), "{raw}");
    }

    #[test]
    fn a_broken_or_odd_session_is_made_safe() {
        let db = Db::open_in_memory().unwrap();
        db.set_setting(SETTING_TABS, "{not json").unwrap();
        assert_eq!(load(&db), None);
        db.set_setting(SETTING_TABS, r#"{"tabs":[]}"#).unwrap();
        assert_eq!(load(&db), None);
        // Fields a newer or older version did not write, an index past the end, a wild ratio and a
        // split without a second folder.
        db.set_setting(SETTING_TABS, r#"{"tabs":[{"left":"C:\\A"},{"left":"C:\\B","split":true,"rightActive":true,"ratio":7}],"active":9}"#).unwrap();
        let s = load(&db).unwrap();
        assert_eq!(s.active, 1);
        assert_eq!(s.tabs[0], tab(Some("C:\\A")));
        assert_eq!(s.tabs[1], SavedTab { left: Some("C:\\B".into()), right: None, split: false, right_active: false, ratio: MAX_RATIO });
        assert_eq!(s.active_folder(), Some("C:\\B"));
        assert!(save(&db, TabSession { tabs: vec![], active: 0 }).is_err());
        let many = TabSession { tabs: vec![tab(None); MAX_TABS + 5], active: MAX_TABS + 2 };
        let kept = many.sanitized().unwrap();
        assert_eq!((kept.tabs.len(), kept.active), (MAX_TABS, MAX_TABS - 1));
        assert_eq!(kept.active_folder(), None, "the start screen");
    }
}
