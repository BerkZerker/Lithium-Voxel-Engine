//! From the water's presentation events to the frame's spawn groups: how
//! many drops each event throws and where (the CPU half of `spawn`).

use glam::{IVec3, Vec3};
use lithium_core::particle::{SprayEvent, SprayKind};

use super::WaterSprayLook;

/// The [`super::LIVES`] class of spawn kind `kind` (WGSL `KIND_*`).
pub(super) fn life_class(kind: u32) -> usize {
    match kind {
        0 => 0,
        3 => 1,
        _ => 2,
    }
}

/// Spawn group kinds (WGSL `KIND_*`).
fn kind_code(k: SprayKind) -> u32 {
    match k {
        SprayKind::Arc => 0,
        SprayKind::Landing => 1,
        SprayKind::Impact => 2,
        SprayKind::Fast => 3,
        SprayKind::Ripple => 4,
    }
}

/// One spawn group: an event's share of the frame's drops. WGSL twin:
/// `SpawnGroup` in `water_spray.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SpawnGroup {
    /// Voxels from the anchor (an arc's exit, else the centre).
    pub pos: [f32; 3],
    /// Index of its first drop among the frame's spawns.
    pub first: u32,
    /// Voxels a water second.
    pub vel: [f32; 3],
    /// Drops.
    pub count: u32,
    /// `KIND_*`.
    pub kind: u32,
    /// Voxels across.
    pub width: f32,
    /// An arc's water: from this many water seconds after its exit...
    pub start: f32,
    /// ...to this many.
    pub end: f32,
    /// Strength 0..1 (how far a landing or impact throws).
    pub strength: f32,
    /// Padding.
    pub _pad: [u32; 3],
}

const _: () = assert!(std::mem::size_of::<SpawnGroup>() == 64);

/// Drops event `e` throws this frame (fractional), `dt_w` water seconds.
pub(super) fn share(e: &SprayEvent, fresh: bool, dt_w: f32, look: &WaterSprayLook) -> f32 {
    match e.kind {
        SprayKind::Arc => {
            let full = (e.amount / e.width.max(1.0) / look.arc_full_flux.max(1e-3))
                .clamp(0.0, 1.0)
                .sqrt();
            look.arc_rate * e.width * (e.end - e.start).max(0.0) * full * dt_w
        }
        SprayKind::Landing => {
            let speed = (e.vel.length() / 10.0).clamp(0.1, 1.5);
            look.landing_rate * e.width * speed * dt_w
        }
        SprayKind::Fast => look.fast_rate * e.amount * dt_w,
        SprayKind::Impact if fresh => (look.impact_per_voxel * e.amount).min(2048.0),
        SprayKind::Impact | SprayKind::Ripple => 0.0,
    }
}

/// The spawn group of event `e` measured from `anchor`, `n` drops.
pub(super) fn group(e: &SprayEvent, anchor: IVec3, n: u32) -> SpawnGroup {
    let p = (e.pos - anchor.as_dvec3()).as_vec3();
    let v: Vec3 = e.vel * 16.0;
    let strength = match e.kind {
        SprayKind::Landing => (e.vel.length() / 10.0).clamp(0.1, 1.5),
        SprayKind::Impact => (e.vel.y / 3.0).clamp(0.2, 1.5),
        SprayKind::Fast => (e.amount / 4.0).clamp(0.2, 1.0),
        _ => 1.0,
    };
    SpawnGroup {
        pos: p.to_array(),
        first: 0,
        vel: v.to_array(),
        count: n,
        kind: kind_code(e.kind),
        width: e.width.max(1.0),
        start: e.start,
        end: e.end,
        strength,
        _pad: [0; 3],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    fn arc(amount: f32) -> SprayEvent {
        SprayEvent {
            kind: SprayKind::Arc,
            width: 4.0,
            start: 0.0,
            end: 1.0,
            amount,
            ..Default::default()
        }
    }

    #[test]
    fn shares_follow_the_flux_and_bursts_throw_once() {
        let look = WaterSprayLook::default();
        let full = share(&arc(16.0), false, 0.1, &look);
        assert!((full - look.arc_rate * 4.0 * 0.1).abs() < 1e-3);
        assert!(share(&arc(4.0), false, 0.1, &look) < full);
        let hit = SprayEvent {
            kind: SprayKind::Impact,
            amount: 10.0,
            vel: Vec3::Y,
            ..Default::default()
        };
        assert!(share(&hit, true, 0.016, &look) > 0.0);
        assert_eq!(share(&hit, false, 0.016, &look), 0.0);
        let ring = SprayEvent {
            kind: SprayKind::Ripple,
            amount: 1.0,
            ..Default::default()
        };
        assert_eq!(share(&ring, true, 0.016, &look), 0.0);
    }

    #[test]
    fn a_group_is_measured_from_the_anchor_in_voxels() {
        let e = SprayEvent {
            kind: SprayKind::Fast,
            pos: DVec3::new(4100.5, 10.0, -3.0),
            vel: Vec3::new(1.0, 0.0, 0.0),
            width: 4.0,
            amount: 2.0,
            ..Default::default()
        };
        let g = group(&e, IVec3::new(4096, 0, 0), 7);
        assert_eq!(g.pos, [4.5, 10.0, -3.0]);
        assert_eq!(g.vel, [16.0, 0.0, 0.0]);
        assert_eq!((g.count, g.kind), (7, 3));
    }
}
