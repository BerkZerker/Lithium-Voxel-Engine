//! The emissive light list: every emissive voxel of the light reach (the
//! level 0 window, at most [`LIGHT_REACH_CHUNKS`] around the camera's
//! chunk) with at least one face open to air or a translucent voxel, kept
//! per chunk and rescanned when the streamer or a command changes that
//! chunk. ReSTIR DI (`passes::emissive`) samples it by power and nearness
//! to the camera (`near`).
//!
//! Maintained from the same signals as the GPU upload: level 0 table slots
//! the world marked dirty (streaming, recentring; read before
//! `GpuWorld::upload_dirty` clears them) and the changed-brick list (edits,
//! the tick simulation's fire). Chunks are kept in a `BTreeMap` by
//! coordinate, so the flattened list and its order do not depend on hashing
//! or update order. Beyond [`MAX_LIGHTS`] the dimmest are dropped, and of
//! the dimmest kept the nearest stay (glow moss filling the list dropped
//! the torches), with a warning. The flat list the GPU samples is built
//! over several frames (`stage`) and swapped in whole. The lights also
//! gather into torches and 8-voxel cubes (`clusters`): each torch's flicker
//! seed, and the clusters near the camera and the dynamic objects the baked
//! light blends and loses.

mod clusters;
mod near;
mod scan;
mod stage;

pub(crate) use clusters::FrameInputs;
pub use clusters::{
    CLUSTER_FLAME, CLUSTER_FLICKER, FLICKER_SLOTS, FrameClusters, GpuCluster, MAX_CLUSTERS,
    MAX_PAIRS, flicker_anchor, flicker_seed, flicker_wave,
};
pub use scan::RESCAN_PER_FRAME;
pub use stage::{BUILD_PER_FRAME, Step};

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use bytemuck::{Pod, Zeroable};
use glam::IVec3;
use lithium_core::World;

/// Most lights the GPU list holds (65,536 was too small for dense
/// underground lava and glow-moss caverns, which can reach ~188k–381k
/// emissive voxels). The GPU keeps two lists this size (`stage`): 24 MB.
pub const MAX_LIGHTS: usize = 1 << 19;

/// The default light reach in level 0 chunks, centred like a window on the
/// camera's chunk: the level 0 window's 128 m cube. It was 48 m tall while
/// every pixel traced its emitters' light (glow crystals in the cave floors
/// under the spawn cost 2.2 ms a 1080p frame); with the static bake a
/// static pixel reads its face's baked light, and the full cube measured
/// the same frame times. A torch 25 m below the camera was out of reach: it
/// lit its walls only through bounce rays that happened to hit its flame, a
/// speckle that cleared as the camera came near.
pub const LIGHT_REACH_CHUNKS: glam::UVec3 = glam::UVec3::new(32, 32, 32);
/// Bricks per chunk edge (`CHUNK_SIZE / BRICK_SIZE`).
const BRICKS_PER_CHUNK: i32 = 8;

/// The hand-held torch light: a glowing cube of `size_m` at `position` with
/// `material`'s emission, drawn by ReSTIR DI as one more light beside the
/// list. Presentation only: never world voxels, never in saves, hashes or
/// recordings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeldLight {
    /// Centre, world metres.
    pub position: glam::DVec3,
    /// Edge of the glowing cube, metres.
    pub size_m: f32,
    /// The emissive material whose emission it has.
    pub material: u8,
    /// Metres beyond which it lights nothing (no shadow rays there).
    pub range_m: f32,
}

/// What the app passes for the torches each frame
/// ([`crate::Renderer::set_torches`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TorchLights {
    /// The held light, if on.
    pub held: Option<HeldLight>,
    /// How far past its voxels a `FLAG_FLAME` light comes from, level 0
    /// voxels (the flame's tongues: a torch's head lights the scene as a
    /// glow larger than its stick).
    pub flame_glow: f32,
}

/// The map key of chunk `c`: z-major, the order lights are flattened in.
fn key(c: IVec3) -> (i32, i32, i32) {
    (c.z, c.y, c.x)
}

