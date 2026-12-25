//! The edit recipe: what the user changed, independent of any pixels.

use super::curve::Curves;
use crate::error::MediaError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Default for Rect {
    fn default() -> Self {
        Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Aspect {
    #[default]
    Free,
    Original,
    Ratio { w: u32, h: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Crop,
    Fit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Fill {
    #[default]
    Black,
    Blur,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Recipe {
    pub rotate: u16,
    pub flip_h: bool,
    pub flip_v: bool,
    pub straighten: f64,
    pub aspect: Aspect,
    pub mode: Mode,
    pub crop: Rect,
    pub fill: Fill,
    pub margin: f64,
    pub brightness: f64,
    pub contrast: f64,
    pub saturation: f64,
    /// Temperature (the field keeps its first name): a white-balance gain in linear light.
    /// Until 2026-11 it was an additive red/blue offset; stored recipes now render with the gain.
    pub warmth: f64,
    pub exposure: f64,
    pub highlights: f64,
    pub shadows: f64,
    pub whites: f64,
    pub blacks: f64,
    pub tint: f64,
    pub vibrance: f64,
    /// Darkens (−) or lightens (+) towards the corners of the output; see `adjust::vignette_gain`.
    pub vignette: f64,
    /// Tone curves (empty: unchanged); applied after the sliders, before the vignette.
    pub curve: Curves,
}

/// The light and colour fields, all in −1..1 with 0 = unchanged.
pub const ADJUSTMENTS: [&str; 12] = [
    "exposure", "brightness", "contrast", "highlights", "shadows", "whites", "blacks", "warmth", "tint", "vibrance", "saturation", "vignette",
];

impl Default for Recipe {
    fn default() -> Self {
        Recipe {
            rotate: 0,
            flip_h: false,
            flip_v: false,
            straighten: 0.0,
            aspect: Aspect::Free,
            mode: Mode::Crop,
            crop: Rect::default(),
            fill: Fill::Black,
            margin: 0.0,
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            warmth: 0.0,
            exposure: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            tint: 0.0,
            vibrance: 0.0,
            vignette: 0.0,
            curve: Curves::default(),
        }
    }
}

fn invalid(msg: String) -> MediaError {
    MediaError::Unsupported(format!("recipe: {msg}"))
}

impl Recipe {
    pub fn validate(&self) -> Result<(), MediaError> {
        if !matches!(self.rotate, 0 | 90 | 180 | 270) {
            return Err(invalid(format!("rotate {} is not a multiple of 90", self.rotate)));
        }
        if !(self.straighten.is_finite() && self.straighten.abs() <= 45.0) {
            return Err(invalid(format!("straighten {} outside ±45", self.straighten)));
        }
        if !(self.margin.is_finite() && (0.0..=0.25).contains(&self.margin)) {
            return Err(invalid(format!("margin {} outside 0..0.25", self.margin)));
        }
        self.curve.validate().map_err(invalid)?;
        for (name, v) in ADJUSTMENTS.iter().zip(self.adjustments()) {
            if !(v.is_finite() && (-1.0..=1.0).contains(&v)) {
                return Err(invalid(format!("{name} {v} outside -1..1")));
            }
        }
        let c = self.crop;
        let ok = [c.x, c.y, c.w, c.h].iter().all(|v| v.is_finite())
            && c.w > 0.0
            && c.h > 0.0
            && c.w <= 1.0
            && c.h <= 1.0
            && c.x >= 0.0
            && c.y >= 0.0
            && c.x <= 1.0
            && c.y <= 1.0;
        if !ok {
            return Err(invalid(format!("crop {c:?} invalid")));
        }
        if let Aspect::Ratio { w, h } = self.aspect {
            if w == 0 || h == 0 {
                return Err(invalid("aspect ratio has a zero side".into()));
            }
        }
        Ok(())
    }

    /// The light and colour values, in the order of [`ADJUSTMENTS`].
    pub fn adjustments(&self) -> [f64; 12] {
        [
            self.exposure,
            self.brightness,
            self.contrast,
            self.highlights,
            self.shadows,
            self.whites,
            self.blacks,
            self.warmth,
            self.tint,
            self.vibrance,
            self.saturation,
            self.vignette,
        ]
    }

    pub fn has_adjustments(&self) -> bool {
        self.adjustments().iter().any(|&v| v != 0.0) || !self.curve.is_identity()
    }

    /// Light and colour only (crop, rotation and borders from `base`): what presets and
    /// "paste light and colour" carry.
    pub fn with_adjustments_of(&self, other: &Recipe) -> Recipe {
        Recipe {
            exposure: other.exposure,
            brightness: other.brightness,
            contrast: other.contrast,
            highlights: other.highlights,
            shadows: other.shadows,
            whites: other.whites,
            blacks: other.blacks,
            warmth: other.warmth,
            tint: other.tint,
            vibrance: other.vibrance,
            saturation: other.saturation,
            vignette: other.vignette,
            curve: other.curve.clone(),
            ..self.clone()
        }
    }

    /// Only rotate/flip applied: no crop, straighten, fit or adjustments.
    pub fn is_rotate_flip_only(&self) -> bool {
        self.mode == Mode::Crop
            && self.straighten == 0.0
            && self.crop == Rect::default()
            && !self.has_adjustments()
    }

    /// Crop (unstraightened), rotate and flip only: what the lossless JPEG path can do.
    pub fn is_crop_rotate_flip_only(&self) -> bool {
        self.mode == Mode::Crop && self.straighten == 0.0 && !self.has_adjustments()
    }

    pub fn is_unedited(&self) -> bool {
        self.is_rotate_flip_only() && self.rotate == 0 && !self.flip_h && !self.flip_v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn validate_rejects_out_of_range() {
        let bad = [
            Recipe { rotate: 45, ..Default::default() },
            Recipe { straighten: 46.0, ..Default::default() },
            Recipe { margin: 0.3, ..Default::default() },
            Recipe { brightness: 1.5, ..Default::default() },
            Recipe { shadows: -1.01, ..Default::default() },
            Recipe { vibrance: f64::NAN, ..Default::default() },
            Recipe { crop: Rect { x: 0.0, y: 0.0, w: 0.0, h: 1.0 }, ..Default::default() },
        ];
        for r in bad {
            assert!(matches!(r.validate(), Err(MediaError::Unsupported(_))), "{r:?}");
        }
        assert!(Recipe::default().validate().is_ok());
    }

    #[test]
    fn rotate_flip_only_detection() {
        let base = Recipe { rotate: 90, flip_h: true, ..Default::default() };
        assert!(base.is_rotate_flip_only());
        assert!(!Recipe { straighten: 0.1, ..base.clone() }.is_rotate_flip_only());
        assert!(!Recipe { crop: Rect { x: 0.0, y: 0.0, w: 0.9, h: 1.0 }, ..base.clone() }.is_rotate_flip_only());
        assert!(!Recipe { mode: Mode::Fit, ..base }.is_rotate_flip_only());
    }

    #[test]
    fn old_rows_without_the_new_fields_load() {
        let r: Recipe = serde_json::from_str(r#"{"rotate":90,"brightness":0.2,"warmth":0.5}"#).unwrap();
        assert_eq!((r.rotate, r.brightness, r.warmth, r.exposure, r.vibrance), (90, 0.2, 0.5, 0.0, 0.0));
        assert!(r.has_adjustments());
        assert!(!Recipe { shadows: 0.3, ..Default::default() }.is_rotate_flip_only());
        let mixed = Recipe { rotate: 90, ..Default::default() }.with_adjustments_of(&Recipe { tint: 0.4, crop: Rect { x: 0.1, y: 0.1, w: 0.5, h: 0.5 }, ..Default::default() });
        assert_eq!((mixed.rotate, mixed.tint, mixed.crop), (90, 0.4, Rect::default()));
    }

    #[test]
    fn unedited_default() {
        assert!(Recipe::default().is_unedited());
        assert!(!Recipe { rotate: 90, ..Default::default() }.is_unedited());
    }

    #[test]
    fn recipe_json_shape() {
        let v = serde_json::to_value(Recipe::default()).unwrap();
        let expect: Value = serde_json::from_str(
            r#"{"rotate":0,"flipH":false,"flipV":false,"straighten":0.0,"aspect":{"type":"free"},
            "mode":{"type":"crop"},"crop":{"x":0.0,"y":0.0,"w":1.0,"h":1.0},"fill":{"type":"black"},
            "margin":0.0,"brightness":0.0,"contrast":0.0,"saturation":0.0,"warmth":0.0,"exposure":0.0,
            "highlights":0.0,"shadows":0.0,"whites":0.0,"blacks":0.0,"tint":0.0,"vibrance":0.0,"vignette":0.0,
            "curve":{"rgb":[],"r":[],"g":[],"b":[]}}"#,
        )
        .unwrap();
        assert_eq!(v, expect);
        let r = serde_json::to_value(Aspect::Ratio { w: 16, h: 9 }).unwrap();
        assert_eq!(r, serde_json::json!({"type":"ratio","w":16,"h":9}));
    }
}
