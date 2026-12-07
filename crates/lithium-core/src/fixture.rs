//! Fixtures pop off when their support goes (`docs/systems/lighting.md`
//! "Torches", editing.md, simulation.md): a body of fixture voxels (a
//! material with [`MaterialPhysics::attached`]; the torch's stick, flame
//! and core in the default pack) that touches no solid is removed when
//! its supporting block is destroyed.
//!
//! - **Body.** The fixture voxels connected through the 26 neighbours
//!   (a torch is one body; two torches touching are one).
//! - **Held.** A body is held while a face neighbour of one of its
//!   non-glowing voxels (the stick; the glowing head hangs off it) is
//!   solid ground ([`MaterialRegistry::holds_fixture`]: not air, water,
//!   ground cover or another fixture), or lies in a chunk that is not
//!   loaded (what cannot be seen holds). A floor torch is held by what
//!   it stands on and a wall torch by the wall, and any contact will do,
//!   so a torch loses its hold only when the last solid it touches goes.
//! - **When.** Only a write that takes ground away marks its storage
//!   brick ([`Fixtures`], recorded in the store funnel, only in a world
//!   whose pack has a fixture material); a placement, a water redraw or
//!   an edit that removes no ground marks nothing. The writer then asks
//!   [`World::fixture_pops`] once its step is done: it scans the marked
//!   bricks and their 26 neighbours for fixture voxels (an empty brick
//!   is a table lookup) and returns the removal of every body that has
//!   lost its hold, as replace edits. The authority's history applies
//!   them in the same undo step as the write ([`crate::EditHistory`]);
//!   the tick simulation applies them as consequences after its writes,
//!   its settle and its checks (`lithium_sim`), unlogged, as a replay
//!   regenerates them.
//!
//! The marks are transient presentation of "what was written since the
//! writer last asked": not saved, hashed or undone. Each writer clears
//! them before its step ([`World::clear_fixture_marks`]), so another
//! writer's leftovers (an undo, a stamp) never reach it, and a replay
//! (which asks nowhere) leaves nothing behind that the simulation reads.
//! The result is a function of the world: bricks in key order, voxels in
//! index order, boxes grown greedily in `(z, y, x)` order.
//!
//! [`MaterialPhysics::attached`]: crate::destruct::material::MaterialPhysics::attached

use std::collections::HashSet;

use glam::IVec3;

use crate::brick::Brick;
use crate::command::FixedEdit;
use crate::consts::{VOXELS_PER_METER, brick_index_v};
use crate::edit::Edit;
use crate::journal::ChangeSource;
use crate::materials::{FLAG_EMISSIVE, MaterialRegistry};
use crate::refs::BrickRefKind;
use crate::world::World;

#[cfg(test)]
mod tests;

/// Marked bricks kept between asks; past it the marks are dropped and
/// the next ask answers nothing (a world-sized rewrite; logged).
pub const MAX_MARKS: usize = 1 << 16;
/// Voxels of one body at most; a larger body is not a fixture (a pack
/// that made a building out of one) and is left as it is.
pub const MAX_BODY: usize = 1 << 12;

/// The storage bricks written since the last ask that took ground away.
#[derive(Debug, Clone, Default)]
pub struct Fixtures {
    marked: Vec<IVec3>,
    overflow: bool,
    /// Bricks the last asks scanned for fixture voxels (a counter for
    /// tests and the stats overlay; never reset by the ask).
    pub scanned: u64,
}

impl Fixtures {
    /// Whether nothing is marked.
    pub fn is_empty(&self) -> bool {
        self.marked.is_empty() && !self.overflow
    }

    /// Marked bricks, oldest first.
    pub fn marked(&self) -> &[IVec3] {
        &self.marked
    }

    /// Forget the marks.
    pub fn clear(&mut self) {
        self.marked.clear();
        self.overflow = false;
    }

    /// Mark storage brick `gb`.
    pub(crate) fn mark(&mut self, gb: IVec3) {
        if self.marked.last() == Some(&gb) {
            return;
        }
        if self.marked.len() >= MAX_MARKS {
            self.overflow = true;
            return;
        }
        self.marked.push(gb);
    }

