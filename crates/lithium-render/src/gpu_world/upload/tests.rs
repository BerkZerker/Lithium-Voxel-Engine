//! Upload tests against a CPU model of the GPU buffers.

use glam::{IVec3, UVec3};
use lithium_core::object::pack_dense;
use lithium_core::refs::BrickRefKind;
use lithium_core::{ChunkRef, LevelConfig, PackedChunk, WorldConfig};

use super::*;
use crate::gpu_world::{REF_EMPTY_FAR, chunk_ref_of_gpu_entry};

fn runs(indices: &[u32], stride: u64, budget: u64) -> (Vec<(u32, u32)>, usize, u64) {
    let mut b = Budget::new(budget, None);
    let mut out = Vec::new();
    let n = plan_runs(indices, stride, &mut b, |a, z| out.push((a, z)));
    (out, n, budget.saturating_sub(b.spent()))
}

#[test]
fn a_budget_below_one_entry_still_writes_one_entry_per_call() {
    // A budget smaller than one `ChunkData` (or one byte) must still plan
    // one entry, or pending chunks would wait forever.
    let stride = size_of::<ChunkData>() as u64;
    for budget in [1, size_of::<Brick>() as u64] {
        let mut pending: Vec<u32> = vec![0, 1, 2, 7, 30, 31, 100];
        let mut planned = Vec::new();
        while !pending.is_empty() {
            let (r, n, _) = runs(&pending, stride, budget);
            assert_eq!(n, 1, "budget {budget}: one entry per call");
            assert_eq!(r, vec![(pending[0], pending[0])]);
            planned.push(pending[0]);
            pending.drain(..n);
        }
        assert_eq!(planned, vec![0, 1, 2, 7, 30, 31, 100]);
    }
    // A budget that fits one entry plans exactly as before.
    let (r, n, left) = runs(&[0, 1, 2, 7], stride, stride + 1);
    assert_eq!((r, n, left), (vec![(0, 0)], 1, 1));
}

#[test]
fn a_spent_deadline_still_writes_one_run_per_frame() {
    let mut b = Budget::new(1 << 20, Some(std::time::Instant::now()));
    let mut out = Vec::new();
    let n = plan_runs(&[1, 2, 40, 80], 4, &mut b, |a, z| out.push((a, z)));
    assert_eq!((out, n), (vec![(1, 2)], 2));
    assert!(b.out_of_time());
}

#[test]
fn runs_merge_gaps_and_respect_budget() {
    let (r, n, _) = runs(&[1, 2, 3, 7, 30, 31, 100], 4, 1 << 20);
    assert_eq!(r, vec![(1, 7), (30, 31), (100, 100)]);
    assert_eq!(n, 7);
    // Budget of 4 entries: a run never spans more entries than the
    // budget allows, so 1..=7 is cut into 1..=3 and 7.
    let (r, n, left) = runs(&[1, 2, 3, 7, 30], 4, 16);
    assert_eq!(r, vec![(1, 3), (7, 7)]);
    assert_eq!(n, 4);
    assert_eq!(left, 0);
    // Below one entry: still one entry per call.
    let (r, n, _) = runs(&[1, 2, 3], 4, 3);
    assert_eq!((r, n), (vec![(1, 1)], 1));
    let mut v = vec![1, 5];
    merge_sorted(&mut v, &[0, 5, 9]);
    assert_eq!(v, vec![0, 1, 5, 9]);
}

/// What the GPU holds, written only through [`UploadSink`].
#[derive(Default)]
struct Model {
    bricks: Vec<Brick>,
    chunks: Vec<ChunkData>,
    tables: Vec<u32>,
    materials: Vec<GpuMaterial>,
    material_writes: u32,
    attr_index: Vec<u32>,
    chunk_boxes: Vec<u32>,
    chunk_sway: Vec<super::ChunkSwayMasks>,
    sway_owner: Vec<u32>,
    attr_pages: Vec<u32>,
}