/// One emissive surface voxel. WGSL twin: `GpuLight` in
/// `emissive.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct GpuLight {
    /// Absolute level 0 voxel coordinate.
    pub voxel: [i32; 3],
    /// Material id (bits 0..8) and the open faces (bits 8..14: +X, -X,
    /// +Y, -Y, +Z, -Z).
    pub packed: u32,
}

const _: () = assert!(size_of::<GpuLight>() == 16);

impl GpuLight {
    /// The open-face mask.
    pub fn faces(&self) -> u32 {
        (self.packed >> 8) & 63
    }

    /// The material id.
    pub fn material(&self) -> u8 {
        (self.packed & 0xFF) as u8
    }
}

/// One chunk's lights.
#[derive(Debug, Default)]
struct Chunk {
    lights: Vec<GpuLight>,
    /// Sum of their power (luminance times open faces).
    own: f64,
    /// Its torches and 8-voxel cubes, strongest first (`clusters::gather`).
    clusters: Vec<clusters::Cluster>,
    /// The 4-voxel cells of its torch voxels and their flicker seeds.
    cells: Vec<(IVec3, u32)>,
}

/// See the module docs.
#[derive(Debug, Default)]
pub struct LightList {
    /// Lights per level 0 chunk coordinate, keyed (z, y, x).
    chunks: BTreeMap<(i32, i32, i32), Chunk>,
    /// Chunks this frame changed (sorted and deduplicated before use;
    /// `IVec3::MAX`: drop the chunks that left), then the chunks waiting
    /// to be rescanned, oldest first (`scan`), with their keys and the
    /// changed bricks each keeps for the light pages; and whether the
    /// chunks that left are dropped once the queue empties.
    pending: Vec<IVec3>,
    queue: VecDeque<IVec3>,
    queued: HashSet<(i32, i32, i32)>,
    edits: HashMap<(i32, i32, i32), Vec<(u8, IVec3)>>,
    prune: bool,
    /// Rescan the whole window (first frame, palette change, overflow).
    rescan_all: bool,
    /// Per material: emissive luminance (0: not emissive).
    power: Vec<f32>,
    /// Per material: light passes (air, translucent).
    open: Vec<bool>,
    /// Per material: it burns (`FLAG_FIRE`: the flames' lights).
    fire: Vec<bool>,
    /// Per material: `FLAG_FLICKER` (a torch's head) and `FLAG_FLAME`.
    flicker: Vec<bool>,
    flame: Vec<bool>,
    /// Every chunk's torches merged, by anchor.
    torches: Vec<clusters::Cluster>,
    /// The flicker seed table ([`FLICKER_SLOTS`] entries), rebuilt when a
    /// chunk's torch cells changed.
    table: Vec<GpuLight>,
    /// The torches, and the torch cells, changed since the last
    /// [`LightList::update`].
    torches_changed: bool,
    cells_changed: bool,
    /// The table was rebuilt and not yet taken.
    table_new: bool,
    palette_generation: Option<u64>,
    /// The flat lists, built in stages (`stage`).
    stage: stage::Stage,
    /// Over [`MAX_LIGHTS`]: the chunks holding the cut material's lights
    /// by distance from the reach box's centre (key, squared distance,
    /// lights of it kept there), reused.
    cut: Vec<((i32, i32, i32), i64, usize)>,
    /// Most lights kept ([`MAX_LIGHTS`]; smaller in tests).
    cap: usize,
    /// The chunks' lights changed since the last build began.
    changed: bool,
    warned: bool,
    /// Light reach in level 0 chunks ([`LightList::set_reach`]).
    reach: glam::UVec3,
    /// The reach box of the last update (min, exclusive max chunk).
    reach_box: Option<(IVec3, IVec3)>,
    /// The last update's torch merge and flicker table, ms.
    merge_ms: f32,
    /// What the last update's rescan scanned.
    counts: ScanCounts,
}

/// What a frame's rescan scanned (the overlay, `--bench-frames`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScanCounts {
    /// Chunks rescanned.
    pub chunks: u32,
    /// Of their bricks, those read voxel by voxel (no material summary).
    pub voxel_scans: u32,
    /// Lights they hold.
    pub lights: u32,
}

