//! Tone curves: an RGB (master) curve and one per channel, each a few points joined by a
//! monotone cubic (Fritsch–Carlson), so a curve never overshoots between its points. The output
//! of a channel is `channel(master(v))`. Mirrored by src/editor/curve.ts and pinned by
//! tests/shared/curve-vectors.json.

use serde::{Deserialize, Serialize};

/// (input, output), both 0..1.
pub type Point = [f64; 2];

/// Most points a curve can have.
pub const MAX_POINTS: usize = 16;
/// Entries of the tables `adjust.rs` looks values up in (linear between entries).
pub const TABLE: usize = 1024;

/// Empty means unchanged.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    pub rgb: Vec<Point>,
    pub r: Vec<Point>,
    pub g: Vec<Point>,
    pub b: Vec<Point>,
}

fn identity(c: &[Point]) -> bool {
    c.is_empty() || c == [[0.0, 0.0], [1.0, 1.0]]
}

impl Curves {
    pub fn is_identity(&self) -> bool {
        [&self.rgb, &self.r, &self.g, &self.b].iter().all(|c| identity(c))
    }

    /// Each curve: at most [`MAX_POINTS`] points (none, or at least 2), finite, in 0..1, with
    /// strictly increasing inputs.
    pub fn validate(&self) -> Result<(), String> {
        for (name, c) in [("rgb", &self.rgb), ("r", &self.r), ("g", &self.g), ("b", &self.b)] {
            if c.len() == 1 || c.len() > MAX_POINTS {
                return Err(format!("{name} curve has {} points (0 or 2..={MAX_POINTS})", c.len()));
            }
            if c.iter().flatten().any(|v| !(v.is_finite() && (0.0..=1.0).contains(v))) {
                return Err(format!("{name} curve has a point outside 0..1"));
            }
            if c.windows(2).any(|w| w[1][0] <= w[0][0]) {
                return Err(format!("{name} curve's points are not in increasing order"));
            }
        }
        Ok(())
    }

    /// Per channel R, G, B: `channel(master(i / (n − 1)))` for i in 0..n.
    pub fn tables(&self, n: usize) -> [Vec<f32>; 3] {
        let master = Spline::new(&self.rgb);
        [&self.r, &self.g, &self.b].map(|c| {
            let s = Spline::new(c);
            (0..n).map(|i| s.eval(master.eval(i as f64 / (n - 1) as f64)) as f32).collect()
        })
    }
}

/// `table` (from [`Curves::tables`]) at `v` (clamped to 0..1), linear between entries.
pub fn lookup(table: &[f32], v: f32) -> f32 {
    let pos = v.clamp(0.0, 1.0) * (table.len() - 1) as f32;
    let i = (pos as usize).min(table.len() - 2);
    let t = pos - i as f32;
    table[i] + (table[i + 1] - table[i]) * t
}

/// A monotone cubic through points (an empty one is the identity).
pub struct Spline {
    xs: Vec<f64>,
    ys: Vec<f64>,
    ms: Vec<f64>,
}

impl Spline {
    pub fn new(points: &[Point]) -> Spline {
        let xs: Vec<f64> = points.iter().map(|p| p[0]).collect();
        let ys: Vec<f64> = points.iter().map(|p| p[1]).collect();
        let n = xs.len();
        let mut ms = vec![0.0; n];
        if n >= 2 {
            let d: Vec<f64> = (0..n - 1).map(|k| (ys[k + 1] - ys[k]) / (xs[k + 1] - xs[k])).collect();
            ms[0] = d[0];
            ms[n - 1] = d[n - 2];
            for k in 1..n - 1 {
                ms[k] = if d[k - 1] * d[k] <= 0.0 { 0.0 } else { (d[k - 1] + d[k]) / 2.0 };
            }
            for k in 0..n - 1 {
                if d[k] == 0.0 {
                    ms[k] = 0.0;
                    ms[k + 1] = 0.0;
                } else {
                    let (a, b) = (ms[k] / d[k], ms[k + 1] / d[k]);
                    let s = a * a + b * b;
                    if s > 9.0 {
                        let t = 3.0 / s.sqrt();
                        ms[k] = t * a * d[k];
                        ms[k + 1] = t * b * d[k];
                    }
                }
            }
        }
        Spline { xs, ys, ms }
    }

