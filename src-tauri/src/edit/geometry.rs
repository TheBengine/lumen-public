//! Output size and output→source affine for a recipe. Mirrors the TypeScript side;
//! pinned by tests/shared/geometry-vectors.json.

use super::recipe::{Aspect, Mode, Recipe, Rect};

#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    /// [a, b, c, d, e, f]: sx = a·x + b·y + c, sy = d·x + e·y + f.
    pub matrix: [f64; 6],
    /// Constrained crop (Crop mode only).
    pub crop: Option<Rect>,
}

pub fn oriented_size(rotate: u16, w: u32, h: u32) -> (u32, u32) {
    if rotate == 90 || rotate == 270 {
        (h, w)
    } else {
        (w, h)
    }
}

type Affine = [f64; 6];

/// outer ∘ inner (inner applied first).
fn compose(o: Affine, i: Affine) -> Affine {
    [
        o[0] * i[0] + o[1] * i[3],
        o[0] * i[1] + o[1] * i[4],
        o[0] * i[2] + o[1] * i[5] + o[2],
        o[3] * i[0] + o[4] * i[3],
        o[3] * i[1] + o[4] * i[4],
        o[3] * i[2] + o[4] * i[5] + o[5],
    ]
}

fn rot(theta_deg: f64, v: (f64, f64)) -> (f64, f64) {
    let (s, c) = theta_deg.to_radians().sin_cos();
    (c * v.0 + s * v.1, -s * v.0 + c * v.1)
}

pub fn constrain_crop(crop: Rect, wp: f64, hp: f64, straighten_deg: f64) -> Rect {
    let w = crop.w.clamp(0.0, 1.0);
    let h = crop.h.clamp(0.0, 1.0);
    let x = crop.x.clamp(0.0, 1.0 - w);
    let y = crop.y.clamp(0.0, 1.0 - h);
    let c = (wp / 2.0, hp / 2.0);
    let mut rc = ((x + w / 2.0) * wp, (y + h / 2.0) * hp);
    let rot_c = |p: (f64, f64)| {
        let r = rot(straighten_deg, (p.0 - c.0, p.1 - c.1));
        (c.0 + r.0, c.1 + r.1)
    };
    let a = rot_c(rc);
    if a.0 < 0.0 || a.0 > wp || a.1 < 0.0 || a.1 > hp {
        rc = c;
    }
    let a = rot_c(rc);
    let mut s: f64 = 1.0;
    for sx in [-1.0, 1.0] {
        for sy in [-1.0, 1.0] {
            let b = rot(straighten_deg, (sx * w * wp / 2.0, sy * h * hp / 2.0));
            for (av, bv, l) in [(a.0, b.0, wp), (a.1, b.1, hp)] {
                if bv > 0.0 {
                    s = s.min((l - av) / bv);
                } else if bv < 0.0 {
                    s = s.min(-av / bv);
                }
            }
        }
    }
    let s = s.clamp(0.0, 1.0);
    let (nw, nh) = (s * w, s * h);
    Rect { x: rc.0 / wp - nw / 2.0, y: rc.1 / hp - nh / 2.0, w: nw, h: nh }
}

/// A constrained, unstraightened crop moved onto the pixel grid of a `wp`×`hp` image: origin and
/// size rounded to whole pixels (at least one), kept inside the image. Mirrored in geometry.ts.
pub fn snap_crop(k: Rect, wp: u32, hp: u32) -> Rect {
    let (wpf, hpf) = (wp as f64, hp as f64);
    let w = (k.w * wpf).round().clamp(1.0, wpf);
    let h = (k.h * hpf).round().clamp(1.0, hpf);
    let x = (k.x * wpf).round().clamp(0.0, wpf - w);
    let y = (k.y * hpf).round().clamp(0.0, hpf - h);
    Rect { x: x / wpf, y: y / hpf, w: w / wpf, h: h / hpf }
}

