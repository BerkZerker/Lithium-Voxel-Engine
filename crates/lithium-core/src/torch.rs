//! Torches (`docs/systems/lighting.md` "Torches"): the voxel model a
//! placed torch is made, and the settings of the hand-held light, from
//! `tools.toml` `[torch]`.
//!
//! A placed torch is world voxels: a wooden stick and an emissive head, an
//! orange skin round a yellow-white core (`torch_wood`, `torch_flame`,
//! `torch_flame_core` in the default pack), written as box edits
//! through the command path (one undo step; saved, recorded and replayed
//! like any brush). [`torch_boxes`] gives the boxes for a hit: standing
//! on a floor, or angled outward when mounted on a wall. The head is
//! emissive, so the ReSTIR DI light list picks it
//! up; it is neither fuel nor an ember, so fire never spreads from it,
//! and water flows around it. The hand-held light is presentation only:
//! the renderer's transient emitter, never world state.

use glam::IVec3;
use serde::{Deserialize, Serialize};

/// `tools.toml` `[torch]`: what a torch is made of and how the held
/// light sits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TorchSettings {
    /// Material of the stick (by name).
    pub stick: String,
    /// Material of the glowing head's skin (by name; emissive).
    pub flame: String,
    /// Material of the head's hot core, its centre and the middle of each
    /// face (by name; emissive).
    pub flame_core: String,
    /// Stick width, voxels (square section).
    pub stick_width: u32,
    /// Stick height, voxels.
    pub stick_height: u32,
    /// Edge of the cubic head, voxels.
    pub flame_size: u32,
    /// How far a wall torch's top leans out of the wall, voxels.
    pub wall_lean: u32,
    /// Edge of the held light's glowing cube, metres.
    pub held_size_m: f32,
    /// How far the held light reaches, metres (beyond it the renderer
    /// spends nothing on it).
    pub held_range_m: f32,
    /// Where the held light sits relative to the camera, metres: right,
    /// up, forward.
    pub held_offset_m: [f32; 3],
    /// Amplitude of the flames' flicker (0: steady; presentation).
    pub flicker: f32,
    /// How fast the flicker wavers: about this many swings a second
    /// (per torch; presentation).
    pub flicker_speed: f32,
    /// How far past its voxels the head's light comes from, level 0
    /// voxels (the flame's tongues: the head lights the scene as a glow
    /// larger than the stick, so the stick's shadow is soft;
    /// presentation).
    pub flame_glow: f32,
}

impl Default for TorchSettings {
    fn default() -> Self {
        Self {
            stick: "torch_wood".into(),
            flame: "torch_flame".into(),
            flame_core: "torch_flame_core".into(),
            stick_width: 2,
            stick_height: 10,
            flame_size: 3,
            wall_lean: 3,
            held_size_m: 0.25,
            held_range_m: 16.0,
            held_offset_m: [0.3, -0.25, 0.45],
            flicker: 0.4,
            flicker_speed: 0.8,
            flame_glow: 1.5,
        }
    }
}

impl TorchSettings {
    /// Every value in range (the message names the first that is not).
    pub fn check(&self) -> Result<(), String> {
        let int = |name: &str, v: u32, lo: u32, hi: u32| {
            if (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(format!("torch.{name} must be in {lo}..={hi}, not {v}"))
            }
        };
        int("stick_width", self.stick_width, 1, 16)?;
        int("stick_height", self.stick_height, 1, 64)?;
        int("flame_size", self.flame_size, 1, 16)?;
        int("wall_lean", self.wall_lean, 0, 32)?;
        if !(self.held_size_m.is_finite() && (0.01..=4.0).contains(&self.held_size_m)) {
            return Err(format!(
                "torch.held_size_m must be in 0.01..=4, not {}",
                self.held_size_m
            ));
        }
        if !(self.held_range_m.is_finite() && (1.0..=256.0).contains(&self.held_range_m)) {
            return Err(format!(
                "torch.held_range_m must be in 1..=256, not {}",
                self.held_range_m
            ));
        }
        if !self
            .held_offset_m
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 4.0)
        {
            return Err("torch.held_offset_m must be within 4 m of the camera".into());
        }
        if !(self.flame_glow.is_finite() && (0.0..=8.0).contains(&self.flame_glow)) {
            return Err(format!(
                "torch.flame_glow must be in 0..=8, not {}",
                self.flame_glow
            ));
        }
        if !(self.flicker.is_finite() && (0.0..=1.0).contains(&self.flicker)) {
            return Err(format!(
                "torch.flicker must be in 0..=1, not {}",
                self.flicker
            ));
        }
        if !(self.flicker_speed.is_finite() && (0.0..=8.0).contains(&self.flicker_speed)) {
            return Err(format!(
                "torch.flicker_speed must be in 0..=8, not {}",
                self.flicker_speed
            ));
        }
        Ok(())
    }
}

