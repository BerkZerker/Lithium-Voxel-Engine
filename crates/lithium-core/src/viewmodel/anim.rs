//! Poses and keyframed animations of the held models
//! (`docs/systems/view-model-math.md` §2-§3).

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// A placement in view space: an offset in metres (x right, y up, z
/// forward) and a rotation in degrees about the model's pivot (x pitch,
/// y yaw, z roll). Poses add: a held model's pose is its hand's rest pose
/// plus every playing animation's sample.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pose {
    /// Offset, metres.
    pub offset: Vec3,
    /// Rotation, degrees: pitch (about x, positive tips the top away
    /// from the viewer), yaw (about y), roll (about z, positive tips the
    /// top to the left).
    pub rotation: Vec3,
}

impl Pose {
    /// No offset, no rotation.
    pub const ZERO: Pose = Pose {
        offset: Vec3::ZERO,
        rotation: Vec3::ZERO,
    };

    /// `self + weight * other`, component by component.
    pub fn add(self, other: Pose, weight: f32) -> Pose {
        Pose {
            offset: self.offset + other.offset * weight,
            rotation: self.rotation + other.rotation * weight,
        }
    }

    /// The rotation as a quaternion: yaw, then pitch, then roll.
    pub fn quat(&self) -> Quat {
        let r = self.rotation * (std::f32::consts::PI / 180.0);
        // View space looks down +z with y up: a positive pitch tips +y
        // towards +z, a positive roll tips +y towards -x.
        Quat::from_euler(EulerRot::YXZ, r.y, r.x, r.z)
    }
}

/// One keyframe: a pose at normalised time `t` (0 to 1) of its
/// animation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    /// Normalised time, 0 to 1.
    pub t: f32,
    /// Offset, metres (default none).
    #[serde(default)]
    pub offset: [f32; 3],
    /// Rotation, degrees (default none).
    #[serde(default)]
    pub rotation: [f32; 3],
}

impl Key {
    /// The key's pose.
    pub fn pose(&self) -> Pose {
        Pose {
            offset: Vec3::from_array(self.offset),
            rotation: Vec3::from_array(self.rotation),
        }
    }
}

/// A named animation: poses over normalised time, played once (an
/// action such as a swing or an equip) or looped (idle, walk).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    /// Lookup name (an item's binding names it).
    pub name: String,
    /// Length, seconds (a walk cycle's is ignored: the walk advances by
    /// distance, `ViewModelSet::stride_m`).
    pub seconds: f32,
    /// Wraps from the last key back to the first (the curve is periodic).
    #[serde(default)]
    pub looping: bool,
    /// Keys in increasing `t`, the first at 0 and the last at 1.
    pub keys: Vec<Key>,
}

impl Animation {
    /// Every value in range (the message names the first that is not).
    pub fn check(&self) -> Result<(), String> {
        let n = &self.name;
        if !(self.seconds.is_finite() && self.seconds > 0.0 && self.seconds <= 60.0) {
            return Err(format!(
                "animation {n:?}: seconds must be in (0, 60], not {}",
                self.seconds
            ));
        }
        if self.keys.len() < 2 {
            return Err(format!("animation {n:?}: needs at least two keys"));
        }
        let first = self.keys.first().map_or(-1.0, |k| k.t);
        let last = self.keys.last().map_or(-1.0, |k| k.t);
        if first != 0.0 || last != 1.0 {
            return Err(format!(
                "animation {n:?}: the first key must be at t = 0 and the last at t = 1"
            ));
        }
        if self.keys.windows(2).any(|w| w[1].t <= w[0].t) {
            return Err(format!("animation {n:?}: keys must be in increasing t"));
        }
        let finite = |v: Vec3, lim: f32| v.is_finite() && v.abs().max_element() <= lim;
        if !self.keys.iter().all(|k| {
            let p = k.pose();
            finite(p.offset, 4.0) && finite(p.rotation, 720.0)
        }) {
            return Err(format!(
                "animation {n:?}: offsets must be within 4 m and rotations within 720 degrees"
            ));
        }
        Ok(())
    }

    /// The pose at normalised time `u`: clamped to 0..1 for an animation
    /// played once, wrapped for a looping one. Between two keys the curve
    /// is a Catmull-Rom spline through the neighbouring keys (the end
    /// keys repeat for one played once; a looping one wraps), so it
    /// passes through every key with a continuous velocity.
    pub fn sample(&self, u: f32) -> Pose {
        let keys = &self.keys;
        let n = keys.len();
        let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
            return Pose::ZERO;
        };
        if n == 1 {
            return first.pose();
        }
        let u = if !u.is_finite() {
            0.0
        } else if self.looping {
            u.rem_euclid(1.0)
        } else {
            u.clamp(0.0, 1.0)
        };
        if u >= 1.0 {
            return last.pose();
        }
        // The segment [i, i + 1] holding u.
        let i = keys
            .partition_point(|k| k.t <= u)
            .saturating_sub(1)
            .min(n - 2);
        let (a, b) = (&keys[i], &keys[i + 1]);
        let s = ((u - a.t) / (b.t - a.t)).clamp(0.0, 1.0);
        // Neighbours: a looping curve's last key is its first again (t 1
        // and t 0 are the same instant), so it skips over it.
        let before = if i > 0 {
            &keys[i - 1]
        } else if self.looping {
            &keys[n - 2]
        } else {
            a
        };
        let after = if i + 2 < n {
            &keys[i + 2]
        } else if self.looping {
            &keys[1]
        } else {
            b
        };
        let [p0, p1, p2, p3] = [before, a, b, after].map(Key::pose);
        Pose {
            offset: catmull_rom(p0.offset, p1.offset, p2.offset, p3.offset, s),
            rotation: catmull_rom(p0.rotation, p1.rotation, p2.rotation, p3.rotation, s),
        }
    }
}

