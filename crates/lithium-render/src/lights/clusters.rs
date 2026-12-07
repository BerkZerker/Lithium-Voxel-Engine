//! Light clusters: the light list gathered into torches and 8-voxel cubes.
//! A torch's head (its `FLAG_FLICKER` voxels) is one cluster, found by
//! walking to its anchor ([`flicker_anchor`]), and its voxels share one
//! flicker seed: a table of 4-voxel cells to seeds ([`build_table`]) gives
//! a light sample its torch's seed in the shaders, and `shade.wgsl` walks
//! to the same anchor for the head's own glow, so each torch wavers on its
//! own and the head, its light and its bloom waver together. Other
//! emitters gather per 8-voxel cube.
//!
//! Each frame the torches nearest the camera and the clusters nearest
//! each dynamic object go to the shaders ([`GpuCluster`], with (cluster,
//! object) pairs, in `LightParams`): a static face blends its torches'
//! flickers by their shares of its baked light, and loses the share of a
//! cluster a dynamic object stands in front of (`emissive.wgsl`
//! `baked_emitters`).

use std::collections::BTreeMap;

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, Vec3};
use lithium_core::World;

use super::GpuLight;
use crate::passes::cache::pcg_hash;

/// Most steps the anchor walk takes along one axis (WGSL twin:
/// `FLICKER_WALK` in `world.wgsl`).
pub(super) const FLICKER_WALK: i32 = 16;
/// Slots of the flicker seed table, a power of two; it holds at most half
/// that many torch cells (eight per torch at most).
pub const FLICKER_SLOTS: usize = 1 << 14;
/// Slots probed for a cell (WGSL twin: `FLICKER_PROBES` in
/// `light_list.wgsl`).
pub(super) const FLICKER_PROBES: usize = 8;
/// Knots per unit of the flicker clock of the flicker's two noise octaves
/// (WGSL twin: `FLICKER_KNOTS` in `common.wgsl`).
pub(super) const FLICKER_KNOTS: [f32; 2] = [2.0, 5.2];
/// The octaves' weights (WGSL twin: `FLICKER_WEIGHTS`).
pub(super) const FLICKER_WEIGHTS: [f32; 2] = [0.65, 0.35];
/// Gain giving the value noise the swing of the sine pair it replaced
/// (WGSL twin: `FLICKER_GAIN`).
pub(super) const FLICKER_GAIN: f32 = 1.4;
/// Most clusters a frame (WGSL twin: `MAX_CLUSTERS` in
/// `light_list.wgsl`; a shader's bit mask holds them).
pub const MAX_CLUSTERS: usize = 32;
/// Most (cluster, object) pairs a frame (WGSL twin: `MAX_PAIRS`).
pub const MAX_PAIRS: usize = 64;
/// [`GpuCluster::flags`]: its flicker blends into the baked light near
/// it (WGSL twin: `CLUSTER_FLICKER`).
pub const CLUSTER_FLICKER: u32 = 1;
/// [`GpuCluster::flags`]: a flame, whose light comes from `flame_glow`
/// past its voxels (WGSL twin: `CLUSTER_FLAME`).
pub const CLUSTER_FLAME: u32 = 2;

/// Edge of the cube other emitters gather in, level 0 voxels.
const CUBE: i32 = 8;
/// Torches nearest the camera whose flicker the baked light blends.
const MAX_TORCHES: usize = 24;
/// Dynamic objects that shadow clusters, nearest the camera first.
const MAX_MOVERS: usize = 16;
/// Clusters shadowed per dynamic object, the brightest at it first.
const PER_MOVER: usize = 4;
/// Metres from the camera beyond which a dynamic object shadows nothing.
const MOVER_DISTANCE_M: f64 = 64.0;
/// Metres round a dynamic object within which other emitters' cubes are
/// shadowed by it (torches: the emitters' range).
const CUBE_REACH_M: f64 = 4.0;
/// Metres a torch's light reaches with no emitter range set.
const TORCH_REACH_M: f64 = 32.0;
/// A chunk's brightest cubes considered for each dynamic object.
const CHUNK_TOP: usize = 8;
/// The table's empty cell (no voxel has it; the shaders' `HELD_VOXEL`).
const EMPTY: i32 = i32::MIN;

