//! Leaves: plates shed in wind from leaves with air below them around the
//! camera, shaken loose over a tool's hit on tree wood, and the foliage no
//! wood holds falling where it hung.

use glam::{DVec3, IVec3, Vec3};
use lithium_core::World;
use lithium_core::hash::mix64;
use lithium_core::observe::ChipBatch;
use lithium_core::wind::WindSampler;

use super::{Bit, Kind, MAX_PROBES, Particles, VPM, direction, orientation, tint, unit};

impl Particles {
    /// Leaves from detached foliage: every voxel (or the pack's
    /// [`LeafSettings::detached_share`]) a plate where it hung, falling and
    /// turning like a shed leaf, through the foliage still hanging, and
    /// landing like one (it lies [`LeafSettings::rest_s`], then goes).
    pub(super) fn spawn_fallen(&mut self, voxels: &[(IVec3, u8)]) {
        let l = &self.settings.leaves;
        for &(v, m) in voxels {
            let k = (v.x as u32 as u64) ^ ((v.y as u32 as u64) << 21) ^ ((v.z as u32 as u64) << 42);
            let h = mix64(k ^ self.frame.wrapping_mul(0x5851_F42D_4C95_7F2D));
            if unit(h, 48) >= l.detached_share {
                continue;
            }
            let size = l.size_vox[0] + (l.size_vox[1] - l.size_vox[0]) * unit(h, 0);
            let pos = (v - self.anchor).as_vec3() + 0.5;
            let side = Vec3::new(unit(h, 16) - 0.5, 0.0, unit(h, 32) - 0.5) * 0.3;
            self.fresh.push(Bit {
                pos,
                vel: (side - Vec3::Y * l.fall_m_s * (0.5 + 0.5 * unit(h, 40))) * VPM,
                rot: orientation(h),
                spin: direction(h.rotate_left(23)) * l.flutter_rad_s * (0.5 + unit(h, 24)),
                size,
                life: l.life_s,
                resting: false,
                color: tint(self.tables.color[m as usize], h),
                kind: Kind::Leaf,
                deposit: 0,
                sift: true,
            });
        }
    }

    /// Leaves shaken loose when a tool strikes tree wood:
    /// [`LeafSettings::shake_columns`] columns from points within
    /// `shake_radius_m` of the hit, each walked up `shake_up_m` to the
    /// first leaf over air, drop a plate from under it. The world keeps
    /// its leaves.
    pub(super) fn shake_loose(&mut self, world: &World, batch: &ChipBatch, salt: u64) {
        let l = &self.settings.leaves;
        if l.shake_columns == 0 || !self.tables.wood[batch.struck as usize] {
            return;
        }
        let seed = mix64(self.frame ^ salt.wrapping_mul(0xD6E8_FEB8_6659_FD93) ^ batch.step);
        let (r, up) = (l.shake_radius_m * VPM, (l.shake_up_m * VPM) as i32);
        for i in 0..l.shake_columns as u64 {
            let h = mix64(seed ^ i);
            let x = ((unit(h, 0) * 2.0 - 1.0) * r) as i32;
            let z = ((unit(h, 16) * 2.0 - 1.0) * r) as i32;
            let foot = batch.origin + IVec3::new(x, 0, z);
            let Some(v) = (1..=up).map(|y| foot + IVec3::Y * y).find(|&v| {
                self.tables.leafy[world.get_voxel(0, v) as usize]
                    && world.get_voxel(0, v - IVec3::Y) == 0
            }) else {
                continue;
            };
            let m = world.get_voxel(0, v);
            let size = l.size_vox[0] + (l.size_vox[1] - l.size_vox[0]) * unit(h, 32);
            let side = Vec3::new(unit(h, 40) - 0.5, 0.0, unit(h, 48) - 0.5) * 0.3;
            self.fresh.push(Bit {
                pos: (v - self.anchor).as_vec3() + Vec3::new(0.5, -0.5, 0.5),
                vel: (side - Vec3::Y * l.fall_m_s) * VPM,
                rot: orientation(h.rotate_left(13)),
                spin: direction(h.rotate_left(23)) * l.flutter_rad_s * (0.5 + unit(h, 24)),
                size,
                life: l.life_s,
                resting: false,
                color: tint(self.tables.color[m as usize], h),
                kind: Kind::Leaf,
                deposit: 0,
                sift: false,
            });
        }
    }

    pub(super) fn shed_leaves(
        &mut self,
        world: &World,
        wind: &WindSampler<'_>,
        camera: DVec3,
        dt: f32,
    ) {
        let l = &self.settings.leaves;
        let w = wind.sample(camera);
        let speed = w.length();
        let live = self.bits.iter().filter(|b| b.kind == Kind::Leaf).count() as u32;
        if speed < l.min_wind_m_s || live >= l.max || dt <= 0.0 {
            self.carry = 0.0;
            return;
        }
        self.carry += l.probes_per_s * (speed / l.reference_wind_m_s).min(3.0) * dt;
        let probes = (self.carry.floor() as u32).min(MAX_PROBES);
        self.carry -= self.carry.floor();
        let cam = (camera * VPM as f64 - self.anchor.as_dvec3()).as_vec3();
        let (r, lo, span) = (l.radius_m, -l.below_m, l.below_m + l.above_m);
        let mut room = l.max - live;
        for i in 0..probes as u64 {
            if room == 0 {
                break;
            }
            let h = mix64(self.frame.wrapping_mul(0xA24B_AED4_963E_E407) ^ i);
            let off = Vec3::new(
                (unit(h, 0) * 2.0 - 1.0) * r,
                lo + unit(h, 16) * span,
                (unit(h, 32) * 2.0 - 1.0) * r,
            );
            let v = (cam + off * VPM).floor().as_ivec3() + self.anchor;
            let m = world.get_voxel(0, v);
            if !self.tables.leafy[m as usize] || world.get_voxel(0, v - IVec3::Y) != 0 {
                continue;
            }
            let h2 = mix64(h);
            let size = l.size_vox[0] + (l.size_vox[1] - l.size_vox[0]) * unit(h2, 0);
            let pos = (v - self.anchor).as_vec3() + Vec3::new(0.5, -0.5, 0.5);
            let wv = wind.sample((pos.as_dvec3() + self.anchor.as_dvec3()) / VPM as f64);
            self.fresh.push(Bit {
                pos,
                vel: Vec3::new(wv.x * l.drift, -l.fall_m_s, wv.z * l.drift) * VPM,
                rot: orientation(h2),
                spin: direction(h2.rotate_left(23)) * l.flutter_rad_s * (0.5 + unit(h2, 16)),
                size,
                life: l.life_s,
                resting: false,
                color: tint(self.tables.color[m as usize], h2),
                kind: Kind::Leaf,
                deposit: 0,
                sift: false,
            });
            room -= 1;
        }
    }
}
