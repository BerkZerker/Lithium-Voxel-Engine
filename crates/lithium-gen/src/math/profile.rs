//! Profile splines: a content table of control points that maps a slow
//! field to a value (erosion to a mountain factor, a crater's radius to
//! its height), instead of fixed smoothsteps in code.
//!
//! The curve is a monotone piecewise cubic (Fritsch-Carlson): it passes
//! through every point, never overshoots between two of them (a run of
//! equal values stays flat, a rising run never dips), and is flat beyond
//! the first and last point. IEEE `+ - * /` only.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Most control points a profile holds.
pub const MAX_POINTS: usize = 12;

/// A profile's control points as content writes them: `[[x, y], ...]`
/// integers (the owner names the units), `x` strictly increasing. Empty:
/// no profile (the owner's neutral value). A fixed array, so the
/// configs that hold one stay `Copy` and hash exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ProfilePoints {
    points: [[i32; 2]; MAX_POINTS],
    len: u8,
}

impl ProfilePoints {
    /// No points.
    pub const NONE: Self = Self {
        points: [[0; 2]; MAX_POINTS],
        len: 0,
    };

    /// The profile of `points` (at most [`MAX_POINTS`]; `x` increasing).
    pub const fn new(points: &[[i32; 2]]) -> Self {
        let mut out = Self::NONE;
        let mut i = 0;
        while i < points.len() && i < MAX_POINTS {
            out.points[i] = points[i];
            i += 1;
        }
        out.len = i as u8;
        out
    }

    /// The points in use.
    pub fn points(&self) -> &[[i32; 2]] {
        &self.points[..self.len as usize]
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Why the points cannot make a profile, if they cannot.
    pub fn check(&self) -> Result<(), String> {
        if self.points().windows(2).any(|w| w[1][0] <= w[0][0]) {
            return Err(format!(
                "profile x values must increase: {:?}",
                self.points()
            ));
        }
        Ok(())
    }
}

impl Serialize for ProfilePoints {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.points().serialize(s)
    }
}

impl<'de> Deserialize<'de> for ProfilePoints {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Vec::<[i32; 2]>::deserialize(d)?;
        if v.len() > MAX_POINTS {
            return Err(serde::de::Error::custom(format!(
                "a profile holds at most {MAX_POINTS} points, not {}",
                v.len()
            )));
        }
        Ok(Self::new(&v))
    }
}

/// A resolved profile: points scaled to the owner's units and the
/// monotone tangents.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Profile {
    x: [f32; MAX_POINTS],
    y: [f32; MAX_POINTS],
    m: [f32; MAX_POINTS],
    len: usize,
    /// The value without points.
    neutral: f32,
}