/// One cluster for the shaders. WGSL twin: `LightCluster` in
/// `light_list.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuCluster {
    /// Power-weighted centre, render-relative metres.
    pub centre: [f32; 3],
    /// Luminance times open face area over 4: its light on a facing
    /// surface 1 m away, in the units of `contribution()` (a face's
    /// baked light is its sum over pi).
    pub power: f32,
    /// This frame's flicker (1: steady).
    pub gain: f32,
    /// Metres from its centre to its farthest voxel corner.
    pub extent: f32,
    /// [`CLUSTER_FLICKER`], [`CLUSTER_FLAME`].
    pub flags: u32,
    /// Padding (16-byte alignment).
    pub _pad: u32,
}

const _: () = assert!(size_of::<GpuCluster>() == 32);

/// A chunk's torch or 8-voxel cube of other emitters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Cluster {
    /// The torch's anchor, or the cube's min voxel.
    pub key: IVec3,
    /// The torch's flicker seed; `None` for a cube.
    pub seed: Option<u32>,
    /// Luminance times open faces, summed.
    pub power: f64,
    /// Power-weighted sum of voxel centres, level 0 voxels.
    pub sum: DVec3,
    /// Min and max voxel.
    pub lo: IVec3,
    pub hi: IVec3,
    /// Some voxel is a flame.
    pub flame: bool,
}

impl Cluster {
    fn new(key: IVec3, seed: Option<u32>, v: IVec3) -> Self {
        Self {
            key,
            seed,
            power: 0.0,
            sum: DVec3::ZERO,
            lo: v,
            hi: v,
            flame: false,
        }
    }

    fn add(&mut self, v: IVec3, power: f64, flame: bool) {
        self.power += power;
        self.sum += (v.as_dvec3() + 0.5) * power;
        self.lo = self.lo.min(v);
        self.hi = self.hi.max(v);
        self.flame |= flame;
    }

    fn merge(&mut self, o: &Cluster) {
        self.power += o.power;
        self.sum += o.sum;
        self.lo = self.lo.min(o.lo);
        self.hi = self.hi.max(o.hi);
        self.flame |= o.flame;
    }

    /// Centre, level 0 voxels.
    fn centre(&self) -> DVec3 {
        self.sum / self.power.max(1e-12)
    }

    /// Whether it is a torch.
    pub(super) fn torch(&self) -> bool {
        self.seed.is_some()
    }
}

/// Per material: emissive luminance, `FLAG_FLICKER`, `FLAG_FLAME`.
pub(super) struct Kinds<'a> {
    pub power: &'a [f32],
    pub flicker: &'a [bool],
    pub flame: &'a [bool],
}

/// PCG hash of three integers (WGSL twin: `hash3i` in
/// `common.wgsl`).
pub(super) fn hash3i(p: IVec3) -> u32 {
    let u = p.as_uvec3();
    pcg_hash(u.x ^ pcg_hash(u.y ^ pcg_hash(u.z)))
}

/// The flicker seed of a torch whose anchor is `a` (WGSL twin:
/// `flicker_seed`).
pub fn flicker_seed(a: IVec3) -> u32 {
    hash3i(a)
}

/// The anchor of the torch head holding `FLAG_FLICKER` level 0 voxel `v`:
/// from `v` through `FLAG_FLICKER` voxels to the lowest x, then y, then
/// z (WGSL twin: `flicker_anchor` in `world.wgsl`). Every voxel
/// of a cubic head reaches its min corner.
pub fn flicker_anchor(world: &World, v: IVec3, flicker: &[bool]) -> IVec3 {
    let mut a = v;
    for d in [IVec3::X, IVec3::Y, IVec3::Z] {
        for _ in 0..FLICKER_WALK {
            if !flicker[world.get_voxel(0, a - d) as usize] {
                break;
            }
            a -= d;
        }
    }
    a
}

/// Knot `i` of a seed's noise, in [-1, 1).
fn knot(seed: u32, i: u32) -> f32 {
    (pcg_hash(seed ^ pcg_hash(i)) >> 8) as f32 / 8_388_608.0 - 1.0
}

/// Smooth value noise of a seed at `x` knots.
fn octave(seed: u32, x: f32) -> f32 {
    let c = x.floor();
    let f = x - c;
    let i = c.max(0.0) as u32;
    let w = f * f * (3.0 - 2.0 * f);
    let a = knot(seed, i);
    a + (knot(seed, i + 1) - a) * w
}

/// The flicker gain of `seed` at flicker clock `t` and amplitude `amp`:
/// two octaves of value noise around 1 (WGSL twin: `flicker_wave` in
/// `common.wgsl`).
pub fn flicker_wave(seed: u32, t: f32, amp: f32) -> f32 {
    if amp <= 0.0 {
        return 1.0;
    }
    let n = FLICKER_WEIGHTS[0] * octave(seed, t * FLICKER_KNOTS[0])
        + FLICKER_WEIGHTS[1] * octave(seed ^ 0x9E37_79B9, t * FLICKER_KNOTS[1]);
    1.0 + amp * FLICKER_GAIN * n
}