impl LightList {
    /// An empty list that scans the whole window on its first update.
    pub fn new() -> Self {
        Self {
            rescan_all: true,
            reach: LIGHT_REACH_CHUNKS,
            cap: MAX_LIGHTS,
            ..Self::default()
        }
    }

    /// Consider only the emissive voxels within `reach` level 0 chunks
    /// around the camera's chunk (centred as a window is; clipped to the
    /// level 0 window). A game with lights that matter farther away
    /// widens it; the cost is ReSTIR DI running whenever any light is in
    /// reach.
    pub fn set_reach(&mut self, reach: glam::UVec3) {
        if reach != self.reach {
            self.reach = reach;
            self.reset();
        }
    }

    /// The chunks lights are taken from: the level 0 traced box (the
    /// window less its simulation margin, which is never drawn) clipped
    /// to the reach box around its centre chunk (min, exclusive max).
    fn reach_box(&self, level: &lithium_core::Level) -> (IVec3, IVec3) {
        let centre = level.origin + (level.dims / 2).as_ivec3();
        let lo = lithium_core::Level::origin_for_center(self.reach, centre);
        let hi = lo + self.reach.as_ivec3();
        let traced = level.trace_origin();
        (
            lo.max(traced),
            hi.min(traced + level.trace_dims().as_ivec3()),
        )
    }

    /// Forget everything and rescan the whole window on the next update
    /// (while ReSTIR DI is off nothing is tracked).
    pub fn reset(&mut self) {
        if !self.rescan_all {
            self.cells_changed |= self.chunks.values().any(|c| !c.cells.is_empty());
            self.chunks.clear();
            self.pending.clear();
            self.queue.clear();
            self.queued.clear();
            self.edits.clear();
            self.prune = false;
            self.rescan_all = true;
            self.stage.clear();
        }
    }