pub fn geometry(recipe: &Recipe, w: u32, h: u32) -> Geometry {
    let (wp, hp) = oriented_size(recipe.rotate, w, h);
    let (wpf, hpf) = (wp as f64, hp as f64);
    let theta = recipe.straighten;
    let (sin, cos) = theta.to_radians().sin_cos();
    let c = (wpf / 2.0, hpf / 2.0);

    let (out_w, out_h, tx, ty, crop) = match recipe.mode {
        Mode::Crop => {
            let k = constrain_crop(recipe.crop, wpf, hpf, theta);
            if theta == 0.0 {
                // Unstraightened: snap to whole pixels, so the render copies pixels instead of
                // resampling every one of them by a fraction of a pixel.
                let k = snap_crop(k, wp, hp);
                let (x0, y0) = ((k.x * wpf).round(), (k.y * hpf).round());
                let (ow, oh) = ((k.w * wpf).round() as u32, (k.h * hpf).round() as u32);
                (ow, oh, x0, y0, Some(k))
            } else {
                let ow = ((k.w * wpf).round() as u32).max(1);
                let oh = ((k.h * hpf).round() as u32).max(1);
                (ow, oh, k.x * wpf, k.y * hpf, Some(k))
            }
        }
        Mode::Fit => {
            let bw = wpf * cos.abs() + hpf * sin.abs();
            let bh = wpf * sin.abs() + hpf * cos.abs();
            let m = recipe.margin * bw.max(bh);
            let (iw, ih) = (bw + 2.0 * m, bh + 2.0 * m);
            let a = match recipe.aspect {
                Aspect::Free => iw / ih,
                Aspect::Original => wpf / hpf,
                Aspect::Ratio { w, h } => w as f64 / h as f64,
            };
            let (cw, ch) = if iw / ih >= a { (iw, iw / a) } else { (ih * a, ih) };
            let (ow, oh) = (cw.round().max(1.0) as i64, ch.round().max(1.0) as i64);
            // Whole-pixel offsets (truncating division, as `Math.trunc` in geometry.ts): an odd
            // difference must not put the image half a pixel off the grid.
            let (tx, ty) = ((wp as i64 - ow) / 2, (hp as i64 - oh) / 2);
            (ow as u32, oh as u32, tx as f64, ty as f64, None)
        }
    };

    // output -> q (oriented, pre-straighten) -> p' (oriented) -> source
    let t1: Affine = [1.0, 0.0, tx, 0.0, 1.0, ty];
    let t2: Affine = [
        cos,
        sin,
        c.0 - (cos * c.0 + sin * c.1),
        -sin,
        cos,
        c.1 - (-sin * c.0 + cos * c.1),
    ];
    let mut m = compose(t2, t1);
    if recipe.flip_v {
        m = compose([1.0, 0.0, 0.0, 0.0, -1.0, hpf], m);
    }
    if recipe.flip_h {
        m = compose([-1.0, 0.0, wpf, 0.0, 1.0, 0.0], m);
    }
    let (sw, sh) = (w as f64, h as f64);
    let undo: Option<Affine> = match recipe.rotate {
        90 => Some([0.0, 1.0, 0.0, -1.0, 0.0, sh]),
        180 => Some([-1.0, 0.0, sw, 0.0, -1.0, sh]),
        270 => Some([0.0, -1.0, sw, 1.0, 0.0, 0.0]),
        _ => None,
    };
    if let Some(u) = undo {
        m = compose(u, m);
    }
    Geometry { width: out_w, height: out_h, matrix: m, crop }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../../../tests/shared/geometry-vectors.json");

    fn recipe_of(v: &Value) -> Recipe {
        serde_json::from_value(v.clone()).expect("recipe json")
    }

    #[test]
    fn shared_geometry_vectors() {
        let doc: Value = serde_json::from_str(VECTORS).unwrap();
        for row in doc["geometry"].as_array().unwrap() {
            let name = row["name"].as_str().unwrap();
            let src = row["source"].as_array().unwrap();
            let (w, h) = (src[0].as_u64().unwrap() as u32, src[1].as_u64().unwrap() as u32);
            let g = geometry(&recipe_of(&row["recipe"]), w, h);
            assert_eq!(g.width as u64, row["width"].as_u64().unwrap(), "{name} width");
            assert_eq!(g.height as u64, row["height"].as_u64().unwrap(), "{name} height");
            for (i, e) in row["matrix"].as_array().unwrap().iter().enumerate() {
                let e = e.as_f64().unwrap();
                assert!((g.matrix[i] - e).abs() < 1e-6, "{name} matrix[{i}]: {} vs {e}", g.matrix[i]);
            }
            if let Some(c) = row.get("crop") {
                let k = g.crop.expect("crop expected");
                for (got, key) in [(k.x, "x"), (k.y, "y"), (k.w, "w"), (k.h, "h")] {
                    let e = c[key].as_f64().unwrap();
                    assert!((got - e).abs() < 1e-5, "{name} crop.{key}: {got} vs {e}");
                }
            }
        }
    }

    #[test]
    fn constrain_moves_outside_center_to_middle() {
        let k = constrain_crop(Rect { x: 0.0, y: 0.0, w: 0.1, h: 0.1 }, 4000.0, 3000.0, 30.0);
        assert!((k.x + k.w / 2.0 - 0.5).abs() < 1e-5);
        assert!((k.y + k.h / 2.0 - 0.5).abs() < 1e-5);
    }
}
