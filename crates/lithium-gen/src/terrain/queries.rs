//! What the default world's stages answer outside chunk generation: the
//! blades regrowth needs, trees for the default camera, sinkhole sites.
//! Each returns nothing when its stage is not in the pipeline.

use glam::{IVec3, Vec2, Vec3, Vec3Swizzles};

use super::collapse::{self, Site};
use super::field::Fields;
use super::flora::{self, Blade};
use super::stages::{BuiltinKind, Formations, Islands};
use super::trees::{Tree, trees_in_box};
use super::water::{WaterConfig, WaterGrid};
use super::{TREE_FOOT, rivers};
use crate::pipeline::{ColumnScratch, GeneratorPipeline};

impl GeneratorPipeline {
    /// The underlying noise fields (heights etc.).
    pub fn fields(&self) -> &Fields {
        &self.terrain.fields
    }

    /// The water stage's parameters (`WaterConfig::OFF` without one).
    pub fn water(&self) -> &WaterConfig {
        &self.terrain.water
    }

    /// The river surface flow of every channel column of the level 0
    /// chunk column `(cx, cz)`: `(top water voxel, flow in m/s along x
    /// and z)`, presentation for the shader's flow scroll.
    pub fn river_flows(&self, cx: i32, cz: i32, emit: &mut dyn FnMut(IVec3, glam::Vec2)) {
        let t = &self.terrain;
        let lo = (glam::IVec2::new(cx, cz) * 64).as_vec2() / 16.0;
        let mut found = Vec::new();
        rivers::rivers_in_box(
            &t.fields,
            &t.water,
            &t.collapse,
            t.seed,
            &t.rivers,
            lo,
            lo + 4.0,
            &mut found,
        );
        let mut segs = Vec::new();
        let mut near: [Vec<u32>; 8] = Default::default();
        for r in found {
            r.segments_in_box(lo - 1.0, lo + 5.0, &mut segs);
            if segs.is_empty() {
                continue;
            }
            // Only the columns whose centre lies in the channel's box can
            // hold its water (the same columns, found 10-100x faster: a new
            // row of chunk columns cost 13 ms on the main thread).
            let (blo, bhi) = r.flow_box(&segs);
            let col = |m: f32, c: i32| ((m * 16.0 - 0.5).floor() as i32 - c * 64).clamp(0, 64);
            let (x0, x1) = (col(blo.x, cx), (col(bhi.x, cx) + 1).min(64));
            let (z0, z1) = (col(blo.y, cz), (col(bhi.y, cz) + 1).min(64));
            // Each 8 x 8 block of columns scans only the segments whose
            // channel may reach it (the same flows: 3-4 ms for a chunk
            // column a river crosses).
            let centre = |x: i32, z: i32| {
                let v = glam::IVec2::new(cx * 64 + x, cz * 64 + z);
                glam::Vec2::new((v.x as f32 + 0.5) / 16.0, (v.y as f32 + 0.5) / 16.0)
            };
            let mut row = -1;
            for z in z0..z1 {
                if z >> 3 != row {
                    row = z >> 3;
                    for b in (x0 >> 3)..((x1 + 7) >> 3) {
                        let (lo, hi) = (centre(b * 8, row * 8), centre(b * 8 + 7, row * 8 + 7));
                        r.channel_segments(&segs, lo, hi, &mut near[b as usize]);
                    }
                }
                for x in x0..x1 {
                    let v = glam::IVec2::new(cx * 64 + x, cz * 64 + z);
                    let (px, pz) = ((v.x as f32 + 0.5) / 16.0, (v.y as f32 + 0.5) / 16.0);
                    if let Some((flow, level)) = r.flow_at(&near[(x >> 3) as usize], px, pz) {
                        let top = (level * 16.0).round() as i32 - 1;
                        emit(IVec3::new(v.x, top, v.y), flow);
                    }
                }
            }
        }
    }

    /// The region landform with the largest weight at `(x, z)` metres, as
    /// an index of [`GeneratorPipeline::region_landforms`] (`None`
    /// without a region layer).
    pub fn region_landform_at(&self, x: f32, z: f32) -> Option<usize> {
        let f = &self.terrain.fields;
        let w = f.landforms.as_ref()?.region_weights(&f.relief, x, z)?.forms;
        (0..w.len()).max_by(|&a, &b| w[a].total_cmp(&w[b]).then(b.cmp(&a)))
    }

    /// The region layer's landform names (empty without one).
    pub fn region_landforms(&self) -> &[String] {
        self.terrain
            .fields
            .landforms
            .as_ref()
            .and_then(|l| l.regions())
            .map_or(&[], |r| r.names())
    }

    /// Collapsed-cavern sites whose pits reach into the `xz` box `[lo, hi]`
    /// (metres), cell order.
    pub fn sites_in_box(&self, lo: Vec2, hi: Vec2, out: &mut Vec<Site>) {
        let t = &self.terrain;
        collapse::sites_in_box(&t.fields, &t.collapse, t.seed, lo, hi, out);
    }

    /// Floating islands whose bounds meet the `xz` box `[lo, hi]`
    /// (metres): the middle of each top, cell order (none without the
    /// `islands` stage).
    pub fn island_tops_in_box(&self, lo: Vec2, hi: Vec2, out: &mut Vec<Vec3>) {
        out.clear();
        let Some(stage) = self.stage::<Islands>() else {
            return;
        };
        let mut found = Vec::new();
        let (lo, hi) = (Vec3::new(lo.x, -1e4, lo.y), Vec3::new(hi.x, 1e4, hi.y));
        stage.set.islands_in_box(&self.terrain, lo, hi, &mut found);
        out.extend(found.iter().map(|i| i.top_centre()));
    }

