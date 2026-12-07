//! Remnants: the voxels a destroy event or a burn-out settle removed
//! because nothing held them fall as spinning cubes, thrown out of a
//! blast's crater.

use glam::{Quat, Vec3};
use lithium_core::destruct::TOOL_ONE;
use lithium_core::hash::mix64;
use lithium_core::observe::RemnantBatch;

use super::{Bit, Kind, Particles, VPM, direction, tint, unit};

impl Particles {
    pub(super) fn spawn_remnants(&mut self, batch: &RemnantBatch, salt: u64) {
        let r = &self.settings.remnants;
        let n = batch.voxels.len();
        if n == 0 {
            return;
        }
        let stride = n.div_ceil(r.max_per_event.max(1) as usize);
        let gamma = batch.throw as f32 / TOOL_ONE as f32;
        let force = batch.force as f32 / 1024.0;
        let speed = (r.throw_m_s * gamma * force).min(r.max_throw_m_s);
        let seed = mix64(self.frame ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ batch.step);
        let origin = (batch.origin - self.anchor).as_vec3() + 0.5;
        for (k, &(v, m)) in batch.voxels.iter().enumerate().step_by(stride) {
            let h = mix64(seed ^ k as u64);
            let pos = (v - self.anchor).as_vec3() + 0.5;
            let vel = if speed > 0.0 {
                // An ejecta cone out of the crater's mouth (debris.rs).
                let out = (pos - origin).normalize_or(Vec3::Y);
                let j = direction(h) * 0.3;
                let dir = Vec3::new(out.x * 0.5 + j.x, out.y.max(0.0) + 1.0, out.z * 0.5 + j.z)
                    .normalize_or(Vec3::Y);
                dir * speed * (0.5 + unit(h, 32)) * VPM
            } else {
                Vec3::new(unit(h, 0) - 0.5, 0.0, unit(h, 16) - 0.5) * 0.4 * VPM
            };
            let spin_scale = if speed > 0.0 { 1.0 } else { 0.3 };
            self.fresh.push(Bit {
                pos,
                vel,
                rot: Quat::IDENTITY,
                spin: direction(h.rotate_left(17)) * r.spin_rad_s * spin_scale * unit(h, 40),
                size: 1.0,
                life: r.life_s,
                resting: false,
                color: tint(self.tables.color[m as usize], h),
                kind: Kind::Remnant,
                deposit: self.tables.deposit[m as usize],
                sift: false,
            });
        }
        if speed > 0.0 {
            let d = &self.settings.dust;
            for k in 0..d.per_blast as u64 {
                let h = mix64(seed ^ 0xD057 ^ (k << 20));
                let m = batch.voxels[(h % n as u64) as usize].1;
                let dir = direction(h);
                let dir = Vec3::new(dir.x, dir.y.abs() + 0.3, dir.z).normalize_or(Vec3::Y);
                self.fresh.push(self.dust(
                    origin + dir * VPM * unit(h, 48),
                    dir * d.speed_m_s * 2.0 * (0.5 + unit(h, 32)) * VPM,
                    self.tables.color[m as usize],
                    h,
                ));
            }
        }
    }
}
