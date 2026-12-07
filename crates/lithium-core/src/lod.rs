//! Rebuilding coarse levels from finer ones (§4.5): the any-rule, with
//! the liquid rule of (water.md "Water at coarse levels").
//!
//! A coarse voxel is solid if any of its 8 children is solid; its material is
//! the most frequent non-air child material (ties go to the first child in
//! `x + y*2 + z*4` order). Flowing materials (liquids) count only when no
//! child is a non-liquid solid, and then only by majority: at least 4 of
//! the 8 children must be liquid, or the coarse voxel is air, so a lake's
//! coarse surface sits at its rounded level instead of a coarse voxel
//! above it. Empty fine chunks and uniform fine bricks are handled
//! without touching voxels.

use glam::{IVec3, UVec3};

use crate::brick::{Brick, zero_bytes};
use crate::chunk::ChunkData;
use crate::consts::brick_index_v;
use crate::edit::ChunkRange;
use crate::edited::Content;
use crate::materials::MaterialRegistry;
use crate::packed::PackedChunk;
use crate::refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};
use crate::world::{World, WorldError};

/// Most frequent non-air value of 8 children, or 0 if all are air.
#[inline]
pub fn majority_material(children: [u8; 8]) -> u8 {
    let mut best = 0u8;
    let mut best_count = 0u32;
    for (i, &m) in children.iter().enumerate() {
        if m == 0 || children[..i].contains(&m) {
            continue;
        }
        let count = children[i..].iter().filter(|&&c| c == m).count() as u32;
        if count > best_count {
            best = m;
            best_count = count;
        }
    }
    best
}

/// The coarse voxel of 8 children (water-math §12): the most frequent
/// non-liquid solid if there is one; otherwise the most frequent liquid
/// if at least 4 children are liquid; otherwise air. Without liquids this
/// is [`majority_material`].
#[inline]
pub fn coarse_material(children: [u8; 8], materials: &MaterialRegistry) -> u8 {
    coarse_material_with(children, &|m| materials.flows(m))
}

/// [`coarse_material`] with `flows` naming the liquids.
#[inline]
fn coarse_material_with(children: [u8; 8], flows: &impl Fn(u8) -> bool) -> u8 {
    let mut liquids = 0;
    let mut solid = children;
    for m in &mut solid {
        if *m != 0 && flows(*m) {
            liquids += 1;
            *m = 0;
        }
    }
    if liquids == 0 {
        return majority_material(children);
    }
    let m = majority_material(solid);
    if m != 0 {
        return m;
    }
    if liquids >= 4 {
        majority_material(children)
    } else {
        0
    }
}

/// [`coarse_material_with`] of the children packed a byte each in
/// `kids` (octant order from the low byte): each distinct material
/// counted at once over the eight, in the order of first appearance, so
/// ties go the same way.
#[inline]
fn coarse_material_word(kids: u64, flows: &impl Fn(u8) -> bool) -> u8 {
    const ONES: u64 = 0x0101_0101_0101_0101;
    let first = kids & 0xFF;
    if kids == first * ONES {
        return first as u8;
    }
    let (mut best, mut best_n) = (0, 0);
    let (mut solid, mut solid_n) = (0, 0);
    let mut liquids = 0;
    let mut left = !zero_bytes(kids) & (ONES << 7);
    while left != 0 {
        let m = (kids >> (left.trailing_zeros() - 7)) as u8;
        let same = zero_bytes(kids ^ (m as u64 * ONES));
        left &= !same;
        let n = same.count_ones();
        if flows(m) {
            liquids += n;
        } else if n > solid_n {
            (solid, solid_n) = (m, n);
        }
        if n > best_n {
            (best, best_n) = (m, n);
        }
    }
    if liquids == 0 {
        best
    } else if solid != 0 {
        solid
    } else if liquids >= 4 {
        best
    } else {
        0
    }
}

/// Unit offset of octant `o` (`x + y*2 + z*4`).
#[inline]
pub(crate) fn octant(o: u32) -> UVec3 {
    UVec3::new(o & 1, (o >> 1) & 1, o >> 2)
}

