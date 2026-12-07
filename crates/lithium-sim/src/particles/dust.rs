//! Dust and steam: hard impacts of debris objects and blasts raise
//! short-lived small cubes of the struck material's colour, and reactions
//! puff steam; each tumbles at a rate hashed from its seed.

use glam::Vec3;
use lithium_core::hash::mix64;
use lithium_core::observe::Impact;

use super::{Bit, Kind, Particles, VPM, direction, orientation, tint, unit};

/// Largest tumble of a dust or steam cube, radians per second.
const TUMBLE_RAD_S: f32 = 4.0;

impl Particles {
    /// Steam rising from a reacting voxel.
    pub(super) fn spawn_puff(&mut self, p: &lithium_core::observe::Puff, salt: u64) {
        let st = self.settings.steam;
        let color = st.color.map(lithium_core::materials::srgb_to_linear);
        let pos = p.position * VPM;
        let seed = mix64(self.frame ^ salt << 32 ^ p.step ^ 0x57EA_u64 << 48);
        for k in 0..st.per_reaction as u64 {
            let h = mix64(seed ^ k);
            let dir = direction(h);
            let vel = Vec3::new(dir.x * 0.3, 1.0, dir.z * 0.3) * st.rise_m_s * VPM;
            self.fresh.push(Bit {
                pos: pos + Vec3::new(dir.x, 0.5 + dir.y.abs(), dir.z) * 0.5,
                vel,
                rot: orientation(h.rotate_left(11)),
                spin: direction(h.rotate_left(17)) * TUMBLE_RAD_S * (0.5 + unit(h, 24)),
                size: st.size_vox,
                life: st.life_s * (0.6 + 0.8 * unit(h, 40)),
                resting: false,
                color: tint(color, h),
                kind: Kind::Steam,
                deposit: 0,
                sift: false,
            });
        }
    }

    pub(super) fn dust(&self, pos: Vec3, vel: Vec3, color: [f32; 3], h: u64) -> Bit {
        let d = &self.settings.dust;
        Bit {
            pos,
            vel,
            rot: orientation(h.rotate_left(11)),
            spin: direction(h.rotate_left(17)) * TUMBLE_RAD_S * (0.5 + unit(h, 24)),
            size: d.size_vox,
            life: d.life_s * (0.6 + 0.8 * unit(h, 40)),
            resting: false,
            color: tint(color, h),
            kind: Kind::Dust,
            deposit: 0,
            sift: false,
        }
    }

    pub(super) fn spawn_impact(&mut self, im: &Impact, salt: u64) {
        let d = &self.settings.dust;
        if im.speed < d.min_impact_m_s {
            return;
        }
        let color = if im.material == 0 {
            d.color.map(lithium_core::materials::srgb_to_linear)
        } else {
            self.tables.color[im.material as usize]
        };
        let pos = (im.position * VPM as f64 - self.anchor.as_dvec3()).as_vec3();
        let seed = mix64(self.frame ^ salt << 32 ^ im.serial);
        for k in 0..d.per_impact as u64 {
            let h = mix64(seed ^ k);
            let dir = direction(h);
            let dir = Vec3::new(dir.x, dir.y.abs(), dir.z);
            self.fresh.push(self.dust(
                pos + dir * 0.5,
                dir * d.speed_m_s * (0.5 + unit(h, 32)) * VPM,
                color,
                h,
            ));
        }
    }
}