fn put<T: Copy>(v: &mut Vec<T>, first: u32, data: &[T], fill: T) {
    let end = first as usize + data.len();
    if v.len() < end {
        v.resize(end, fill);
    }
    v[first as usize..end].copy_from_slice(data);
}

impl UploadSink for Model {
    fn bricks(&mut self, first: u32, data: &[Brick]) {
        put(&mut self.bricks, first, data, Brick::EMPTY);
    }
    fn chunks(&mut self, first: u32, data: &[ChunkData]) {
        put(&mut self.chunks, first, data, ChunkData::EMPTY);
    }
    fn table(&mut self, first: u32, data: &[u32]) {
        put(&mut self.tables, first, data, ChunkRef::UNLOADED.0);
    }
    fn materials(&mut self, data: &[GpuMaterial]) {
        self.materials = data.to_vec();
        self.material_writes += 1;
    }
    fn attr_index(&mut self, first: u32, data: &[u32]) {
        put(
            &mut self.attr_index,
            first,
            data,
            lithium_core::attr::ATTR_NONE,
        );
    }
    fn attr_pages(&mut self, first: u32, data: &[u32]) {
        put(
            &mut self.attr_pages,
            first * ATTR_PAGE_WORDS as u32,
            data,
            0xDEAD_BEEF,
        );
    }
    fn chunk_boxes(&mut self, first: u32, data: &[u32]) {
        put(&mut self.chunk_boxes, first, data, 0xDEAD_BEEF);
    }
}

impl super::SwaySink for Model {
    fn chunk_sway(&mut self, first: u32, data: &[super::ChunkSwayMasks]) {
        put(&mut self.chunk_sway, first, data, Default::default());
    }
    fn sway_pack(&mut self, _first: u32, _data: &[[u32; 2]]) {}
    fn sway_rest_index(&mut self, _first: u32, _data: &[u32]) {}
    fn sway_owner(&mut self, first: u32, data: &[u32]) {
        put(
            &mut self.sway_owner,
            first,
            data,
            crate::gpu_world::sway::SWAY_NONE,
        );
    }
    fn sway_chunk(&mut self, _first: u32, _data: &[[i32; 4]]) {}
    fn sway_sig_dirty(&mut self, _first: u32, _count: u32) {}
}

/// The receiving bricks the model's owners name, sorted, after checking
/// they are exactly the empty bricks the receive masks name in the chunks
/// the sway's tables place (each once).
fn receivers(s: &UploadState, m: &Model, world: &World) -> Vec<u32> {
    let base = world.bricks.capacity() as usize;
    let mut got: Vec<u32> = m
        .sway_owner
        .iter()
        .skip(base)
        .copied()
        .filter(|&o| o != crate::gpu_world::sway::SWAY_NONE)
        .collect();
    got.sort_unstable();
    let mut want = Vec::new();
    for table in s.sway.window_tables() {
        for &e in table {
            if e & 0x8000_0000 != 0 {
                continue;
            }
            let r = m.chunk_sway.get(e as usize).copied().unwrap_or_default();
            let occ = m.chunks[e as usize].brick_occupancy;
            for bi in 0..512u32 {
                let (z, b) = ((bi >> 6) as usize, bi & 63);
                if ((r.blade[z] | r.tree[z]) & !occ[z]) >> b & 1 != 0 {
                    want.push(e << 9 | bi);
                }
            }
        }
    }
    want.sort_unstable();
    assert_eq!(got, want, "receiving bricks");
    got
}

/// A mixed chunk whose voxels depend on `seed` (128 mixed bricks).
fn chunk(seed: u8) -> PackedChunk {
    pack_dense(|v| {
        let pattern = (v.x + v.y * 3 + v.z * 7 + seed as i32).rem_euclid(5) == 0;
        if v.y < 16 && pattern { 1 + seed } else { 0 }
    })
}

fn world() -> World {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(2, 1, 2),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for (i, c) in coords.into_iter().enumerate() {
        w.insert_packed(0, c, &chunk(i as u8)).unwrap();
    }
    w
}