    pub fn eval(&self, x: f64) -> f64 {
        let n = self.xs.len();
        match n {
            0 => return x,
            1 => return self.ys[0],
            _ => {}
        }
        if x <= self.xs[0] {
            return self.ys[0];
        }
        if x >= self.xs[n - 1] {
            return self.ys[n - 1];
        }
        let mut k = 0;
        while k < n - 2 && x > self.xs[k + 1] {
            k += 1;
        }
        let h = self.xs[k + 1] - self.xs[k];
        let t = (x - self.xs[k]) / h;
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * self.ys[k]
            + (t3 - 2.0 * t2 + t) * h * self.ms[k]
            + (-2.0 * t3 + 3.0 * t2) * self.ys[k + 1]
            + (t3 - t2) * h * self.ms[k + 1];
        y.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../../../tests/shared/curve-vectors.json");

    #[test]
    fn shared_curve_vectors() {
        let doc: Value = serde_json::from_str(VECTORS).unwrap();
        let rows = doc["curves"].as_array().unwrap();
        assert!(rows.len() >= 6);
        for row in rows {
            let points: Vec<Point> = serde_json::from_value(row["points"].clone()).unwrap();
            let s = Spline::new(&points);
            for (x, y) in row["x"].as_array().unwrap().iter().zip(row["y"].as_array().unwrap()) {
                let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
                assert!((s.eval(x) - y).abs() < 1e-6, "{points:?} at {x}: {} vs {y}", s.eval(x));
            }
        }
    }

    #[test]
    fn monotone_between_points_and_identity_when_empty() {
        let s = Spline::new(&[[0.0, 0.0], [0.3, 0.3], [0.31, 0.9], [1.0, 1.0]]);
        let mut last = 0.0;
        for i in 0..=1000 {
            let y = s.eval(i as f64 / 1000.0);
            assert!(y + 1e-12 >= last, "falls at {i}");
            last = y;
        }
        assert_eq!(Spline::new(&[]).eval(0.37), 0.37);
        let c = Curves::default();
        assert!(c.is_identity());
        let t = c.tables(TABLE);
        assert!((lookup(&t[0], 0.5) - 0.5).abs() < 1e-6);
        assert!(Curves { rgb: vec![[0.0, 0.0], [1.0, 1.0]], ..Curves::default() }.is_identity());
    }

    #[test]
    fn channel_follows_master_and_validation() {
        let c = Curves { rgb: vec![[0.0, 0.2], [1.0, 1.0]], r: vec![[0.0, 0.0], [1.0, 0.5]], ..Curves::default() };
        let t = c.tables(TABLE);
        // master(0) = 0.2; red halves it.
        assert!((lookup(&t[0], 0.0) - 0.1).abs() < 1e-6);
        assert!((lookup(&t[1], 0.0) - 0.2).abs() < 1e-6);
        assert!((lookup(&t[2], 1.0) - 1.0).abs() < 1e-6);
        c.validate().unwrap();
        for bad in [
            Curves { rgb: vec![[0.5, 0.5]], ..Curves::default() },
            Curves { r: vec![[0.0, 0.0], [0.0, 1.0]], ..Curves::default() },
            Curves { g: vec![[0.0, 0.0], [1.0, 1.2]], ..Curves::default() },
            Curves { b: (0..17).map(|i| [i as f64 / 16.0, 0.5]).collect(), ..Curves::default() },
            Curves { b: vec![[0.0, f64::NAN], [1.0, 1.0]], ..Curves::default() },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }
}