impl World {
    /// Rebuild the chunks of level `level_from + 1` that cover level
    /// `level_from` chunks `min_chunk..=max_chunk`. A coarse chunk is rebuilt
    /// only if it is in its window and all 8 of its fine children are inside
    /// the fine window and loaded; otherwise it is left as is. Returns the
    /// number of coarse chunks rebuilt.
    pub fn downsample_region(
        &mut self,
        level_from: usize,
        min_chunk: IVec3,
        max_chunk: IVec3,
    ) -> Result<u32, WorldError> {
        let to = level_from + 1;
        if to >= self.levels.len() {
            return Ok(0);
        }
        let (cmin, cmax) = (min_chunk >> 1i32, max_chunk >> 1i32);
        let mut packed = PackedChunk::empty();
        let mut rebuilt = 0;
        for z in cmin.z..=cmax.z {
            for y in cmin.y..=cmax.y {
                for x in cmin.x..=cmax.x {
                    let cc = IVec3::new(x, y, z);
                    if !self.levels[to].contains(cc) {
                        continue;
                    }
                    let Some(children) = self.fine_children(level_from, cc) else {
                        continue;
                    };
                    self.build_coarse_chunk(&children, &mut packed);
                    self.insert_packed(to, cc, &packed)?;
                    // A rebuilt coarse chunk no longer matches the generator.
                    self.edited.mark(to, cc);
                    rebuilt += 1;
                }
            }
        }
        Ok(rebuilt)
    }

    /// Apply `edit` at level 0 and propagate it to every coarser level:
    /// only the coarse bricks above level 0 bricks that actually changed
    /// are rebuilt ([`World::propagate_changed`]); everything changed is
    /// marked dirty for the GPU mirror. Returns the level 0 chunk range
    /// touched, or `None` if the brush missed the level 0 window. Coarse
    /// bricks whose fine chunk is unloaded or outside the fine window keep
    /// their previous contents.
    pub fn apply_edit_propagated(
        &mut self,
        edit: &crate::edit::Edit,
    ) -> Result<Option<ChunkRange>, WorldError> {
        self.apply_edit_propagated_inner(edit, false, crate::edit::EditWrite::Replace)
    }

    /// [`World::apply_edit_propagated`] with an explicit write mode: a
    /// game's own command that places voxels passes
    /// [`crate::EditWrite::Fill`] so it never deletes.
    pub fn apply_edit_propagated_with(
        &mut self,
        edit: &crate::edit::Edit,
        write: crate::edit::EditWrite,
    ) -> Result<Option<ChunkRange>, WorldError> {
        self.apply_edit_propagated_inner(edit, false, write)
    }

    /// [`World::apply_edit_propagated`] for the edit command: writes as
    /// `write` says, and the voxels it places get the structure layer's
    /// built bit.
    pub(crate) fn apply_edit_built(
        &mut self,
        edit: &crate::edit::Edit,
        write: crate::edit::EditWrite,
    ) -> Result<Option<ChunkRange>, WorldError> {
        self.apply_edit_propagated_inner(edit, true, write)
    }

    fn apply_edit_propagated_inner(
        &mut self,
        edit: &crate::edit::Edit,
        built: bool,
        write: crate::edit::EditWrite,
    ) -> Result<Option<ChunkRange>, WorldError> {
        let mut changed = Vec::new();
        let range = self.apply_edit_tracked(edit, Some(&mut changed), built, write)?;
        self.propagate_changed(changed)?;
        Ok(range)
    }

    /// Propagate an edit's level 0 chunk range through every coarser level
    /// by rebuilding whole coarse chunks ([`World::downsample_region`]).
    /// [`World::propagate_changed`] is the cheaper path for brush edits.
    pub fn propagate_edit(&mut self, range: ChunkRange) -> Result<(), WorldError> {
        let (mut lo, mut hi) = (range.min, range.max);
        for l in 0..self.levels.len().saturating_sub(1) {
            self.downsample_region(l, lo, hi)?;
            lo >>= 1i32;
            hi >>= 1i32;
        }
        Ok(())
    }

    /// The 8 fine chunk refs under coarse chunk `cc`, or `None` if any is
    /// outside the fine window or unloaded.
    fn fine_children(&self, fine_level: usize, cc: IVec3) -> Option<[ChunkRef; 8]> {
        let fine = &self.levels[fine_level];
        let mut out = [ChunkRef::EMPTY; 8];
        for (o, slot) in out.iter_mut().enumerate() {
            let fc = cc * 2 + octant(o as u32).as_ivec3();
            let r = fine.chunk_ref(fc);
            if !fine.contains(fc) || r == ChunkRef::UNLOADED {
                return None;
            }
            *slot = r;
        }
        Some(out)
    }