/// Which part of a torch a box is (and so its material).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorchPart {
    /// The wooden stick ([`TorchSettings::stick`]).
    Stick,
    /// The glowing head ([`TorchSettings::flame`]).
    Flame,
    /// The head's hot core ([`TorchSettings::flame_core`]), written over
    /// the head.
    Core,
}

/// One box of a torch: level 0 voxels `min..max` (exclusive) of one part.
/// Later boxes overwrite earlier ones (the core lies inside the head).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TorchBox {
    /// Min voxel.
    pub min: IVec3,
    /// Max voxel, exclusive.
    pub max: IVec3,
    /// The part, which names the material.
    pub part: TorchPart,
}

impl TorchBox {
    /// Whether the box glows (the head or its core).
    pub fn glows(&self) -> bool {
        self.part != TorchPart::Stick
    }
}

/// The core boxes of a cubic head of edge `f` at `min`: the voxels on at
/// most one of the head's faces (its centre and the middle of each face),
/// as three bars through the centre; none for a head under three voxels.
fn core_boxes(min: IVec3, f: i32) -> Vec<TorchBox> {
    if f < 3 {
        return Vec::new();
    }
    (0..3)
        .map(|axis| {
            let mut lo = min + IVec3::ONE;
            let mut hi = min + IVec3::splat(f - 1);
            lo[axis] = min[axis];
            hi[axis] = min[axis] + f;
            TorchBox {
                min: lo,
                max: hi,
                part: TorchPart::Core,
            }
        })
        .collect()
}