/// The uniform Catmull-Rom spline through `p1` (s = 0) and `p2` (s = 1)
/// with neighbours `p0` and `p3`.
fn catmull_rom(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, s: f32) -> Vec3 {
    let s2 = s * s;
    let s3 = s2 * s;
    0.5 * ((2.0 * p1)
        + (p2 - p0) * s
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * s2
        + (3.0 * p1 - p0 - 3.0 * p2 + p3) * s3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(t: f32, y: f32, pitch: f32) -> Key {
        Key {
            t,
            offset: [0.0, y, 0.0],
            rotation: [pitch, 0.0, 0.0],
        }
    }

    fn anim(looping: bool) -> Animation {
        Animation {
            name: "a".into(),
            seconds: 1.0,
            looping,
            keys: vec![
                key(0.0, 0.0, 0.0),
                key(0.25, 1.0, -30.0),
                key(0.6, -1.0, 60.0),
                key(1.0, 0.0, 0.0),
            ],
        }
    }

    #[test]
    fn samples_pass_through_the_keys() {
        for looping in [false, true] {
            let a = anim(looping);
            a.check().unwrap();
            for k in &a.keys[..3] {
                let (p, want) = (a.sample(k.t), k.pose());
                assert!(
                    (p.offset - want.offset).length() < 1e-5,
                    "{looping} {k:?} {p:?}"
                );
                assert!((p.rotation - want.rotation).length() < 1e-4);
            }
            let end = a.sample(1.0);
            assert!(end.offset.length() < 1e-5 && end.rotation.length() < 1e-4);
        }
    }

    #[test]
    fn once_clamps_and_a_loop_wraps() {
        let once = anim(false);
        assert_eq!(once.sample(-3.0), once.sample(0.0));
        assert_eq!(once.sample(7.0), once.sample(1.0));
        let lp = anim(true);
        for u in [0.1, 0.33, 0.8] {
            let (a, b) = (lp.sample(u), lp.sample(u + 2.0));
            assert!((a.offset - b.offset).length() < 1e-4, "{u}");
        }
        // Continuous across the wrap: just before 1 is near just after 0.
        let (a, b) = (lp.sample(0.999), lp.sample(0.001));
        assert!((a.offset - b.offset).length() < 0.02);
        assert!((a.rotation - b.rotation).length() < 1.0);
        assert_eq!(lp.sample(f32::NAN), lp.sample(0.0));
    }

    #[test]
    fn the_curve_is_smooth_between_keys() {
        let a = anim(false);
        // No jump anywhere: neighbouring samples stay close.
        let mut prev = a.sample(0.0);
        for i in 1..=1000 {
            let p = a.sample(i as f32 / 1000.0);
            assert!((p.offset - prev.offset).length() < 0.03, "{i}");
            assert!((p.rotation - prev.rotation).length() < 1.5, "{i}");
            prev = p;
        }
    }

    #[test]
    fn bad_animations_are_refused() {
        let mut a = anim(false);
        a.keys[1].t = 0.0;
        assert!(a.check().unwrap_err().contains("increasing"));
        let mut a = anim(false);
        a.keys.pop();
        assert!(a.check().unwrap_err().contains("t = 1"));
        let mut a = anim(false);
        a.seconds = 0.0;
        assert!(a.check().unwrap_err().contains("seconds"));
        let mut a = anim(false);
        a.keys[1].offset[0] = f32::INFINITY;
        assert!(a.check().is_err());
        let mut a = anim(false);
        a.keys.truncate(1);
        assert!(a.check().unwrap_err().contains("two keys"));
    }

    #[test]
    fn poses_add_and_turn() {
        let p = Pose {
            offset: Vec3::X,
            rotation: Vec3::new(90.0, 0.0, 0.0),
        };
        let q = Pose::ZERO.add(p, 0.5);
        assert_eq!(q.offset, Vec3::new(0.5, 0.0, 0.0));
        assert_eq!(q.rotation.x, 45.0);
        // A positive pitch tips the model's up axis away (+z).
        let up = p.quat() * Vec3::Y;
        assert!((up - Vec3::Z).length() < 1e-5, "{up}");
        // A positive roll tips it to the left (-x).
        let roll = Pose {
            rotation: Vec3::new(0.0, 0.0, 90.0),
            ..Pose::ZERO
        };
        let up = roll.quat() * Vec3::Y;
        assert!((up + Vec3::X).length() < 1e-5, "{up}");
    }
}