impl Profile {
    /// `p` with `x` scaled by `sx` and `y` by `sy`; `neutral` everywhere
    /// when it has no points.
    pub fn of(p: &ProfilePoints, sx: f32, sy: f32, neutral: f32) -> Self {
        let mut out = Self {
            x: [0.0; MAX_POINTS],
            y: [0.0; MAX_POINTS],
            m: [0.0; MAX_POINTS],
            len: p.points().len(),
            neutral,
        };
        for (i, &[x, y]) in p.points().iter().enumerate() {
            out.x[i] = x as f32 * sx;
            out.y[i] = y as f32 * sy;
        }
        let n = out.len;
        if n < 2 {
            return out;
        }
        // Secants, then Fritsch-Carlson tangents: zero at a local
        // extremum or a flat run, limited so no segment overshoots.
        let mut d = [0.0f32; MAX_POINTS];
        for (i, di) in d.iter_mut().enumerate().take(n - 1) {
            *di = (out.y[i + 1] - out.y[i]) / (out.x[i + 1] - out.x[i]);
        }
        out.m[0] = d[0];
        out.m[n - 1] = d[n - 2];
        for i in 1..n - 1 {
            out.m[i] = if d[i - 1] * d[i] <= 0.0 {
                0.0
            } else {
                0.5 * (d[i - 1] + d[i])
            };
        }
        for (i, &di) in d[..n - 1].iter().enumerate() {
            if di == 0.0 {
                out.m[i] = 0.0;
                out.m[i + 1] = 0.0;
                continue;
            }
            let (a, b) = (out.m[i] / di, out.m[i + 1] / di);
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                out.m[i] = t * a * di;
                out.m[i + 1] = t * b * di;
            }
        }
        out
    }

    /// Whether it has points.
    pub fn is_some(&self) -> bool {
        self.len > 0
    }

    /// The value at `x`: the first point's value before it, the last's
    /// after it.
    pub fn at(&self, x: f32) -> f32 {
        let n = self.len;
        if n == 0 {
            return self.neutral;
        }
        if x <= self.x[0] {
            return self.y[0];
        }
        if x >= self.x[n - 1] {
            return self.y[n - 1];
        }
        let mut i = 0;
        while x > self.x[i + 1] {
            i += 1;
        }
        let h = self.x[i + 1] - self.x[i];
        let t = (x - self.x[i]) / h;
        let (t2, t3) = (t * t, t * t * t);
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        h00 * self.y[i] + h10 * h * self.m[i] + h01 * self.y[i + 1] + h11 * h * self.m[i + 1]
    }

    /// The largest value it takes (the neutral value without points).
    pub fn max(&self) -> f32 {
        // Monotone segments: the extremes are at the points.
        self.y[..self.len].iter().copied().fold(
            if self.len == 0 {
                self.neutral
            } else {
                f32::NEG_INFINITY
            },
            f32::max,
        )
    }

    /// The smallest value it takes.
    pub fn min(&self) -> f32 {
        self.y[..self.len].iter().copied().fold(
            if self.len == 0 {
                self.neutral
            } else {
                f32::INFINITY
            },
            f32::min,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_through_its_points_and_never_overshoots() {
        let p = ProfilePoints::new(&[[0, 0], [100, 1000], [200, 1000], [300, -500], [400, 0]]);
        let f = Profile::of(&p, 0.01, 0.001, 7.0);
        for &[x, y] in p.points() {
            assert!((f.at(x as f32 * 0.01) - y as f32 * 0.001).abs() < 1e-5);
        }
        // Flat run stays flat, the falling run stays within its ends.
        for i in 0..=100 {
            let x = 1.0 + i as f32 * 0.01;
            assert!((f.at(x) - 1.0).abs() < 1e-5, "flat at {x}: {}", f.at(x));
            let x = 2.0 + i as f32 * 0.01;
            let v = f.at(x);
            assert!((-0.5 - 1e-5..=1.0 + 1e-5).contains(&v), "{x}: {v}");
        }
        assert_eq!(f.at(-5.0), 0.0);
        assert_eq!(f.at(9.0), 0.0);
        assert_eq!((f.min(), f.max()), (-0.5, 1.0));
        let none = Profile::of(&ProfilePoints::NONE, 1.0, 1.0, 7.0);
        assert_eq!(none.at(3.0), 7.0);
        assert!(!none.is_some());
    }

    #[test]
    fn rising_points_give_a_rising_curve() {
        let p = ProfilePoints::new(&[[-1000, 200], [-200, 300], [0, 1000], [1000, 1800]]);
        let f = Profile::of(&p, 0.001, 0.001, 1.0);
        let mut last = f32::NEG_INFINITY;
        for i in 0..=400 {
            let v = f.at(-1.0 + i as f32 * 0.005);
            assert!(v >= last - 1e-6, "dips at {i}");
            last = v;
        }
    }

    #[test]
    fn serde_round_trips_and_refuses_bad_points() {
        #[derive(Serialize, Deserialize)]
        struct T {
            p: ProfilePoints,
        }
        let t: T = toml::from_str("p = [[0, 5], [10, 7]]").expect("parses");
        assert_eq!(t.p.points(), &[[0, 5], [10, 7]]);
        assert!(t.p.check().is_ok());
        assert!(
            toml::to_string(&t)
                .expect("writes")
                .contains("[[0, 5], [10, 7]]")
        );
        let bad = ProfilePoints::new(&[[0, 1], [0, 2]]);
        assert!(bad.check().is_err());
        let many = format!("p = [{}]", vec!["[1, 1]"; 13].join(", "));
        assert!(toml::from_str::<T>(&many).is_err());
    }
}