/// Gather one chunk's `lights` into `clusters` (torches by anchor, other
/// emitters per cube; strongest first, ties by kind and key) and the
/// 4-voxel cells of its torch voxels with their seeds into `cells`
/// (sorted, one per cell).
pub(super) fn gather(
    world: &World,
    lights: &[GpuLight],
    kinds: &Kinds,
    clusters: &mut Vec<Cluster>,
    cells: &mut Vec<(IVec3, u32)>,
) {
    clusters.clear();
    cells.clear();
    let mut map: BTreeMap<(bool, [i32; 3]), Cluster> = BTreeMap::new();
    // The cluster the last light joined, out of the map: a brick's
    // lights arrive together, so the map is touched once a run (the
    // cluster's lights still add in their order).
    let mut open: Option<((bool, [i32; 3]), Cluster)> = None;
    for l in lights {
        let m = l.material() as usize;
        let v = IVec3::from_array(l.voxel);
        let power = f64::from(kinds.power[m]) * l.faces().count_ones() as f64;
        let (key, seed) = if kinds.flicker[m] {
            let a = flicker_anchor(world, v, kinds.flicker);
            let seed = flicker_seed(a);
            cells.push((v.div_euclid(IVec3::splat(4)), seed));
            (a, Some(seed))
        } else {
            (v.div_euclid(IVec3::splat(CUBE)) * CUBE, None)
        };
        let k = (seed.is_none(), key.to_array());
        if open.as_ref().is_none_or(|o| o.0 != k) {
            if let Some((ok, c)) = open.take() {
                map.insert(ok, c);
            }
            let c = map.remove(&k).unwrap_or_else(|| Cluster::new(key, seed, v));
            open = Some((k, c));
        }
        if let Some((_, c)) = &mut open {
            c.add(v, power, kinds.flame[m]);
        }
    }
    if let Some((ok, c)) = open {
        map.insert(ok, c);
    }
    clusters.extend(map.into_values());
    clusters.sort_by(|a, b| {
        b.power
            .total_cmp(&a.power)
            .then(a.torch().cmp(&b.torch()).reverse())
            .then(a.key.to_array().cmp(&b.key.to_array()))
    });
    cells.sort_unstable_by_key(|&(c, s)| (c.to_array(), s));
    cells.dedup_by_key(|&mut (c, _)| c);
}

/// Merge the torches of every chunk (in key order) into `torches`, one
/// per anchor, sorted by anchor.
pub(super) fn merge_torches<'a>(
    chunks: impl Iterator<Item = &'a [Cluster]>,
    torches: &mut Vec<Cluster>,
) {
    let mut map: BTreeMap<[i32; 3], Cluster> = BTreeMap::new();
    for c in chunks.flat_map(|c| c.iter().filter(|c| c.torch())) {
        map.entry(c.key.to_array())
            .and_modify(|t| t.merge(c))
            .or_insert(*c);
    }
    torches.clear();
    torches.extend(map.into_values());
}

/// Fill `table` ([`FLICKER_SLOTS`] entries) with `cells`, the first of a
/// cell winning: each at the first free slot of its probe run from its
/// hash (`light_list.wgsl` `flicker_seed_of_cell` probes the same).
/// Returns how many found no slot.
pub(super) fn build_table(
    cells: impl Iterator<Item = (IVec3, u32)>,
    table: &mut Vec<GpuLight>,
) -> usize {
    table.clear();
    table.resize(
        FLICKER_SLOTS,
        GpuLight {
            voxel: [EMPTY; 3],
            packed: 0,
        },
    );
    let mask = FLICKER_SLOTS - 1;
    let mut dropped = 0;
    for (cell, seed) in cells {
        let h = hash3i(cell) as usize;
        let mut placed = false;
        for p in 0..FLICKER_PROBES {
            let e = &mut table[(h + p) & mask];
            if e.voxel[0] == EMPTY {
                *e = GpuLight {
                    voxel: cell.to_array(),
                    packed: seed,
                };
                placed = true;
                break;
            }
            if e.voxel == cell.to_array() {
                placed = true;
                break;
            }
        }
        dropped += usize::from(!placed);
    }
    dropped
}

