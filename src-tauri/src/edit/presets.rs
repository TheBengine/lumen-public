//! Editor presets: named light and colour settings (never crop or rotation). A few looks are
//! built in; the user's own are stored in the database (`edit_presets`).

use super::recipe::Recipe;
use crate::db::Db;
use crate::error::MediaError;
use serde::Serialize;

/// Longest preset name, in characters.
pub const MAX_NAME: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub name: String,
    /// Built in: cannot be replaced or deleted.
    pub built_in: bool,
    /// Only the light and colour fields are set; the rest is the default.
    pub recipe: Recipe,
}

/// Light and colour only (`with_adjustments_of` a default recipe).
fn light(r: Recipe) -> Recipe {
    Recipe::default().with_adjustments_of(&r)
}

pub fn built_in() -> Vec<Preset> {
    let p = |name: &str, recipe: Recipe| Preset { name: name.to_string(), built_in: true, recipe: light(recipe) };
    vec![
        p("Vivid", Recipe { contrast: 0.12, vibrance: 0.35, saturation: 0.08, ..Recipe::default() }),
        p("Warm", Recipe { warmth: 0.3, tint: 0.05, ..Recipe::default() }),
        p("Cool", Recipe { warmth: -0.3, ..Recipe::default() }),
        p("B&W", Recipe { saturation: -1.0, contrast: 0.15, ..Recipe::default() }),
        p("Matte", Recipe { contrast: -0.1, blacks: 0.4, highlights: -0.2, saturation: -0.15, ..Recipe::default() }),
    ]
}

/// The name as stored: trimmed, 1..=40 characters, not a built-in's name (any case).
pub fn validate_name(name: &str) -> Result<String, MediaError> {
    let n = name.trim();
    if n.is_empty() {
        return Err(MediaError::Unsupported("a preset needs a name".to_string()));
    }
    if n.chars().count() > MAX_NAME {
        return Err(MediaError::Unsupported(format!("a preset name can be at most {MAX_NAME} characters")));
    }
    if n.chars().any(char::is_control) {
        return Err(MediaError::Unsupported("a preset name cannot hold control characters".to_string()));
    }
    if built_in().iter().any(|b| b.name.eq_ignore_ascii_case(n)) {
        return Err(MediaError::Unsupported(format!("{n} is a built-in preset")));
    }
    Ok(n.to_string())
}

/// Built-ins first, then the user's (oldest first). A stored row that no longer parses is
/// skipped and logged.
pub fn list(db: &Db) -> Result<Vec<Preset>, MediaError> {
    let mut out = built_in();
    for (name, json) in db.list_presets()? {
        match serde_json::from_str::<Recipe>(&json) {
            Ok(r) => out.push(Preset { name, built_in: false, recipe: light(r) }),
            Err(e) => eprintln!("lumen: preset {name:?} could not be read ({e}); skipped"),
        }
    }
    Ok(out)
}

/// Stores the light and colour of `recipe` as `name` (replacing a preset of that name).
pub fn save(db: &Db, name: &str, recipe: &Recipe) -> Result<Preset, MediaError> {
    let name = validate_name(name)?;
    let r = light(recipe.clone());
    r.validate()?;
    let json = serde_json::to_string(&r).map_err(|e| MediaError::Io(format!("cannot encode preset: {e}")))?;
    db.save_preset(&name, &json)?;
    Ok(Preset { name, built_in: false, recipe: r })
}

pub fn delete(db: &Db, name: &str) -> Result<(), MediaError> {
    if built_in().iter().any(|b| b.name == name) {
        return Err(MediaError::Unsupported(format!("{name} is a built-in preset")));
    }
    db.delete_preset(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::recipe::{Mode, Rect};

    #[test]
    fn built_ins_are_valid_light_only_looks() {
        let b = built_in();
        assert_eq!(b.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Vivid", "Warm", "Cool", "B&W", "Matte"]);
        for p in &b {
            p.recipe.validate().unwrap();
            assert!(p.recipe.has_adjustments(), "{}", p.name);
            assert_eq!(Recipe::default().with_adjustments_of(&p.recipe), p.recipe);
        }
    }

    #[test]
    fn save_list_replace_delete() {
        let db = Db::open_in_memory().unwrap();
        let mine = Recipe {
            rotate: 90,
            mode: Mode::Fit,
            crop: Rect { x: 0.1, y: 0.1, w: 0.5, h: 0.5 },
            exposure: 0.2,
            shadows: 0.3,
            ..Recipe::default()
        };
        let saved = save(&db, "  Evening ", &mine).unwrap();
        assert_eq!(saved.name, "Evening");
        // Only the light and colour are kept.
        assert_eq!((saved.recipe.rotate, saved.recipe.mode, saved.recipe.exposure, saved.recipe.shadows), (0, Mode::Crop, 0.2, 0.3));
        save(&db, "Second", &Recipe { tint: 0.1, ..Recipe::default() }).unwrap();
        save(&db, "Evening", &Recipe { exposure: -0.1, ..Recipe::default() }).unwrap();
        let all = list(&db).unwrap();
        let user: Vec<_> = all.iter().filter(|p| !p.built_in).collect();
        assert_eq!(user.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Evening", "Second"]);
        assert_eq!(user[0].recipe.exposure, -0.1);
        delete(&db, "Evening").unwrap();
        assert_eq!(list(&db).unwrap().iter().filter(|p| !p.built_in).count(), 1);
        assert!(delete(&db, "Vivid").is_err());
    }

    #[test]
    fn names_are_checked() {
        assert!(validate_name("   ").is_err());
        assert!(validate_name(&"x".repeat(41)).is_err());
        assert!(validate_name("b&w").is_err());
        assert!(validate_name("a\nb").is_err());
        assert_eq!(validate_name("Film 1").unwrap(), "Film 1");
        let db = Db::open_in_memory().unwrap();
        assert!(save(&db, "Bad", &Recipe { exposure: 3.0, ..Recipe::default() }).is_err());
    }
}