    /// Whether writes by `source` are recorded: the water never takes
    /// ground away.
    pub(crate) fn records(source: ChangeSource) -> bool {
        !source.is_water()
    }
}

/// Whether the write of `new` over `old` (the voxels in `changed`, bit
/// `x + y*8 + z*64`) took ground away: a voxel that held a fixture up
/// became one that does not.
pub(crate) fn removes_ground(
    materials: &MaterialRegistry,
    old: &Brick,
    changed: &[u64; 8],
    new: &Brick,
) -> bool {
    for (w, &word) in changed.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let i = w * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if materials.holds_fixture(old.get_index(i))
                && !materials.holds_fixture(new.get_index(i))
            {
                return true;
            }
        }
    }
    false
}

/// The 26 neighbour offsets, in a fixed order.
fn neighbours() -> [IVec3; 26] {
    let mut out = [IVec3::ZERO; 26];
    let mut n = 0;
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                if (x, y, z) != (0, 0, 0) {
                    out[n] = IVec3::new(x, y, z);
                    n += 1;
                }
            }
        }
    }
    out
}

const FACES: [IVec3; 6] = [
    IVec3::NEG_X,
    IVec3::X,
    IVec3::NEG_Y,
    IVec3::Y,
    IVec3::NEG_Z,
    IVec3::Z,
];

impl World {
    /// Forget the marks of earlier writers; the ask that follows a step
    /// then sees what the step wrote.
    pub fn clear_fixture_marks(&mut self) {
        self.fixtures.clear();
    }

    /// The edits that remove every fixture body that lost its hold in
    /// the writes since the marks were cleared (see the module docs),
    /// ascending by body; the marks are taken. Nothing, at no cost, when
    /// nothing was marked.
    pub fn fixture_pops(&mut self) -> Vec<FixedEdit> {
        if self.fixtures.is_empty() {
            return Vec::new();
        }
        if std::mem::take(&mut self.fixtures.overflow) {
            log::debug!("fixtures: too many bricks written; not checked");
            self.fixtures.clear();
            return Vec::new();
        }
        let mut marked = std::mem::take(&mut self.fixtures.marked);
        marked.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        marked.dedup();
        let (seeds, scanned) = self.fixture_seeds(&marked);
        self.fixtures.scanned += scanned;
        marked.clear();
        self.fixtures.marked = marked;
        let mut seen: HashSet<IVec3> = HashSet::new();
        let mut voxels = Vec::new();
        let mut pops = Vec::new();
        for s in seeds {
            if seen.contains(&s) {
                continue;
            }
            if let Some(body) = self.loose_body(s, &mut seen) {
                voxels.extend(body);
            }
        }
        voxels.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        for (min, max) in boxes_of(&voxels) {
            let edit = Edit::Box {
                min: min.as_dvec3() / VOXELS_PER_METER as f64,
                max: max.as_dvec3() / VOXELS_PER_METER as f64,
                material: 0,
            };
            pops.push(FixedEdit::from_edit(&edit).replacing());
        }
        pops
    }

    /// The fixture voxels in the bricks `marked` (ascending) and their
    /// 26 neighbours, in brick then index order, and how many bricks
    /// were scanned.
    fn fixture_seeds(&self, marked: &[IVec3]) -> (Vec<IVec3>, u64) {
        let candidates = near_bricks(marked);
        let mut seeds = Vec::new();
        let mut scanned = 0;
        for gb in candidates {
            let bi = brick_index_v((gb & 7).as_uvec3());
            let r = self.brick_ref(0, gb >> 3, bi);
            let base = gb << 3;
            match r.kind() {
                BrickRefKind::Empty => {}
                BrickRefKind::Uniform(m) => {
                    if self.materials.attached(m) {
                        scanned += 1;
                        seeds.extend(brick_voxels(base));
                    }
                }
                BrickRefKind::Pool(p) => {
                    // The worker's summary when known: a burning field's
                    // 15,000 bricks hold no torch.
                    let attached = |m: &u8| self.materials.attached(*m);
                    if self.bricks.materials()[p as usize]
                        .ids()
                        .is_some_and(|ids| !ids.iter().any(attached))
                    {
                        continue;
                    }
                    scanned += 1;
                    for (i, m) in self.brick_data(p).voxels.iter().enumerate() {
                        if attached(m) {
                            seeds.push(base + crate::consts::brick_coord(i).as_ivec3());
                        }
                    }
                }
            }
        }
        (seeds, scanned)
    }

