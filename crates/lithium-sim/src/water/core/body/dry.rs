//! Stray water drying (`docs/systems/water.md`): a finite body small and
//! shallow enough to be stray water (at most the fluid's `stray_voxels` voxels, its level at most `stray_depth` voxels
//! over its lowest layer, with no held water and no outlet, not a bed or
//! a merge) loses whole voxels, to the air or, where the ground under the
//! voxel is porous, into the ground. Each face of a voxel open to air
//! (its top and its four sides) dries a fifth of a voxel in `dry_ms`, so
//! a lone voxel lasts `dry_ms`; the voxel going is the most open one (the
//! top layer's first, then the most open faces, ties by a hash of the
//! voxel's place), so a puddle shrinks from all its edges and thin parts
//! in at once. The tick's voxels go
//! under the fluid's `dry_budget`, the bodies taking turns. Lakes, rivers
//! and the sea are far past the size and depth, and never dry.
//!
//! A body's drying clock (the open faces dried since its last voxel went)
//! is derived: not saved, and a save's settle starts the clocks again.

use std::collections::BTreeMap;

use glam::IVec3;
use lithium_core::World;
use lithium_core::materials::AIR;

use super::cells::{F, voxel_of};
use super::flood::unbkey;
use super::{Bodies, Body};
use crate::water::core::fluid::FluidParams;

/// One stray body's drying clock.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Clock {
    /// The indexing its faces were counted at ([`Body::rev`]).
    rev: u64,
    /// Its water voxels' faces open to air.
    faces: u64,
    /// Face clock steps dried since its last voxel went.
    acc: u64,
}

/// The faces of a voxel that dry: above it and its four sides.
const FACES: [IVec3; 5] = [IVec3::Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];

/// Faces of the voxel at `v` open to air.
fn open_faces(world: &World, v: IVec3) -> u64 {
    FACES
        .iter()
        .filter(|d| world.level0_voxel(v + **d) == AIR)
        .count() as u64
}

/// A hash of `v`'s place: ties between equally open voxels go in this
/// order, so a rim recedes everywhere at once (in key order a puddle
/// unzipped row by row).
fn scatter(v: IVec3) -> u32 {
    let h = (v.x as u32).wrapping_mul(0x9E37_79B1)
        ^ (v.y as u32).wrapping_mul(0x85EB_CA77)
        ^ (v.z as u32).wrapping_mul(0xC2B2_AE3D);
    h ^ (h >> 15)
}

impl Body {
    /// Whether it is stray water under `p` (see the module docs).
    fn is_stray(&self, p: &FluidParams) -> bool {
        !self.infinite
            && !self.bed
            && !self.join
            && !self.restored
            && self.outlets.is_empty()
            && self.shape.held_count() == 0
            && self.written > 0
            && self.written <= p.stray_voxels as u64
            && self.level - self.shape.y_lo as i64 * F <= p.stray_depth as i64 * F
    }

    /// Its water voxels, in key order.
    fn water_voxels(&self) -> impl Iterator<Item = IVec3> + '_ {
        self.owned.iter().flat_map(|(k, words)| {
            let gb = unbkey(*k);
            words.iter().enumerate().flat_map(move |(z, &word)| {
                let mut bits = word;
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let i = bits.trailing_zeros();
                    bits &= bits - 1;
                    Some(voxel_of(gb, z, i))
                })
            })
        })
    }
}

impl Bodies {
    /// Start every drying clock again (a save's settle: a load has none).
    pub(crate) fn restart_drying(&mut self) {
        self.dry.clear();
    }

    /// The water voxels of stray bodies that dry over this tick's `steps`
    /// clock steps, at most `budget`, into `out` in the order they go
    /// (see the module docs); `turn` moves the first body on each tick.
    pub(crate) fn dry(
        &mut self,
        world: &World,
        p: &FluidParams,
        steps: u64,
        turn: u64,
        mut budget: u64,
        out: &mut Vec<IVec3>,
    ) {
        let cost = p.dry_face(lithium_core::clock::STEPS_PER_SECOND);
        if cost == 0 {
            self.dry.clear();
            return;
        }
        let stray: Vec<u32> = self
            .list
            .values()
            .filter(|b| b.is_stray(p))
            .map(|b| b.id)
            .collect();
        let mut old = std::mem::take(&mut self.dry);
        let start = if stray.is_empty() {
            0
        } else {
            (turn % stray.len() as u64) as usize
        };
        for &id in &stray {
            let b = &self.list[&id];
            let mut c = old.remove(&id).unwrap_or_default();
            if c.rev != b.rev || c.faces == 0 {
                c.rev = b.rev;
                c.faces = b.water_voxels().map(|v| open_faces(world, v)).sum();
            }
            c.acc += c.faces * steps;
            self.dry.insert(id, c);
        }
        // The bodies take turns from `start`.
        for &id in stray[start..].iter().chain(&stray[..start]) {
            let Some(c) = self.dry.get_mut(&id) else {
                continue;
            };
            let b = &self.list[&id];
            let due = (c.acc / cost).min(budget).min(b.written);
            if due > 0 {
                let mut order: Vec<(bool, bool, u64, IVec3)> = b
                    .water_voxels()
                    .map(|v| {
                        let top = world.level0_voxel(v + IVec3::Y) == AIR;
                        (
                            b.seeds.contains(&v),
                            !top,
                            u64::MAX - open_faces(world, v),
                            v,
                        )
                    })
                    .collect();
                order.sort_by_key(|&(seed, under, shut, v)| {
                    (seed, under, shut, scatter(v), v.z, v.y, v.x)
                });
                out.extend(order.iter().take(due as usize).map(|o| o.3));
                budget -= due;
            }
            c.acc = (c.acc - due * cost).min(cost - 1);
        }
    }
}

/// The bodies' drying clocks, by body id.
pub(crate) type Clocks = BTreeMap<u32, Clock>;
