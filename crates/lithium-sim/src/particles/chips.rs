//! Chips: what a digging tool breaks (`tools.toml` `broken =
//! "particles"`) is gone from the world; a sample of it is knocked out of
//! the face as small tumbling cubes thrown back toward the tool, with a
//! puff of dust in the broken materials' colours. Nothing lands as voxels.

use glam::Vec3;
use lithium_core::hash::mix64;
use lithium_core::observe::ChipBatch;

use super::{Bit, Kind, Particles, VPM, direction, orientation, tint, unit};

impl Particles {
    pub(super) fn spawn_chips(&mut self, batch: &ChipBatch, salt: u64) {
        let c = self.settings.chips;
        let n = batch.voxels.len();
        if n == 0 {
            return;
        }
        // Back out of the face, toward the tool (up without a direction).
        let back = (-batch.dir.as_vec3()).normalize_or(Vec3::Y);
        let seed = mix64(self.frame ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ batch.step);
        // `per_event` of them (all when fewer), spread evenly over the sample.
        let count = (c.per_event as usize).min(n);
        for i in 0..count {
            let k = i * n / count;
            let (v, m) = batch.voxels[k];
            let h = mix64(seed ^ k as u64);
            let pos = (v - self.anchor).as_vec3() + 0.5;
            let side = direction(h.rotate_left(29));
            let dir =
                (back * (1.0 - c.spread) + side * c.spread + Vec3::Y * 0.35).normalize_or(Vec3::Y);
            let size = c.size_vox[0] + (c.size_vox[1] - c.size_vox[0]) * unit(h, 48);
            self.fresh.push(Bit {
                pos,
                vel: dir * c.speed_m_s * (0.6 + 0.8 * unit(h, 32)) * VPM,
                rot: orientation(h.rotate_left(11)),
                spin: direction(h.rotate_left(17)) * c.spin_rad_s * (0.3 + 0.7 * unit(h, 40)),
                size,
                life: c.life_s,
                resting: false,
                color: tint(self.tables.color[m as usize], h),
                kind: Kind::Chip,
                deposit: 0,
                sift: false,
            });
        }
        let origin = (batch.origin - self.anchor).as_vec3() + 0.5;
        let speed = self.settings.dust.speed_m_s;
        for k in 0..c.dust as u64 {
            let h = mix64(seed ^ 0xC41B ^ (k << 20));
            let m = batch.voxels[(h % n as u64) as usize].1;
            let dir = (back + direction(h) * 0.8).normalize_or(Vec3::Y);
            self.fresh.push(self.dust(
                origin + dir * VPM * 0.1,
                dir * speed * (0.5 + unit(h, 32)) * VPM,
                self.tables.color[m as usize],
                h,
            ));
        }
    }
}