    /// Build a coarse chunk from its 8 fine children into `out`.
    fn build_coarse_chunk(&self, children: &[ChunkRef; 8], out: &mut PackedChunk) {
        out.clear();
        for (o, child) in children.iter().enumerate() {
            let oct = octant(o as u32) * 4;
            let fine = match child.kind() {
                ChunkRefKind::Pool(ci) => self.chunks.get(ci),
                ChunkRefKind::Uniform(m) => {
                    // A uniform child is a uniform octant of uniform bricks.
                    for i in 0..64u32 {
                        let local = UVec3::new(i & 3, (i >> 2) & 3, i >> 4);
                        out.data
                            .set_brick(brick_index_v(oct + local), BrickRef::uniform(m));
                    }
                    continue;
                }
                // Empty child: its octant stays air.
                ChunkRefKind::Empty | ChunkRefKind::Unloaded => continue,
            };
            // The child covers coarse bricks oct..oct+4 on each axis.
            for bz in 0..4 {
                for by in 0..4 {
                    for bx in 0..4 {
                        let local = UVec3::new(bx, by, bz);
                        let r = self.build_coarse_brick(fine, local, out);
                        out.data.set_brick(brick_index_v(oct + local), r);
                    }
                }
            }
        }
    }

    /// Coarse brick from the 2x2x2 fine bricks at `2*local + {0,1}` of `fine`.
    fn build_coarse_brick(
        &self,
        fine: &ChunkData,
        local: UVec3,
        out: &mut PackedChunk,
    ) -> BrickRef {
        let mut refs = [BrickRef::EMPTY; 8];
        for (s, r) in refs.iter_mut().enumerate() {
            *r = fine.bricks[brick_index_v(local * 2 + octant(s as u32))];
        }
        let mut b = Brick::EMPTY;
        let r = self.coarse_brick(&refs, &mut b);
        if let BrickRefKind::Pool(_) = r.kind() {
            out.mixed.push(b);
            BrickRef::pool(out.mixed.len() as u32 - 1)
        } else {
            r
        }
    }

    /// Any-rule downsample of 8 fine bricks (octant order `x + y*2 + z*4`)
    /// into one coarse brick. Returns `EMPTY` or a uniform ref when the
    /// result is one, otherwise `BrickRef::pool(0)` with the voxels in
    /// `out` (which must start empty).
    pub(crate) fn coarse_brick(&self, refs: &[BrickRef; 8], out: &mut Brick) -> BrickRef {
        let kids = refs.map(|r| match r.kind() {
            BrickRefKind::Empty => Content::Empty,
            BrickRefKind::Uniform(m) => Content::Uniform(m),
            BrickRefKind::Pool(i) => Content::Mixed(self.brick_data(i)),
        });
        downsample_contents(&kids, &|m| self.materials.flows(m), out)
    }
}