/// What a frame's selection needs.
pub(crate) struct FrameInputs {
    /// The camera, absolute metres.
    pub camera: DVec3,
    /// The render origin, absolute metres.
    pub origin: DVec3,
    /// The flicker clock and amplitude.
    pub clock: f32,
    pub amplitude: f32,
    /// Metres at which emitters stop lighting (0: no limit).
    pub range_m: f32,
}

/// This frame's clusters and pairs for `LightParams`, reused.
#[derive(Debug, Default)]
pub struct FrameClusters {
    /// The clusters, at most [`MAX_CLUSTERS`].
    pub clusters: Vec<GpuCluster>,
    /// (cluster index | object index << 16), at most [`MAX_PAIRS`],
    /// sorted by cluster.
    pub pairs: Vec<u32>,
    /// Each cluster's identity: (cube, key).
    ids: Vec<(bool, [i32; 3])>,
    /// Scored candidates: score, index.
    scored: Vec<(f64, usize)>,
    /// Objects by distance: squared metres, index, absolute box.
    movers: Vec<(f64, usize, DVec3, DVec3)>,
    /// One object's candidates: score, cluster.
    near: Vec<(f64, Cluster)>,
}

/// Squared distance from `p` to the box `lo..hi`.
fn box_d2(p: DVec3, lo: DVec3, hi: DVec3) -> f64 {
    (p.clamp(lo, hi) - p).length_squared()
}

/// Metres per level 0 voxel.
fn voxel_m() -> f64 {
    1.0 / lithium_core::consts::VOXELS_PER_METER as f64
}