/// The GPU never follows a table entry to a chunk, or a chunk to a brick,
/// whose contents differ from the CPU's.
fn assert_consistent(m: &Model, w: &World, s: &UploadState, frame: u32) {
    for (li, l) in w.levels.iter().enumerate() {
        let off = s.table_offsets[li] as usize;
        for &raw in &m.tables[off..off + l.table.len()] {
            let Some(c) = ChunkRef(raw).index() else {
                continue;
            };
            let gpu = &m.chunks[c as usize];
            assert!(
                *gpu == w.chunks.as_slice()[c as usize],
                "frame {frame}: table references chunk {c} with stale contents"
            );
            let bx = lithium_core::raycast::bounds::BrickBox::of_mask(&gpu.brick_occupancy);
            assert_eq!(
                m.chunk_boxes.get(c as usize).copied(),
                Some(lithium_core::raycast::bounds::pack_brick_box(bx)),
                "frame {frame}: chunk {c} has a stale tight brick box"
            );
            for r in gpu.bricks {
                if let BrickRefKind::Pool(b) = r.kind() {
                    assert!(
                        m.bricks[b as usize] == w.bricks.as_slice()[b as usize],
                        "frame {frame}: chunk {c} shows brick {b} with another chunk's voxels"
                    );
                }
            }
        }
    }
}

#[test]
fn recycled_bricks_never_show_through_stale_tables() {
    // Evict a chunk and insert another whose bricks reuse its pool indices,
    // then upload with a budget of a few bricks per frame.
    let mut w = world();
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    assert_consistent(&m, &w, &s, 0);

    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    w.evict_chunk(0, coords[0]);
    w.evict_chunk(0, coords[1]);
    w.insert_packed(0, coords[1], &chunk(9)).unwrap();
    w.insert_packed(0, coords[0], &chunk(7)).unwrap();
    // A few bricks, and at least one chunk so chunks can make progress.
    let budget = (size_of::<ChunkData>() + 2 * size_of::<Brick>()) as u64;
    let mut frames = 0;
    let mut masked_frames = 0;
    loop {
        frames += 1;
        let st = s.upload(&mut m, &mut w, budget);
        assert_consistent(&m, &w, &s, frames);
        masked_frames += s.masked_levels[0] as u32;
        if st.pending_bricks == 0 && st.pending_chunks == 0 {
            break;
        }
        assert!(frames < 1000, "upload never finished");
    }
    assert!(frames > 10 && masked_frames > 0, "the budget deferred work");
    // Once everything landed the GPU tables equal the CPU's, unmasked
    // (EMPTY entries may carry their chunk distance).
    let gpu: Vec<ChunkRef> = m.tables[..w.levels[0].table.len()]
        .iter()
        .map(|&e| crate::gpu_world::chunk_ref_of_gpu_entry(e))
        .collect();
    assert_eq!(gpu, w.levels[0].table);
    assert!(!s.masked_levels[0]);
}

#[test]
fn a_one_byte_budget_still_lands_every_chunk() {
    // A budget below one `ChunkData` must not leave chunks pending forever.
    let mut w = world();
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    w.evict_chunk(0, coords[0]);
    w.insert_packed(0, coords[0], &chunk(7)).unwrap();
    let mut frames = 0;
    loop {
        frames += 1;
        let st = s.upload(&mut m, &mut w, 1);
        assert_consistent(&m, &w, &s, frames);
        if st.pending_bricks == 0 && st.pending_chunks == 0 {
            break;
        }
        assert!(frames < 10_000, "upload never finished");
    }
    assert!(frames > 1, "the budget deferred work");
    let gpu: Vec<ChunkRef> = m.tables[..w.levels[0].table.len()]
        .iter()
        .map(|&e| crate::gpu_world::chunk_ref_of_gpu_entry(e))
        .collect();
    assert_eq!(gpu, w.levels[0].table);
}