/// The boxes of a torch placed at solid voxel `hit` on its face with
/// outward unit normal `normal` (a level 0 voxel and an axis): on a floor
/// (`+Y`) a stick standing on the voxel above `hit` with the head on top;
/// on a wall (`±X`, `±Z`) a stick starting in the air next to the wall,
/// half its height below the hit, its top leaning out by about
/// `wall_lean` voxels, the head on top. `None` on a ceiling (`-Y`) or for a
/// normal that is not an axis. Sticks come first, then the head, then its
/// core (three bars inside the head).
pub fn torch_boxes(s: &TorchSettings, hit: IVec3, normal: IVec3) -> Option<Vec<TorchBox>> {
    let w = s.stick_width.max(1) as i32;
    let h = s.stick_height.max(1) as i32;
    let f = s.flame_size.max(1) as i32;
    // The head is centred on the stick (rounded towards the low side).
    let head = (w - f).div_euclid(2);
    if normal == IVec3::Y {
        let base = hit + IVec3::Y;
        let stick = TorchBox {
            min: base,
            max: base + IVec3::new(w, h, w),
            part: TorchPart::Stick,
        };
        let top = base + IVec3::new(head, h, head);
        let flame = TorchBox {
            min: top,
            max: top + IVec3::splat(f),
            part: TorchPart::Flame,
        };
        let mut boxes = vec![stick, flame];
        boxes.extend(core_boxes(top, f));
        return Some(boxes);
    }
    let horizontal = normal.y == 0 && normal.abs().element_sum() == 1;
    if !horizontal {
        return None;
    }
    // Out of the wall along axis `a` (sign `sgn`), across it along `b`.
    let (a, sgn) = if normal.x != 0 {
        (0, normal.x)
    } else {
        (2, normal.z)
    };
    let b = 2 - a;
    let lean = s.wall_lean as i32;
    let y0 = hit.y - h / 2;
    // A box `out..out + n` voxels out of the wall (the first air voxel is
    // out 0), `across..across + m` along the wall from the hit, `y..y +
    // dy` up from y0.
    let cuboid = |out: i32, n: i32, across: i32, m: i32, y: i32, dy: i32, part: TorchPart| {
        let near = hit[a] + sgn * (1 + out);
        let far = hit[a] + sgn * (out + n);
        let mut min = IVec3::new(0, y0 + y, 0);
        let mut max = IVec3::new(0, y0 + y + dy, 0);
        min[a] = near.min(far);
        max[a] = near.max(far) + 1;
        min[b] = hit[b] + across;
        max[b] = hit[b] + across + m;
        TorchBox { min, max, part }
    };
    let mut boxes = Vec::new();
    // Segments two voxels tall, each leaning further out.
    let (mut y, mut out) = (0, 0);
    while y < h {
        let dy = 2.min(h - y);
        out = (y * lean) / h;
        boxes.push(cuboid(out, w, 0, w, y, dy, TorchPart::Stick));
        y += dy;
    }
    // The head on the top segment, centred on it.
    let flame = cuboid(out + head, f, head, f, h, f, TorchPart::Flame);
    boxes.push(flame);
    boxes.extend(core_boxes(flame.min, f));
    Some(boxes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(b: &TorchBox) -> i32 {
        let d = b.max - b.min;
        assert!(d.min_element() > 0, "{b:?}");
        d.x * d.y * d.z
    }

    /// The core boxes are the head's voxels on at most one of its faces:
    /// its centre and the middle of each face (seven of a 3x3x3 head).
    fn assert_core(head: &TorchBox, core: &[TorchBox]) {
        assert_eq!(core.len(), 3);
        assert!(core.iter().all(|c| c.part == TorchPart::Core));
        let mut n = 0;
        for z in head.min.z..head.max.z {
            for y in head.min.y..head.max.y {
                for x in head.min.x..head.max.x {
                    let v = IVec3::new(x, y, z);
                    let on_faces = (0..3)
                        .filter(|&a| v[a] == head.min[a] || v[a] == head.max[a] - 1)
                        .count();
                    let in_core = core
                        .iter()
                        .any(|c| v.cmpge(c.min).all() && v.cmplt(c.max).all());
                    assert_eq!(in_core, on_faces <= 1, "{v}");
                    n += usize::from(in_core);
                }
            }
        }
        assert_eq!(n, 7);
    }

    #[test]
    fn a_floor_torch_stands_on_the_hit() {
        let s = TorchSettings::default();
        let b = torch_boxes(&s, IVec3::new(5, 10, -3), IVec3::Y).unwrap();
        assert_eq!(b.len(), 5);
        assert_eq!(b[0].min, IVec3::new(5, 11, -3));
        assert_eq!(b[0].max, IVec3::new(7, 21, -1));
        assert_eq!(volume(&b[0]), 40);
        assert!(b[1].part == TorchPart::Flame && volume(&b[1]) == 27);
        assert_eq!(b[1].min.y, 21);
        assert_core(&b[1], &b[2..]);
        // The head covers the stick's top from above.
        assert!(b[1].min.x <= b[0].min.x && b[1].max.x >= b[0].max.x);
    }

    #[test]
    fn a_wall_torch_touches_the_wall_and_leans_out() {
        let s = TorchSettings::default();
        for n in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
            let hit = IVec3::new(0, 20, 0);
            let b = torch_boxes(&s, hit, n).unwrap();
            assert_eq!(b.len(), 9, "{n}");
            assert!(b.iter().all(|b| volume(b) > 0));
            let stick: i32 = b.iter().filter(|b| !b.glows()).map(volume).sum();
            assert_eq!(stick, 40, "{n}");
            // Distance out of the wall of a box's near face.
            let out = |b: &TorchBox| {
                let near = if n.element_sum() > 0 {
                    b.min
                } else {
                    b.max - IVec3::ONE
                };
                (near - hit).dot(n)
            };
            // The foot touches the wall (the first air voxel), every
            // segment no closer than the one below, the top leaning out.
            assert_eq!(out(&b[0]), 1, "{n}");
            assert!(b[..5].windows(2).all(|p| out(&p[1]) >= out(&p[0])), "{n}");
            assert_eq!(out(&b[4]) - out(&b[0]), 2, "{n}");
            assert!(b[5].part == TorchPart::Flame && volume(&b[5]) == 27);
            assert_core(&b[5], &b[6..]);
            // The head sits on the top segment, one voxel wider each side.
            assert_eq!(out(&b[5]), out(&b[4]) - 1, "{n}");
            // Half the stick below the hit, the head above it.
            assert_eq!(b[0].min.y, 15);
            assert_eq!(b[5].min.y, 25);
            // No voxel inside the wall.
            for bx in &b {
                assert!(out(bx) >= 1, "{n} {bx:?}");
            }
        }
    }

    #[test]
    fn ceilings_and_odd_normals_are_refused() {
        let s = TorchSettings::default();
        assert!(torch_boxes(&s, IVec3::ZERO, IVec3::NEG_Y).is_none());
        assert!(torch_boxes(&s, IVec3::ZERO, IVec3::new(1, 0, 1)).is_none());
        assert!(TorchSettings::default().check().is_ok());
        let bad = TorchSettings {
            flame_size: 0,
            ..TorchSettings::default()
        };
        assert!(bad.check().is_err());
    }
}