    /// The voxels of the fixture body through `start`, unless it is held
    /// (or too large); every voxel visited goes into `seen`.
    fn loose_body(&self, start: IVec3, seen: &mut HashSet<IVec3>) -> Option<Vec<IVec3>> {
        let near = neighbours();
        let mats = &self.materials;
        let mut body = vec![start];
        seen.insert(start);
        let mut held = false;
        let mut head = 0;
        while head < body.len() {
            let v = body[head];
            head += 1;
            if body.len() > MAX_BODY {
                return None;
            }
            for o in near {
                let n = v + o;
                if !seen.contains(&n) && mats.attached(self.get_voxel(0, n)) {
                    seen.insert(n);
                    body.push(n);
                }
            }
            if !held && mats.get(self.get_voxel(0, v)).flags & FLAG_EMISSIVE == 0 {
                held = FACES.iter().any(|&f| {
                    let n = v + f;
                    let m = self.get_voxel(0, n);
                    mats.holds_fixture(m) || (m == 0 && !self.level0_resident(n >> 6))
                });
            }
        }
        (!held).then_some(body)
    }
}

/// The bricks `marked` and their 26 neighbours, ascending `(z, y, x)`.
fn near_bricks(marked: &[IVec3]) -> Vec<IVec3> {
    let near = || neighbours().into_iter().chain([IVec3::ZERO]);
    let lo = marked.iter().fold(IVec3::MAX, |a, &k| a.min(k)) - 1;
    let hi = marked.iter().fold(IVec3::MIN, |a, &k| a.max(k)) + 1;
    let n = (hi - lo + 1).as_i64vec3();
    if n.x * n.y * n.z > 64 * marked.len() as i64 {
        let mut out: Vec<IVec3> = marked
            .iter()
            .flat_map(|&k| near().map(move |o| k + o))
            .collect();
        out.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        out.dedup();
        return out;
    }
    // Bricks close together (a fire's 3,600 a tick): a set over their
    // box, read in order (a hash set took 2-3 ms).
    let n = n.as_ivec3();
    let mut set = vec![false; (n.x * n.y * n.z) as usize];
    for &k in marked {
        for p in near().map(|o| k + o - lo) {
            set[(p.x + n.x * (p.y + n.y * p.z)) as usize] = true;
        }
    }
    let at = |i: i32| lo + IVec3::new(i % n.x, i / n.x % n.y, i / (n.x * n.y));
    (0..set.len() as i32)
        .filter(|&i| set[i as usize])
        .map(at)
        .collect()
}

/// Level 0 voxels of the storage brick at voxel `base`.
fn brick_voxels(base: IVec3) -> impl Iterator<Item = IVec3> {
    (0..crate::consts::BRICK_VOXELS).map(move |i| base + crate::consts::brick_coord(i).as_ivec3())
}

/// Boxes (min, max exclusive) covering exactly `voxels` (sorted `(z, y,
/// x)`, no repeats), grown greedily along x, then y, then z.
fn boxes_of(voxels: &[IVec3]) -> Vec<(IVec3, IVec3)> {
    let mut left: HashSet<IVec3> = voxels.iter().copied().collect();
    let mut out = Vec::new();
    for &v in voxels {
        if !left.contains(&v) {
            continue;
        }
        let mut nx = 1;
        while left.contains(&(v + IVec3::new(nx, 0, 0))) {
            nx += 1;
        }
        let row = |y: i32, z: i32| (0..nx).all(|x| left.contains(&(v + IVec3::new(x, y, z))));
        let mut ny = 1;
        while row(ny, 0) {
            ny += 1;
        }
        let mut nz = 1;
        while (0..ny).all(|y| row(y, nz)) {
            nz += 1;
        }
        for z in 0..nz {
            for y in 0..ny {
                for x in 0..nx {
                    left.remove(&(v + IVec3::new(x, y, z)));
                }
            }
        }
        out.push((v, v + IVec3::new(nx, ny, nz)));
    }
    out
}