#[test]
fn runtime_palette_changes_reach_the_gpu() {
    // A material registered after the first upload is uploaded by the dirty
    // path, once.
    let mut w = world();
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    assert_eq!(m.material_writes, 1);
    s.upload(&mut m, &mut w, u64::MAX);
    assert_eq!(m.material_writes, 1, "unchanged palette is not re-sent");
    let mat = GpuMaterial::diffuse([0.25, 0.5, 0.75]);
    let id = w
        .register_material("test blue", mat, Default::default())
        .unwrap();
    let st = s.upload(&mut m, &mut w, u64::MAX);
    assert_eq!(m.material_writes, 2);
    assert!(st.writes >= 1);
    assert!(m.materials[id as usize] == mat);
}

#[test]
fn tree_leaves_take_the_pack_transmission_unless_they_set_one() {
    // Opaque tree leaves without a transmission of their own take the
    // pack's; trunks, other foliage and a leaf with its own keep theirs.
    use lithium_core::materials::{FLAG_FOLIAGE, FLAG_TREE};
    let mut w = world();
    let with = |flags, transmission| GpuMaterial {
        flags,
        transmission,
        ..GpuMaterial::diffuse([0.2, 0.4, 0.1])
    };
    let mut reg = |name, m| w.register_material(name, m, Default::default()).unwrap() as usize;
    let leaf = reg("test leaf", with(FLAG_FOLIAGE | FLAG_TREE, 0.0));
    let own = reg("test thin leaf", with(FLAG_FOLIAGE | FLAG_TREE, 0.7));
    let trunk = reg("test trunk", with(FLAG_TREE, 0.0));
    let grass = reg("test grass", with(FLAG_FOLIAGE, 0.0));
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    assert_eq!(m.materials[leaf].transmission, 0.0);
    s.tree_transmission = 0.5;
    s.upload(&mut m, &mut w, u64::MAX);
    assert_eq!(m.material_writes, 2, "a new value sends the palette again");
    assert_eq!(m.materials[leaf].transmission, 0.5);
    assert_eq!(m.materials[own].transmission, 0.7);
    assert_eq!(m.materials[trunk].transmission, 0.0);
    assert_eq!(m.materials[grass].transmission, 0.0);
    assert!(s.palette_transmits);
    s.upload(&mut m, &mut w, u64::MAX);
    assert_eq!(m.material_writes, 2, "an unchanged value is not re-sent");
    // The world's palette is left as it was.
    assert_eq!(w.materials.get(leaf as u8).transmission, 0.0);
}

#[test]
fn full_upload_slices_land_at_their_indices() {
    // More bricks than one upload slice: every slice lands where it
    // belongs (an offset of `i * SLICE / size` instead of
    // `i * (SLICE / size)` shifted the later slices).
    let mut w = world();
    let per = UPLOAD_ALL_SLICE / size_of::<Brick>();
    let mut b = Brick::EMPTY;
    for i in 0..(3 * per + 7) {
        b.set_index(0, (i % 250) as u8 + 1);
        b.set_index(1, (i / 250 % 250) as u8 + 1);
        w.bricks.alloc_with(b).unwrap();
    }
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    assert!(m.bricks == w.bricks.as_slice());
}