    /// Spires, hoodoos and arches whose bounds meet the `xz` box `[lo,
    /// hi]` (metres): the middle of each foot on the ground and its
    /// height, cell order (none without the `formations` stage).
    pub fn formations_in_box(&self, lo: Vec2, hi: Vec2, out: &mut Vec<(Vec3, f32)>) {
        out.clear();
        let Some(stage) = self.stage::<Formations>() else {
            return;
        };
        let mut found = Vec::new();
        let (lo, hi) = (Vec3::new(lo.x, -1e4, lo.y), Vec3::new(hi.x, 1e4, hi.y));
        stage.set.sites_in_box(&self.terrain, lo, hi, &mut found);
        out.extend(found.iter().map(|s| s.base()));
    }

    /// Trees whose bounds intersect `[lo, hi]` (metres), canonical order
    /// (none without the `trees` stage).
    pub fn trees_in_box(&self, lo: Vec3, hi: Vec3, out: &mut Vec<std::sync::Arc<Tree>>) {
        out.clear();
        if !self.has(BuiltinKind::Trees) {
            return;
        }
        let t = &self.terrain;
        trees_in_box(t, lo, hi, out);
        if !out.is_empty() {
            let mut sites = Vec::new();
            let reach = t.tree_extent().1;
            self.sites_in_box(lo.xz() - reach, hi.xz() + reach, &mut sites);
            out.retain(|t| {
                !sites
                    .iter()
                    .any(|s| s.blocks(t.base.x, t.base.z, TREE_FOOT))
            });
            let mut water = WaterGrid::default();
            let base = (lo.xz() * 16.0).floor().as_ivec2();
            water.find(
                &t.fields,
                &t.water,
                &t.collapse,
                t.seed,
                &t.rivers,
                base,
                1.0 / 16.0,
                reach + TREE_FOOT + (hi.xz() - lo.xz()).max_element(),
            );
            out.retain(|t| !water.blocks(t.base.x, t.base.y, t.base.z, TREE_FOOT));
        }
    }

    /// The grass blade (or flower) the generator grows on level 0 column
    /// `(gx, gz)`, if any: the value chunk generation uses for that
    /// column. `cache` keeps the columns of the last chunk column asked
    /// about (one per thread; neighbouring columns share it).
    pub fn blade_at(&self, gx: i32, gz: i32, cache: &mut ColumnScratch) -> Option<Blade> {
        let meadow = self.terrain.flora.as_ref()?;
        let base = self.columns_at(gx >> 6, gz >> 6, cache);
        flora::blade_at(
            self.terrain.seed,
            gx,
            gz,
            cache.s.cols.at(gx - base.x, gz - base.y),
            self.terrain.biomes.as_deref(),
            meadow,
        )
    }
}

#[cfg(test)]
mod river_flow_tests {
    use glam::{IVec3, Vec2};

    use crate::pipeline::GeneratorPipeline;
    use crate::terrain::rivers;

    /// Every column of the chunk column, as `river_flows` scanned it
    /// before it looked in the channel's box only.
    fn all_columns(g: &GeneratorPipeline, cx: i32, cz: i32) -> Vec<(IVec3, Vec2)> {
        let t = &g.terrain;
        let lo = (glam::IVec2::new(cx, cz) * 64).as_vec2() / 16.0;
        let mut found = Vec::new();
        rivers::rivers_in_box(
            &t.fields,
            &t.water,
            &t.collapse,
            t.seed,
            &t.rivers,
            lo,
            lo + 4.0,
            &mut found,
        );
        let mut out = Vec::new();
        let mut segs = Vec::new();
        for r in found {
            r.segments_in_box(lo - 1.0, lo + 5.0, &mut segs);
            if segs.is_empty() {
                continue;
            }
            for z in 0..64 {
                for x in 0..64 {
                    let v = glam::IVec2::new(cx * 64 + x, cz * 64 + z);
                    let (px, pz) = ((v.x as f32 + 0.5) / 16.0, (v.y as f32 + 0.5) / 16.0);
                    if let Some((flow, level)) = r.flow_at(&segs, px, pz) {
                        let top = (level * 16.0).round() as i32 - 1;
                        out.push((IVec3::new(v.x, top, v.y), flow));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn river_flows_find_what_a_full_scan_finds() {
        let g = crate::testutil::world_pipeline(1);
        let t = &g.terrain;
        let mut rivers_near = Vec::new();
        rivers::rivers_in_box(
            &t.fields,
            &t.water,
            &t.collapse,
            t.seed,
            &t.rivers,
            Vec2::splat(-800.0),
            Vec2::splat(800.0),
            &mut rivers_near,
        );
        // The chunk columns under every 8th sample of a few rivers, and
        // those beside them.
        let mut cols = std::collections::BTreeSet::new();
        for r in rivers_near.iter().take(4) {
            for s in r.samples.iter().step_by(8) {
                let c = (s.p * 16.0 / 64.0).floor().as_ivec2();
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        cols.insert((c.x + dx, c.y + dz));
                    }
                }
            }
        }
        let mut n = 0;
        for (cx, cz) in cols {
            let mut fast = Vec::new();
            g.river_flows(cx, cz, &mut |v, f| fast.push((v, f)));
            assert_eq!(fast, all_columns(&g, cx, cz), "chunk column {cx}, {cz}");
            n += fast.len();
        }
        assert!(n > 1000, "rivers in the test area: {n} columns");
    }
}