/// Any-rule downsample of 8 fine bricks' contents (octant order `x + y*2
/// + z*4`) into one coarse brick, `flows` naming the liquids: the rule of
/// [`World::coarse_brick`], for callers without a world (a coarse
/// derivation on a stream worker). Returns `EMPTY` or a uniform ref when
/// the result is one, otherwise `BrickRef::pool(0)` with the voxels in
/// `out` (which must start empty).
pub(crate) fn downsample_contents(
    kids: &[Content<'_>; 8],
    flows: &impl Fn(u8) -> bool,
    out: &mut Brick,
) -> BrickRef {
    if kids.iter().all(|k| matches!(k, Content::Empty)) {
        return BrickRef::EMPTY;
    }
    if let Content::Uniform(m) = kids[0]
        && kids
            .iter()
            .all(|k| matches!(k, Content::Uniform(n) if *n == m))
    {
        return BrickRef::uniform(m);
    }
    for (s, k) in kids.iter().enumerate() {
        let base = octant(s as u32) * 4;
        match k {
            Content::Empty => {}
            Content::Uniform(m) => {
                for z in 0..4 {
                    for y in 0..4 {
                        for x in 0..4 {
                            out.set(base.x + x, base.y + y, base.z + z, *m);
                        }
                    }
                }
            }
            Content::Mixed(b) => downsample_brick_octant(b, base, out, flows),
        }
    }
    if out.is_empty() {
        BrickRef::EMPTY
    } else if let Some(m) = out.is_uniform() {
        BrickRef::uniform(m)
    } else {
        BrickRef::pool(0)
    }
}

/// Write the 4^3 coarse voxels produced by fine brick `src` into `dst` at
/// offset `base`. A coarse row reads its four fine rows as words; eight
/// children of one material give it without the majority count (a fire's
/// 1,000 coarse bricks a tick took 1.5 ms by the voxel).
fn downsample_brick_octant(src: &Brick, base: UVec3, dst: &mut Brick, flows: &impl Fn(u8) -> bool) {
    let row = |y: u32, z: u32| {
        let i = (y * 8 + z * 64) as usize;
        u64::from_le_bytes(
            src.voxels[i..i + 8]
                .try_into()
                .expect("a brick row is 8 voxels"),
        )
    };
    for z in 0..4 {
        for y in 0..4 {
            let rows = [
                row(2 * y, 2 * z),
                row(2 * y + 1, 2 * z),
                row(2 * y, 2 * z + 1),
                row(2 * y + 1, 2 * z + 1),
            ];
            if rows.iter().all(|&r| r == 0) {
                continue;
            }
            for x in 0..4 {
                // The children in octant order (`x + y*2 + z*4`), a byte each.
                let kids = rows.iter().enumerate().fold(0u64, |k, (i, &r)| {
                    k | ((r >> (16 * x)) & 0xFFFF) << (16 * i)
                });
                if kids == 0 {
                    continue;
                }
                let m = coarse_material_word(kids, flows);
                if m != 0 {
                    dst.set(base.x + x, base.y + y, base.z + z, m);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::testutil::mat::{DIRT, GRASS, STONE};

    fn two_level_world() -> World {
        let l = LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        };
        crate::testutil::world(WorldConfig::from_levels(vec![l, l]))
    }

    fn mark_all_loaded(w: &mut World, level: usize) {
        for r in w.levels[level].table.iter_mut() {
            if *r == ChunkRef::UNLOADED {
                *r = ChunkRef::EMPTY;
            }
        }
    }

    #[test]
    fn the_liquid_rule() {
        use crate::testutil::mat::{STONE, WATER};
        let m = crate::testutil::palette();
        let w = WATER;
        // Any non-liquid solid wins.
        assert_eq!(coarse_material([w, w, w, w, w, w, w, STONE], &m), STONE);
        // Liquid needs at least half the children.
        assert_eq!(coarse_material([w, w, w, w, 0, 0, 0, 0], &m), w);
        assert_eq!(coarse_material([w, w, w, 0, 0, 0, 0, 0], &m), 0);
        // Without liquids it is the any-rule.
        assert_eq!(coarse_material([0, 0, 0, 0, 0, 0, 0, STONE], &m), STONE);
    }

    #[test]
    fn the_word_rule_is_the_voxel_rule() {
        use crate::testutil::mat::{DIRT, GRASS, STONE, WATER};
        let m = crate::testutil::palette();
        let flows = |id| m.flows(id);
        // Few materials, so ties and liquid counts near the bar are common.
        let pick = [0, 0, WATER, WATER, STONE, DIRT, GRASS];
        let mut x = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let kids: [u8; 8] = std::array::from_fn(|i| pick[(x >> (5 * i)) as usize % pick.len()]);
            assert_eq!(
                coarse_material_word(u64::from_le_bytes(kids), &flows),
                coarse_material_with(kids, &flows),
                "{kids:?}"
            );
        }
    }

    #[test]
    fn majority_rule() {
        assert_eq!(majority_material([0; 8]), 0);
        assert_eq!(majority_material([0, 0, 0, 0, 0, 0, 0, 5]), 5);
        assert_eq!(majority_material([1, 2, 2, 0, 0, 1, 2, 0]), 2);
        assert_eq!(
            majority_material([3, 4, 0, 0, 0, 0, 0, 0]),
            3,
            "tie -> first"
        );
    }

    #[test]
    fn any_rule_downsample() {
        let mut w = two_level_world();
        mark_all_loaded(&mut w, 0);
        // A single grass voxel makes its coarse parent solid grass.
        w.set_voxel(0, IVec3::new(5, 9, -3), GRASS).unwrap();
        // A 2x2x2 block mostly stone with one dirt -> stone.
        for i in 0..8u32 {
            let o = octant(i).as_ivec3();
            let m = if i == 3 { DIRT } else { STONE };
            w.set_voxel(0, IVec3::new(20, 20, 20) + o, m).unwrap();
        }
        // A uniform brick downsamples to a uniform-filled coarse octant.
        for i in 0..512 {
            let c = crate::consts::brick_coord(i).as_ivec3();
            w.set_voxel(0, IVec3::new(-64, 0, 0) + c, DIRT).unwrap();
        }
        let n = w
            .downsample_region(0, IVec3::splat(-2), IVec3::splat(1))
            .unwrap();
        assert_eq!(n, 8, "fine window -2..2 covers coarse chunks -1..0");
        assert_eq!(w.get_voxel(1, IVec3::new(2, 4, -2)), GRASS);
        assert_eq!(w.get_voxel(1, IVec3::new(3, 4, -2)), 0);
        assert_eq!(w.get_voxel(1, IVec3::new(10, 10, 10)), STONE);
        for i in 0..64 {
            let c = IVec3::new(i & 3, (i >> 2) & 3, i >> 4);
            assert_eq!(w.get_voxel(1, IVec3::new(-32, 0, 0) + c), DIRT);
        }
        assert_eq!(w.get_voxel(1, IVec3::new(-28, 0, 0)), 0);
        // Count check: every coarse solid voxel has a solid child and vice versa.
        for z in -64..64 {
            for y in -64..64 {
                for x in -64..64 {
                    let cv = IVec3::new(x, y, z);
                    let any = (0..8).any(|o| w.get_voxel(0, cv * 2 + octant(o).as_ivec3()) != 0);
                    assert_eq!(w.get_voxel(1, cv) != 0, any, "coarse voxel {cv}");
                }
            }
        }
    }

    /// Every coarse voxel of `level` in `[lo, hi)` is solid iff one of its
    /// 8 children at `level - 1` is.
    fn assert_any_rule(w: &World, level: usize, lo: IVec3, hi: IVec3) {
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let cv = IVec3::new(x, y, z);
                    let any =
                        (0..8).any(|o| w.get_voxel(level - 1, cv * 2 + octant(o).as_ivec3()) != 0);
                    assert_eq!(w.get_voxel(level, cv) != 0, any, "L{level} voxel {cv}");
                }
            }
        }
    }

    #[test]
    fn edits_propagate_to_every_coarser_level() {
        let l = LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        };
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![l, l, l]));
        // Level 1 chunks outside level 0's footprint stand in for
        // generated (here: empty) chunks.
        mark_all_loaded(&mut w, 0);
        mark_all_loaded(&mut w, 1);
        // Ground: a stone slab with a dirt top, 0..2.5 m high, then the
        // coarse levels built from it.
        w.apply_edit(&crate::edit::Edit::Box {
            min: glam::DVec3::new(-8.0, 0.0, -8.0),
            max: glam::DVec3::new(8.0, 2.5, 8.0),
            material: STONE,
        })
        .unwrap();
        w.propagate_edit(ChunkRange {
            min: IVec3::splat(-2),
            max: IVec3::splat(1),
        })
        .unwrap();
        assert_eq!(w.get_voxel(2, IVec3::new(0, 9, 0)), STONE);
        w.dirty.clear();

        // Carve a 1.5 m sphere into the top surface across a chunk corner.
        let carve = crate::edit::Edit::Sphere {
            center: glam::DVec3::new(0.2, 2.4, -0.3),
            radius: 1.5,
            material: 0,
        };
        let range = w.apply_edit_propagated(&carve).unwrap().unwrap();
        assert_eq!(range.min, IVec3::new(-1, 0, -1));
        // Level 0: the centre is air; level 1 and 2: the any-rule holds
        // over the whole region, and the carve shows at level 1.
        assert_eq!(w.get_voxel(0, IVec3::new(3, 30, -5)), 0);
        assert_any_rule(&w, 1, IVec3::splat(-32), IVec3::splat(32));
        assert_any_rule(&w, 2, IVec3::splat(-16), IVec3::splat(16));
        assert_eq!(
            w.get_voxel(1, IVec3::new(1, 14, -3)),
            0,
            "carve visible at L1"
        );
        assert_eq!(w.get_voxel(1, IVec3::new(1, 4, -3)), STONE);
        assert_eq!(
            w.get_voxel(2, IVec3::new(0, 8, -1)),
            0,
            "carve visible at L2"
        );
        // Everything changed was marked for upload: level 0 bricks and
        // chunks in place, and at each coarse level the chunk over the
        // carve (its brick table, or its slot if it was materialised).
        assert!(!w.dirty.bricks.is_empty() && !w.dirty.chunks.is_empty());
        for level in 1..3 {
            let c = IVec3::new(0, 0, -1);
            let slot = w.levels[level].slot_of(c);
            let chunk_dirty = w
                .chunk_ref(level, c)
                .index()
                .is_some_and(|ci| w.dirty.chunks.contains(&ci));
            assert!(
                chunk_dirty || w.dirty.slot_dirty(level, slot),
                "level {level} not dirty"
            );
        }
        // A brush outside the level 0 window changes nothing.
        let far = crate::edit::Edit::Sphere {
            center: (glam::Vec3::splat(500.0)).as_dvec3(),
            radius: 1.0,
            material: 0,
        };
        assert_eq!(w.apply_edit_propagated(&far).unwrap(), None);
    }

    #[test]
    fn uniform_and_empty_fast_paths() {
        let mut w = two_level_world();
        mark_all_loaded(&mut w, 0);
        // Fill fine chunk (0,0,0) and its 7 siblings completely with stone:
        // the coarse chunk must be all uniform refs with no pool bricks.
        let e = crate::edit::Edit::Box {
            min: (glam::Vec3::ZERO).as_dvec3(),
            max: (glam::Vec3::splat(8.0)).as_dvec3(),
            material: STONE,
        };
        w.apply_edit(&e).unwrap();
        assert_eq!(w.bricks.used(), 0);
        // The fine chunks collapse into uniform sentinels.
        assert_eq!(w.chunks.used(), 0);
        assert_eq!(w.chunk_ref(0, IVec3::ONE), ChunkRef::uniform(STONE));
        w.downsample_region(0, IVec3::ZERO, IVec3::ONE).unwrap();
        assert_eq!(w.chunk_ref(1, IVec3::ZERO), ChunkRef::uniform(STONE));
        assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
        // One uniform child among empty ones gives a uniform octant.
        w.apply_edit(&crate::edit::Edit::Box {
            min: glam::DVec3::new(-4.0, 0.0, 0.0),
            max: glam::DVec3::new(0.0, 4.0, 4.0),
            material: DIRT,
        })
        .unwrap();
        assert_eq!(
            w.chunk_ref(0, IVec3::new(-1, 0, 0)),
            ChunkRef::uniform(DIRT)
        );
        w.downsample_region(0, IVec3::new(-2, 0, 0), IVec3::new(-1, 1, 1))
            .unwrap();
        assert_eq!(w.get_voxel(1, IVec3::new(-1, 0, 0)), DIRT);
        assert_eq!(w.get_voxel(1, IVec3::new(-32, 31, 31)), DIRT);
        assert_eq!(w.get_voxel(1, IVec3::new(-33, 0, 0)), 0);
        assert_eq!(w.get_voxel(1, IVec3::new(-1, 32, 0)), 0);
        // An all-empty region produces EMPTY coarse chunks.
        w.downsample_region(0, IVec3::splat(-2), IVec3::splat(-1))
            .unwrap();
        assert_eq!(w.chunk_ref(1, IVec3::splat(-1)), ChunkRef::EMPTY);
        // Unloaded children block the rebuild.
        w.evict_chunk(0, IVec3::new(-2, -2, -2));
        w.evict_chunk(1, IVec3::splat(-1));
        assert_eq!(
            w.downsample_region(0, IVec3::splat(-2), IVec3::splat(-1))
                .unwrap(),
            0
        );
        assert_eq!(w.chunk_ref(1, IVec3::splat(-1)), ChunkRef::UNLOADED);
    }
}