/// Attribute pages and the per-slot index stay consistent with the CPU
/// through writes, reallocation, eviction and slot recycling, also with
/// a budget of one page and a few bricks per frame: wherever the GPU
/// table reaches a pool brick, its `attr_index` entry names the page of
/// that brick's coordinate (or none) and the page holds its values.
#[test]
fn attribute_pages_follow_bricks_through_recycling() {
    use lithium_core::attr::ATTR_NONE;
    let mut w = world();
    let layer = w.register_attribute_layer("heat").unwrap();
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    let check = |m: &Model, w: &World, frame: u32| {
        for l in &w.levels {
            for c in l.window_coords() {
                for bi in 0..512 {
                    let BrickRefKind::Pool(slot) = w.brick_ref(0, c, bi).kind() else {
                        continue;
                    };
                    let want = w.attr_page_of_slot(slot);
                    let got = m
                        .attr_index
                        .get(slot as usize)
                        .copied()
                        .unwrap_or(ATTR_NONE);
                    assert_eq!(got, want, "frame {frame}: slot {slot}");
                    if want != ATTR_NONE {
                        let mut page = [0u32; ATTR_PAGE_WORDS];
                        w.attributes.page_words(want, &mut page);
                        let at = want as usize * ATTR_PAGE_WORDS;
                        assert_eq!(&m.attr_pages[at..at + ATTR_PAGE_WORDS], &page[..]);
                    }
                }
            }
        }
    };
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    let solid: Vec<IVec3> = (0..64)
        .flat_map(|i| {
            let c = coords[i % coords.len()];
            (0..512).map(move |j| (c << 6) + IVec3::new(j % 64, (j / 64) % 16, i as i32))
        })
        .filter(|&v| w.get_voxel(0, v) != 0)
        .step_by(97)
        .take(40)
        .collect();
    for (i, &v) in solid.iter().enumerate() {
        w.set_attribute(layer, v, 1000 + i as u32).unwrap();
    }
    assert!(
        w.attributes.page_count() > 10,
        "{}",
        w.attributes.page_count()
    );
    let budget = (PAGE_BYTES as usize + 3 * size_of::<Brick>()) as u64;
    let drain = |s: &mut UploadState, m: &mut Model, w: &mut World| {
        for frame in 0..10_000 {
            let st = s.upload(m, w, budget);
            if st.pending_bricks == 0 && st.pending_chunks == 0 && s.pending_pages.is_empty() {
                check(m, w, frame);
                return;
            }
        }
        panic!("upload never finished");
    };
    drain(&mut s, &mut m, &mut w);
    // Evict one chunk (its pages drop) and insert another whose bricks
    // reuse the freed slots.
    w.evict_chunk(0, coords[0]);
    w.insert_packed(0, coords[0], &chunk(11)).unwrap();
    drain(&mut s, &mut m, &mut w);
    for &v in &solid {
        if v >> 6i32 == coords[0] {
            assert_eq!(w.attribute(layer, v), None);
        }
    }
    // Write again and reallocate bricks by editing them.
    for &v in solid.iter().step_by(3) {
        if w.get_voxel(0, v) != 0 {
            w.set_attribute(layer, v, 7).unwrap();
            w.set_voxel(0, v + IVec3::X, 0).unwrap();
        }
    }
    drain(&mut s, &mut m, &mut w);
}

/// EMPTY entries of the GPU tables carry the Chebyshev distance to the
/// nearest non-empty chunk of the window, and the cube that distance
/// promises is empty in the CPU table.
#[test]
fn gpu_tables_carry_exact_chunk_distances() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(10, 4, 9),
        max_trace_distance: f32::INFINITY,
    }]));
    let mut d = Default::default();
    w.recenter_level(0, IVec3::new(3, -1, 7), &mut d).unwrap();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for (i, &c) in coords.iter().enumerate() {
        let slot = w.levels[0].slot_of(c);
        w.levels[0].table[slot] = if i % 37 == 5 {
            ChunkRef::UNLOADED
        } else {
            ChunkRef::EMPTY
        };
    }
    w.insert_packed(0, coords[100], &chunk(3)).unwrap();
    let mut m = Model::default();
    let mut s = UploadState::new(&w);
    s.upload_all(&mut m, &mut w);
    let l = &w.levels[0];
    let mut far = 0;
    for &c in &coords {
        let e = m.tables[l.slot_of(c)];
        let truth = coords
            .iter()
            .filter(|&&o| l.table[l.slot_of(o)] != ChunkRef::EMPTY)
            .map(|&o| (c - o).abs().max_element())
            .min()
            .unwrap();
        if l.table[l.slot_of(c)] != ChunkRef::EMPTY {
            assert_eq!(e, l.table[l.slot_of(c)].0);
        } else if truth >= 2 {
            assert_eq!(e, crate::gpu_world::REF_EMPTY_FAR | truth as u32, "{c}");
            far += 1;
        } else {
            assert_eq!(e, ChunkRef::EMPTY.0);
        }
    }
    assert!(far > 20, "few distant empty chunks: {far}");
}