impl FrameClusters {
    /// Clear and select: the [`MAX_TORCHES`] torches brightest at the
    /// camera, then for each of the [`MAX_MOVERS`] dynamic objects
    /// nearest it (`objects`: render-relative boxes in the shaders'
    /// order) the [`PER_MOVER`] clusters brightest at it, each paired
    /// with it.
    pub(super) fn select<'a>(
        &mut self,
        torches: &[Cluster],
        cubes: impl Fn(IVec3) -> Option<&'a [Cluster]>,
        objects: impl Iterator<Item = (Vec3, Vec3)>,
        input: &FrameInputs,
    ) {
        self.clusters.clear();
        self.pairs.clear();
        self.ids.clear();
        let vm = voxel_m();
        // Torches by their light at the camera.
        self.scored.clear();
        for (i, t) in torches.iter().enumerate() {
            let d2 = (t.centre() * vm - input.camera).length_squared();
            self.scored.push((t.power / d2.max(1.0), i));
        }
        self.scored
            .sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for k in 0..self.scored.len().min(MAX_TORCHES) {
            let t = torches[self.scored[k].1];
            self.push(&t, input);
        }
        // Dynamic objects nearest the camera.
        self.movers.clear();
        for (j, (lo, hi)) in objects.enumerate() {
            let lo = lo.as_dvec3() + input.origin;
            let hi = hi.as_dvec3() + input.origin;
            let d2 = box_d2(input.camera, lo, hi);
            if d2 <= MOVER_DISTANCE_M * MOVER_DISTANCE_M && j <= u16::MAX as usize {
                self.movers.push((d2, j, lo, hi));
            }
        }
        self.movers
            .sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.movers.truncate(MAX_MOVERS);
        let reach = if input.range_m > 0.0 {
            f64::from(input.range_m)
        } else {
            TORCH_REACH_M
        };
        for m in 0..self.movers.len() {
            let (_, j, lo, hi) = self.movers[m];
            self.near.clear();
            for t in torches {
                let d2 = box_d2(t.centre() * vm, lo, hi);
                if d2 < reach * reach {
                    self.near.push((t.power / d2.max(0.25), *t));
                }
            }
            let clo = ((lo - CUBE_REACH_M) / (vm * 64.0)).floor().as_ivec3();
            let chi = ((hi + CUBE_REACH_M) / (vm * 64.0)).floor().as_ivec3();
            for z in clo.z..=chi.z {
                for y in clo.y..=chi.y {
                    for x in clo.x..=chi.x {
                        let Some(cs) = cubes(IVec3::new(x, y, z)) else {
                            continue;
                        };
                        for c in cs.iter().filter(|c| !c.torch()).take(CHUNK_TOP) {
                            let d2 = box_d2(c.centre() * vm, lo, hi);
                            if d2 < CUBE_REACH_M * CUBE_REACH_M {
                                self.near.push((c.power / d2.max(0.25), *c));
                            }
                        }
                    }
                }
            }
            self.near.sort_by(|a, b| {
                b.0.total_cmp(&a.0)
                    .then(a.1.torch().cmp(&b.1.torch()).reverse())
                    .then(a.1.key.to_array().cmp(&b.1.key.to_array()))
            });
            for n in 0..self.near.len().min(PER_MOVER) {
                let c = self.near[n].1;
                let id = (!c.torch(), c.key.to_array());
                let k = match self.ids.iter().position(|&i| i == id) {
                    Some(k) => k,
                    None if self.clusters.len() < MAX_CLUSTERS => {
                        self.push(&c, input);
                        self.clusters.len() - 1
                    }
                    None => continue,
                };
                if self.pairs.len() < MAX_PAIRS {
                    self.pairs.push(k as u32 | (j as u32) << 16);
                }
            }
        }
        // By cluster, so a shader takes each segment's inverse once.
        self.pairs.sort_unstable_by_key(|&p| (p & 0xFFFF, p >> 16));
    }

    fn push(&mut self, c: &Cluster, input: &FrameInputs) {
        let vm = voxel_m();
        let size = (c.hi - c.lo + IVec3::ONE).as_dvec3();
        let mut flags = 0;
        let mut gain = 1.0;
        if let Some(seed) = c.seed {
            flags |= CLUSTER_FLICKER;
            gain = flicker_wave(seed, input.clock, input.amplitude);
        }
        if c.flame {
            flags |= CLUSTER_FLAME;
        }
        let face_area = vm * vm;
        self.clusters.push(GpuCluster {
            centre: (c.centre() * vm - input.origin).as_vec3().to_array(),
            power: (c.power * face_area * 0.25) as f32,
            gain,
            extent: (size.length() * 0.5 * vm) as f32,
            flags,
            _pad: 0,
        });
        self.ids.push((!c.torch(), c.key.to_array()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flicker_wavers_round_one_without_a_beat() {
        let (mut lo, mut hi, mut sum) = (f32::MAX, f32::MIN, 0.0);
        let n = 20_000;
        for i in 0..n {
            let g = flicker_wave(7, i as f32 * 0.01, 0.3);
            lo = lo.min(g);
            hi = hi.max(g);
            sum += g;
        }
        assert!(lo >= 1.0 - 0.3 * FLICKER_GAIN && hi <= 1.0 + 0.3 * FLICKER_GAIN);
        assert!(hi - lo > 0.3, "it wavers: {lo}..{hi}");
        assert!(
            (sum / n as f32 - 1.0).abs() < 0.05,
            "mean {}",
            sum / n as f32
        );
        assert_eq!(flicker_wave(7, 3.0, 0.0), 1.0);
    }

    #[test]
    fn two_torches_flicker_out_of_step() {
        // Correlation of two seeds' gains over a minute: near zero.
        let n = 6000;
        let (a, b): (Vec<f32>, Vec<f32>) = (0..n)
            .map(|i| {
                let t = i as f32 * 0.01;
                (
                    flicker_wave(flicker_seed(IVec3::new(10, 5, 3)), t, 0.3),
                    flicker_wave(flicker_seed(IVec3::new(26, 5, 3)), t, 0.3),
                )
            })
            .unzip();
        let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
        let (ma, mb) = (mean(&a), mean(&b));
        let cov: f32 = a.iter().zip(&b).map(|(x, y)| (x - ma) * (y - mb)).sum();
        let va: f32 = a.iter().map(|x| (x - ma).powi(2)).sum();
        let vb: f32 = b.iter().map(|y| (y - mb).powi(2)).sum();
        let r = cov / (va * vb).sqrt();
        assert!(r.abs() < 0.3, "correlation {r}");
    }

    #[test]
    fn the_table_finds_every_cell_it_placed() {
        let cells: Vec<(IVec3, u32)> = (0..2000)
            .map(|i| (IVec3::new(i * 3, -i, i % 7), i as u32 * 11))
            .collect();
        let mut table = Vec::new();
        assert_eq!(build_table(cells.iter().copied(), &mut table), 0);
        // The shaders' probe (light_list.wgsl flicker_seed_of_cell).
        let find = |c: IVec3| {
            let h = hash3i(c) as usize;
            for p in 0..FLICKER_PROBES {
                let e = table[(h + p) & (FLICKER_SLOTS - 1)];
                if e.voxel == c.to_array() {
                    return Some(e.packed);
                }
                if e.voxel[0] == EMPTY {
                    return None;
                }
            }
            None
        };
        for &(c, s) in &cells {
            assert_eq!(find(c), Some(s));
        }
        assert_eq!(find(IVec3::new(1, 1, 1)), None);
    }
}
