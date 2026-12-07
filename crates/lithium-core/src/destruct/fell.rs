//! Felling tall trees: a grown-wood component the connectivity search
//! could not resolve inside its box (`super::connect`,
//! `ConnectScratch::tall`) is followed in the world, with the plan's
//! writes laid over it, and if nothing but grown wood holds it, it falls
//! as one object.
//!
//! **The bound that replaces the search box.** The follow reads storage
//! bricks of the world on demand (not a copy) and stops, counting the
//! component as anchored, as soon as it
//! - reaches a supporting voxel that is not tree wood (ground, stone, a
//!   placed piece): what holds it;
//! - reaches a level 0 chunk that is not loaded: what it cannot see;
//! - spans [`crate::object::MAX_OBJECT_VOXELS`] (16 m) on an axis: the
//!   largest object, so a falling tree is always one object; or
//! - holds more than [`MAX_FELL_VOXELS`]: a bound on main-thread work
//!   (each brick costs a few mask operations; 1,000 bricks of trunk take
//!   well under a millisecond).
//!
//! Tree wood takes part: a `tree` material (generated trunks and
//! branches) or a voxel with stored grain, never a placed piece (so
//! trees fall while rock overhangs remain standing). The follow runs on the main
//! thread right before the plan is applied (or snapshotted by the
//! history), against the world the command applies to, so every machine
//! gets the same answer.

use std::collections::{BTreeMap, VecDeque};

use glam::IVec3;

use super::debris::{DebrisKind, DebrisPiece};
use super::mask::{self, FACES, Mask};
use super::{DestroyPlan, MAX_DEBRIS_OBJECTS};
use crate::attr::StructureByte;
use crate::brick::Brick;
use crate::command::restore::loaded;
use crate::consts::{BRICK_VOXELS, brick_coord, brick_index_v};
use crate::object::MAX_OBJECT_VOXELS;
use crate::world::World;

/// Most voxels a felled component may hold (16 m of trunk 1 m thick is
/// about 52,000).
pub const MAX_FELL_VOXELS: u32 = 1 << 18;

/// One storage brick of the follow.
struct Node {
    brick: Brick,
    support: Mask,
    fell: Mask,
    cur: Mask,
}

impl World {
    /// Follow `plan`'s unresolved grown-wood components (its `tall` seeds)
    /// in the world and add each one nothing else holds as a debris
    /// object (see the module docs), then give every felled piece its
    /// crown. Idempotent: a plan is felled once.
    pub fn fell_tall(&self, plan: &mut DestroyPlan) {
        if std::mem::replace(&mut plan.felled, true) {
            return;
        }
        self.fell_tall_pieces(plan);
        // Every felled piece, tall or not, takes the leaves only it held
        // (`destruct::crown`).
        self.join_crowns(plan);
    }

    /// The tall pieces of [`World::fell_tall`].
    fn fell_tall_pieces(&self, plan: &mut DestroyPlan) {
        if plan.tall.is_empty() {
            return;
        }
        let mut taken: Vec<(IVec3, Mask)> = Vec::new();
        for seed in plan.tall.clone() {
            let writes: BTreeMap<(i32, i32, i32), usize> = plan
                .writes
                .bricks
                .iter()
                .enumerate()
                .map(|(i, (k, _))| ((k.z, k.y, k.x), i))
                .collect();
            if plan.debris.len() >= MAX_DEBRIS_OBJECTS {
                break;
            }
            let k = seed >> 3i32;
            let vi = brick_index_v((seed & 7).as_uvec3());
            if taken.iter().any(|(b, m)| *b == k && mask::has(m, vi)) {
                continue;
            }
            let Some(nodes) = self.follow(plan, &writes, seed) else {
                continue;
            };
            let mut voxels = Vec::new();
            for (key, n) in &nodes {
                let base = IVec3::new(key.2, key.1, key.0) * 8;
                for i in mask::indices(&n.cur) {
                    let m = n.brick.get_index(i);
                    voxels.push((base + brick_coord(i).as_ivec3(), m));
                }
                taken.push((IVec3::new(key.2, key.1, key.0), n.cur));
            }
            voxels.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
            // The voxels become air in the plan's writes.
            for (key, n) in nodes {
                let k = IVec3::new(key.2, key.1, key.0);
                let mut b = n.brick;
                for i in mask::indices(&n.cur) {
                    b.set_index(i, crate::materials::AIR);
                }
                match plan
                    .writes
                    .bricks
                    .binary_search_by_key(&key, |(g, _)| (g.z, g.y, g.x))
                {
                    Ok(j) => plan.writes.bricks[j].1 = b,
                    Err(j) => plan.writes.bricks.insert(j, (k, b)),
                }
            }
            plan.report.floating += 1;
            plan.report.objects += 1;
            plan.debris.push(DebrisPiece {
                voxels,
                velocity: IVec3::ZERO,
                angular_velocity: IVec3::ZERO,
                kind: DebrisKind::Floating,
            });
            plan.prepared.push(None);
        }
    }