/// A table rebuilt only where its slots changed (and its distances
/// recomputed only when its `EMPTY` cells changed) equals a whole upload of
/// the same world, through streaming, edits, uniform translucent and
/// foliage chunks, budgeted (masked) frames and window moves.
#[test]
fn patched_tables_match_whole_uploads() {
    patched_tables_match(0x7AB1E, 0, false);
}

/// The same with sparse chunks (far distances, which a move changes), moves
/// of every direction and length, and with and without level 0's simulation
/// margin (its outer ring untraced: a moved window's margin moves with it).
#[test]
fn patched_tables_with_a_margin_match_whole_uploads() {
    patched_tables_match(0x3A26, 1, true);
    patched_tables_match(0x51F7, 0, true);
}

fn patched_tables_match(seed: u64, margin: u32, sparse: bool) {
    use lithium_core::testutil::mat::{GRASS_BLADE, STONE, WATER};
    let mut rng = seed;
    let dims = if sparse {
        UVec3::new(11, 5, 10)
    } else {
        UVec3::new(7, 5, 6)
    };
    let level = LevelConfig {
        dims,
        max_trace_distance: f32::INFINITY,
    };
    let mut config = WorldConfig::from_levels(vec![level, level]);
    config.sim_margin = margin;
    let mut w = lithium_core::testutil::world(config);
    let mut d = Default::default();
    let mut centre = IVec3::new(2, -1, 3);
    for li in 0..2 {
        w.recenter_level(li, centre, &mut d).unwrap();
    }
    let uniform = |m: u8| pack_dense(|_| m);
    let blades = pack_dense(|v| if v.y < 3 { GRASS_BLADE } else { 0 });
    let fill = |w: &mut World, rng: &mut u64, li: usize, c: IVec3| {
        let p = match next(rng) % 6 {
            0 => uniform(0),
            1 => uniform(STONE),
            2 => uniform(WATER),
            3 => blades.clone(),
            _ => chunk((next(rng) % 7) as u8),
        };
        w.insert_packed(li, c, &p).unwrap();
    };
    for li in 0..2 {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            let fill_it = if !sparse {
                !next(&mut rng).is_multiple_of(3)
            } else {
                next(&mut rng).is_multiple_of(40)
            };
            if fill_it {
                fill(&mut w, &mut rng, li, c);
            } else if sparse {
                // Air: `EMPTY`, not `UNLOADED` (which counts as occupied).
                w.insert_packed(li, c, &uniform(0)).unwrap();
            }
        }
    }
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    let mut patched = 0;
    let mut received = 0;
    let mut bounded = 0;
    for frame in 0..120 {
        let moved = next(&mut rng).is_multiple_of(if sparse { 3 } else { 10 });
        if moved {
            // Move the windows: the vacated slots are unloaded.
            centre += if !sparse {
                IVec3::new(1, 0, -1)
            } else {
                let mut step = || (next(&mut rng) % 5) as i32 - 2;
                IVec3::new(step(), step(), step())
            };
            for li in 0..2 {
                w.recenter_level(li, centre >> li as i32, &mut d).unwrap();
            }
        } else {
            for _ in 0..1 + next(&mut rng) % 6 {
                let li = (next(&mut rng) % 2) as usize;
                let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
                let c = coords[(next(&mut rng) % coords.len() as u64) as usize];
                match next(&mut rng) % 3 {
                    0 => w.evict_chunk(li, c),
                    _ => {
                        if w.levels[li].chunk_ref(c) == ChunkRef::UNLOADED {
                            fill(&mut w, &mut rng, li, c);
                        } else if let Some(v) = (0..64)
                            .map(|i| (c << 6) + IVec3::new(i % 8 * 8 + 1, 1, i / 8 * 8 + 1))
                            .find(|&v| w.get_voxel(li, v) != 0)
                        {
                            w.set_voxel(li, v, 0).unwrap();
                        }
                    }
                }
            }
        }
        let budget = if next(&mut rng).is_multiple_of(4) {
            (size_of::<ChunkData>() + 4 * size_of::<Brick>()) as u64
        } else {
            u64::MAX
        };
        s.upload(&mut m, &mut w, budget);
        if !s.pending_chunks.is_empty() || !s.pending_bricks.is_empty() {
            continue;
        }
        patched += !moved as u32;
        let mut whole = UploadState::new(&w);
        let mut wm = Model::default();
        let mut wc = w.clone();
        whole.upload_all(&mut wm, &mut wc);
        // The model holds what was written: the last level's reserved
        // range past its table is never.
        let n = m.tables.len().min(wm.tables.len());
        assert!(n <= s.table_slots() as usize);
        // The same entries, but an `EMPTY` one's distance may be a lower
        // bound until refined.
        let k = |e: u32| {
            if (REF_EMPTY_FAR..ChunkRef::UNLOADED.0).contains(&e) {
                e - REF_EMPTY_FAR
            } else {
                0
            }
        };
        for (i, (&a, &b)) in m.tables[..n].iter().zip(&wm.tables[..n]).enumerate() {
            let empty = |e| chunk_ref_of_gpu_entry(e) == ChunkRef::EMPTY;
            assert!(
                a == b || (empty(a) && empty(b) && k(a) <= k(b)),
                "frame {frame} slot {i}: {a:#x}, whole {b:#x}"
            );
        }
        bounded += (m.tables[..n] != wm.tables[..n]) as u32;
        assert_eq!(s.table_tops, whole.table_tops, "frame {frame}");
        assert_eq!(
            s.census.level_counts(),
            whole.census.level_counts(),
            "frame {frame}"
        );
        assert_eq!(
            s.sway.window_tables(),
            whole.sway.window_tables(),
            "frame {frame}"
        );
        for &e in s.sway.window_tables().iter().flatten() {
            if e & 0x8000_0000 == 0 {
                let r = |m: &Model| m.chunk_sway.get(e as usize).copied().unwrap_or_default();
                assert_eq!(r(&m), r(&wm), "receive masks, frame {frame}");
            }
        }
        let r = receivers(&s, &m, &w);
        assert_eq!(r, receivers(&whole, &wm, &wc), "frame {frame}");
        received += r.len();
        // Uploads with nothing new refine a level each (or bounds pile up
        // over further frames).
        if next(&mut rng).is_multiple_of(2) {
            for _ in 0..w.levels.len() {
                s.upload(&mut m, &mut w, u64::MAX);
            }
            assert_eq!(m.tables[..n], wm.tables[..n], "refined, frame {frame}");
        }
    }
    assert!(patched > 40, "few patched frames: {patched}");
    assert!(!sparse || bounded > 5, "few bounded frames: {bounded}");
    let fewest = if sparse { 0 } else { 1000 };
    assert!(received > fewest, "few receiving bricks: {received}");
}

/// A splitmix64 step (the tests' own random numbers).
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `look.toml` `[water] clarity` divides liquids' absorption and
/// scattering on the GPU's palette only, and a change sends the palette
/// again.
#[test]
fn clarity_scales_liquids_on_the_gpus_palette_only() {
    let mut w = world();
    let water = w.materials.id_of("water").expect("water") as usize;
    let stone = w.materials.id_of("stone").expect("stone") as usize;
    let mut s = UploadState::new(&w);
    let mut m = Model::default();
    s.upload_all(&mut m, &mut w);
    assert_eq!(
        m.materials,
        w.materials.as_slice(),
        "clarity 1: the world's own"
    );
    s.liquid_clarity = 2.0;
    s.upload(&mut m, &mut w, u64::MAX);
    let (cpu, gpu) = (&w.materials.as_slice()[water], &m.materials[water]);
    assert_eq!(gpu.absorption, cpu.absorption.map(|a| a / 2.0));
    assert_eq!(gpu.scattering, cpu.scattering.map(|a| a / 2.0));
    assert_eq!(m.materials[stone], w.materials.as_slice()[stone]);
}