    /// Note the level 0 chunks whose table slots `world` marked dirty
    /// (call before the GPU upload clears the marks).
    pub fn note_streaming(&mut self, world: &World) {
        let Some(level) = world.levels.first() else {
            return;
        };
        if self.rescan_all || !world.dirty.level_dirty(0) {
            return;
        }
        let (lo, hi) = self.reach_box(level);
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let c = IVec3::new(x, y, z);
                    if world.dirty.slot_dirty(0, level.slot_of(c)) {
                        self.pending.push(c);
                    }
                }
            }
        }
        // Chunks that left the window are dropped in `update`.
        self.pending.push(IVec3::MAX);
    }

    /// Note changed bricks (`DirtyTracker::take_changed_bricks`: level,
    /// global brick coordinate); `complete` false means too many changed
    /// to list.
    pub fn note_changed(&mut self, bricks: &[(u8, IVec3)], complete: bool) {
        if !complete {
            self.rescan_all = true;
            return;
        }
        for &(level, b) in bricks {
            if level == 0 {
                let c = b.div_euclid(IVec3::splat(BRICKS_PER_CHUNK));
                self.pending.push(c);
                self.keep_edit(c, (level, b));
                // A brick on a chunk's face opens or closes faces of the
                // voxels across it, in the chunk there.
                let local = b - c * BRICKS_PER_CHUNK;
                for d in scan::DIRS {
                    let n = local + d;
                    if n.cmplt(IVec3::ZERO).any() || n.cmpge(IVec3::splat(BRICKS_PER_CHUNK)).any() {
                        self.pending.push(c + d);
                        self.keep_edit(c + d, (level, b));
                    }
                }
            }
        }
    }

    /// Rescan what changed, at most `budget` lights of the chunks waiting
    /// ([`RESCAN_PER_FRAME`]; a whole-window rescan takes what it needs),
    /// handing the changed bricks of the chunks rescanned to the light
    /// pages ([`LightList::note_edit`]). Returns whether the chunks'
    /// lights changed (the next [`LightList::step`] builds the list
    /// again).
    pub fn update(&mut self, world: &World, budget: usize) -> bool {
        let parallel = lithium_core::work::engine().idle_everywhere();
        self.counts = ScanCounts::default();
        let changed = self.rescan(world, budget, parallel);
        self.changed |= changed;
        let merge_start = std::time::Instant::now();
        let cells = std::mem::take(&mut self.cells_changed);
        if std::mem::take(&mut self.torches_changed) || cells {
            clusters::merge_torches(
                self.chunks.values().map(|c| c.clusters.as_slice()),
                &mut self.torches,
            );
        }
        if cells {
            let dropped = clusters::build_table(
                self.chunks.values().flat_map(|c| c.cells.iter().copied()),
                &mut self.table,
            );
            if dropped > 0 {
                log::warn!("torch flicker: {dropped} cells past the seed table's room");
            }
            self.table_new = true;
        }
        self.merge_ms = merge_start.elapsed().as_secs_f32() * 1000.0;
        changed
    }

    /// The last [`LightList::update`]'s torch merge and flicker table, ms.
    pub(crate) fn merge_ms(&self) -> f32 {
        self.merge_ms
    }

    /// What the last [`LightList::update`]'s rescan scanned.
    pub fn scan_counts(&self) -> ScanCounts {
        self.counts
    }

    /// The flicker seed table, when it changed since the last call (the
    /// emissive pass uploads it after both lists).
    pub fn take_flicker_table(&mut self) -> Option<&[GpuLight]> {
        std::mem::take(&mut self.table_new).then_some(self.table.as_slice())
    }

    /// This frame's clusters into `out`: the torches brightest at the
    /// camera, and those brightest at each dynamic object near it
    /// (`objects`: render-relative boxes in the shaders' order), paired
    /// with it.
    pub(crate) fn frame_clusters(
        &self,
        out: &mut FrameClusters,
        objects: impl Iterator<Item = (glam::Vec3, glam::Vec3)>,
        input: &FrameInputs,
    ) {
        out.select(
            &self.torches,
            |c| self.chunks.get(&key(c)).map(|c| c.clusters.as_slice()),
            objects,
            input,
        );
    }

    /// Over [`MAX_LIGHTS`]: the material whose lights are cut (those of
    /// brighter materials all stay, dimmer ones all go), with
    /// [`LightList::cut`] holding how many of its lights each chunk keeps,
    /// nearest chunks first. `None` when every light fits.
    fn plan_cut(&mut self) -> Option<u8> {
        let mut counts = [0usize; 256];
        for l in self.chunks.values().flat_map(|c| &c.lights) {
            counts[l.material() as usize] += 1;
        }
        if counts.iter().sum::<usize>() <= self.cap {
            return None;
        }
        // Brightest first; ties by id, so the cut never depends on order.
        let mut mats: Vec<u8> = (0..=255u8).filter(|&m| counts[m as usize] > 0).collect();
        mats.sort_by(|&a, &b| {
            self.power[b as usize]
                .total_cmp(&self.power[a as usize])
                .then(a.cmp(&b))
        });
        let mut room = self.cap;
        let mut cut = mats[0];
        for &m in &mats {
            if counts[m as usize] > room {
                cut = m;
                break;
            }
            room -= counts[m as usize];
        }
        let centre = self
            .reach_box
            .map(|(lo, hi)| (lo + hi) / 2)
            .unwrap_or(IVec3::ZERO);
        self.cut.clear();
        for (&k, c) in &self.chunks {
            let n = c.lights.iter().filter(|l| l.material() == cut).count();
            if n > 0 {
                let d = IVec3::new(k.2, k.1, k.0) - centre;
                let d2 = (d.x as i64).pow(2) + (d.y as i64).pow(2) + (d.z as i64).pow(2);
                self.cut.push((k, d2, n));
            }
        }
        self.cut.sort_unstable_by_key(|c| (c.1, c.0));
        for c in &mut self.cut {
            c.2 = c.2.min(room);
            room -= c.2;
        }
        self.cut.sort_unstable_by_key(|c| c.0);
        if !self.warned {
            log::warn!(
                "emissive lights: more than {}; the dimmest (material {cut} and fainter) are cut, nearest kept",
                self.cap
            );
            self.warned = true;
        }
        Some(cut)
    }
}

#[cfg(test)]
mod tests;