    /// The grown-wood component of `seed` over the world with `plan`'s
    /// writes, by storage brick (z, y, x), or `None` when something holds
    /// it or a bound stops the follow.
    fn follow(
        &self,
        plan: &DestroyPlan,
        writes: &BTreeMap<(i32, i32, i32), usize>,
        seed: IVec3,
    ) -> Option<BTreeMap<(i32, i32, i32), Node>> {
        let mut nodes: BTreeMap<(i32, i32, i32), Node> = BTreeMap::new();
        let mut queue: VecDeque<(IVec3, Mask)> = VecDeque::new();
        let mut first = mask::NONE;
        mask::set(&mut first, brick_index_v((seed & 7).as_uvec3()));
        queue.push_back((seed >> 3i32, first));
        let (mut count, mut lo, mut hi) = (0u32, IVec3::splat(i32::MAX), IVec3::splat(i32::MIN));
        while let Some((k, pending)) = queue.pop_front() {
            let key = (k.z, k.y, k.x);
            let n = match nodes.entry(key) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    e.insert(self.fell_node(plan, writes, k)?)
                }
            };
            let seeds = mask::and_not(&mask::and(&pending, &n.support), &n.cur);
            if mask::is_none(&seeds) {
                continue;
            }
            let new = mask::and_not(&mask::flood(&seeds, &n.support), &n.cur);
            if mask::is_none(&new) {
                continue;
            }
            if !mask::is_none(&mask::and_not(&new, &n.fell)) {
                return None;
            }
            n.cur = mask::or(&n.cur, &new);
            count += mask::count(&new);
            let (a, b) = mask::bounds(&new);
            lo = lo.min(k * 8 + a);
            hi = hi.max(k * 8 + b);
            if count > MAX_FELL_VOXELS || (hi - lo).cmpge(IVec3::splat(MAX_OBJECT_VOXELS)).any() {
                return None;
            }
            for (f, d) in FACES.iter().enumerate() {
                if mask::on_face(&new, f) {
                    queue.push_back((k + *d, mask::across(&new, f)));
                }
            }
        }
        nodes.retain(|_, n| !mask::is_none(&n.cur));
        Some(nodes)
    }

    /// Storage brick `k` as the plan leaves it: its voxels, what
    /// supports and what is grown wood. `None` while its chunk is not
    /// loaded.
    fn fell_node(
        &self,
        plan: &DestroyPlan,
        writes: &BTreeMap<(i32, i32, i32), usize>,
        k: IVec3,
    ) -> Option<Node> {
        if !loaded(self, 0, k >> 3i32) {
            return None;
        }
        let brick = match writes.get(&(k.z, k.y, k.x)) {
            Some(&i) => plan.writes.bricks[i].1,
            None => {
                self.expand_brick(self.brick_ref(0, k >> 3i32, brick_index_v((k & 7).as_uvec3())))
            }
        };
        let page = self.structure_layer.page(k);
        let (mut support, mut fell) = (mask::NONE, mask::NONE);
        for i in 0..BRICK_VOXELS {
            let m = brick.get_index(i);
            let p = self.materials.physics(m);
            if m == 0 || !(p.supports && p.transmits) {
                continue;
            }
            mask::set(&mut support, i);
            let b = StructureByte(page.map_or(0, |p| p[i]));
            let tree = self.materials.get(m).flags & crate::materials::FLAG_TREE != 0;
            if b.colour() == 0 && (tree || (1..=13).contains(&b.grain())) {
                mask::set(&mut fell, i);
            }
        }
        Some(Node {
            brick,
            support,
            fell,
            cur: mask::NONE,
        })
    }
}
