//! Foliage reach against a pack's generated forest: how far each
//! leaf lies from the wood of its tree, counted in steps through foliage
//! (simulation-math §9c). The example pack's trees keep every leaf within
//! its material's `foliage_reach`, so no intact generated tree loses one.
//! The ignored tuning aid prints the distances for any pack:
//! `cargo test -p lithium-content --test foliage_reach -- --ignored
//! --nocapture` (`LITHIUM_TEST_PACK=<dir>` reads another pack).

use std::collections::{BTreeMap, HashMap, VecDeque};

use glam::IVec3;
use lithium_content::ContentPack;
use lithium_core::ChunkKind;
use lithium_core::materials::{FLAG_BLADE, FLAG_FOLIAGE, FLAG_TREE};
use lithium_gen::GeneratorRegistry;
use lithium_gen::builder::ChunkBuilder;

/// Chunks per horizontal axis of a patch, and vertical.
const SPAN: i32 = 6;
const TALL: i32 = 5;

/// The leaves of a patch and their wood distances.
struct Patch {
    /// Leaf voxels (tree foliage) away from the patch's edges, with
    /// their material.
    leaves: Vec<(IVec3, u8)>,
    /// Wood distance per leaf voxel (absent: no path).
    dist: HashMap<IVec3, u32>,
}

fn is_leaf(pack: &ContentPack, m: u8) -> bool {
    let f = pack.materials.get(m).flags;
    m != 0 && f & (FLAG_FOLIAGE | FLAG_TREE | FLAG_BLADE) == FLAG_FOLIAGE | FLAG_TREE
}

fn is_wood(pack: &ContentPack, m: u8) -> bool {
    let f = pack.materials.get(m).flags;
    m != 0 && f & (FLAG_FOLIAGE | FLAG_TREE) == FLAG_TREE
}

/// Generate the patch around `(px, pz)` metres for `seed` and measure it
/// with 26 neighbours (`diag`) or 6.
fn patch(pack: &ContentPack, seed: u64, px: f32, pz: f32, diag: bool) -> Patch {
    let g = pack
        .pipeline(seed, &GeneratorRegistry::new())
        .expect("pipeline");
    let ground = g.height_at(px, pz);
    let base = IVec3::new(
        (px * 16.0) as i32 >> 6,
        ((ground * 16.0) as i32 >> 6) - 1,
        (pz * 16.0) as i32 >> 6,
    );
    let mut vox: HashMap<IVec3, u8> = HashMap::new();
    let mut b = ChunkBuilder::new();
    for cz in 0..SPAN {
        for cy in 0..TALL {
            for cx in 0..SPAN {
                let c = base + IVec3::new(cx, cy, cz);
                b.clear();
                if g.generate_box(0, c * 64, &mut b) != ChunkKind::Mixed {
                    continue;
                }
                for z in 0..64 {
                    for y in 0..64 {
                        for x in 0..64 {
                            let m = b.get(x, y, z);
                            if is_leaf(pack, m) || is_wood(pack, m) {
                                let v = c * 64 + IVec3::new(x as i32, y as i32, z as i32);
                                vox.insert(v, m);
                            }
                        }
                    }
                }
            }
        }
    }
    let mut dist: HashMap<IVec3, u32> = HashMap::new();
    let mut q = VecDeque::new();
    let mut wood: Vec<IVec3> = vox
        .iter()
        .filter(|&(_, &m)| is_wood(pack, m))
        .map(|(&v, _)| v)
        .collect();
    wood.sort_unstable_by_key(|v| (v.z, v.y, v.x));
    for v in wood {
        dist.insert(v, 0);
        q.push_back(v);
    }
    while let Some(v) = q.pop_front() {
        let d = dist[&v];
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let o = IVec3::new(dx, dy, dz);
                    let n = o.abs().element_sum();
                    if n == 0 || (!diag && n > 1) {
                        continue;
                    }
                    let w = v + o;
                    if vox.get(&w).is_some_and(|&m| is_leaf(pack, m)) && !dist.contains_key(&w) {
                        dist.insert(w, d + 1);
                        q.push_back(w);
                    }
                }
            }
        }
    }
    // Trees cut by the patch's edges are left out.
    let lo = base * 64 + 64;
    let hi = (base + IVec3::new(SPAN, TALL, SPAN)) * 64 - 64;
    let leaves = vox
        .into_iter()
        .filter(|&(v, m)| is_leaf(pack, m) && v.cmpge(lo).all() && v.cmplt(hi).all())
        .collect();
    Patch { leaves, dist }
}

/// Every generated leaf of the example pack lies within its material's
/// reach of wood (simulation-math §9c: the farthest is 18-19 steps).
#[test]
fn example_trees_keep_every_leaf_within_reach() {
    let pack = ContentPack::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/example"),
    )
    .expect("example pack");
    let p = patch(&pack, 1, 0.0, 0.0, true);
    assert!(p.leaves.len() > 10_000, "a forest: {}", p.leaves.len());
    for &(v, m) in &p.leaves {
        let reach = pack.materials.physics(m).foliage_reach;
        assert!(reach > 0, "leaf material {m} has a reach");
        let d = p.dist.get(&v).copied();
        assert!(d.is_some_and(|d| d <= reach as u32), "{v}: {d:?} > {reach}");
    }
}

#[test]
#[ignore = "tuning aid: prints the distance of generated leaves from their wood"]
fn report_generated_leaf_reach() {
    let pack = match std::env::var("LITHIUM_TEST_PACK") {
        Ok(dir) => ContentPack::load(std::path::Path::new(&dir)).expect("pack loads"),
        Err(_) => ContentPack::load(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/example"),
        )
        .expect("example pack"),
    };
    for seed in [1u64, 7, 42] {
        for (px, pz) in [(0.0f32, 0.0f32), (300.0, -200.0), (-500.0, 700.0)] {
            for diag in [false, true] {
                let p = patch(&pack, seed, px, pz, diag);
                let mut lost: BTreeMap<u8, u64> = BTreeMap::new();
                let mut hist = [0u64; 9];
                let mut max = 0;
                for &(v, m) in &p.leaves {
                    match p.dist.get(&v) {
                        Some(&d) => {
                            max = max.max(d);
                            hist[(d as usize / 4).min(8)] += 1;
                        }
                        None => *lost.entry(m).or_default() += 1,
                    }
                }
                println!(
                    "seed {seed} at ({px}, {pz}) {}: {} leaves, max {max}, unreached {}, by 4s {hist:?}",
                    if diag { "26-conn" } else { "6-conn" },
                    p.leaves.len(),
                    lost.values().sum::<u64>(),
                );
                for (m, n) in lost {
                    println!("  unreached {}: {n}", pack.materials.name(m).unwrap_or("?"));
                }
            }
        }
    }
}
