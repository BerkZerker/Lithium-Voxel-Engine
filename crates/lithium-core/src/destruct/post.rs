//! From the fill's result to the plan (`destruction.md`, "One destruction
//! event", steps 6-7): the broken voxels are cleared in the event's copy
//! of the world (worn ones keep their material and only carry their wear
//! to the plan), then connectivity finds the pieces cut loose, the pieces
//! are classified (objects, granular deposits, deleted), the broken
//! volume becomes chips (a digging tool, [`BrokenAs::Particles`]: a
//! sample of it for the particles) or, for a chunks tool, brittle
//! materials throw chunks of it, the granular settle drops and relaxes
//! what the event displaced, and foliage left hanging in the air is
//! cleared. Loose components split into their pieces first (`split`). The bricks that changed are the plan's writes, and the
//! voxels deleted because nothing held them are its remnants (they fall
//! as particles). Every step is a pure function of the job.

use glam::IVec3;

use super::connect::{Component, ConnectScratch};
use super::debris::DebrisKind::Floating;
use super::debris::{self, Broken, DebrisPiece, Fate, MAX_DEBRIS_OBJECTS, Piece};
use super::fill::Outcome;
use super::fracture::CellCache;
use super::grain::{stored_axis, voxel_axis};
use super::granular::SettleScratch;
use super::mask::{self, FACES, Mask};
use super::region::Region;
use super::split::{chunks_of, take_split};
use super::tool::BrokenAs;
use super::work::Work;
use super::{BrickWrites, DestroyJob, DestroyPlan, DestroyReport, DestroyScratch};
use crate::brick::Brick;
use crate::consts::{BRICK_VOXELS, brick_coord, brick_index_v};

/// Foliage regions larger than this many voxels count as held (a tree's
/// canopy).
const MAX_FOLIAGE_REGION: usize = 4096;
/// Most remnant voxels a plan reports; past it every `k`-th is kept (they
/// are presentation).
pub const MAX_PLAN_REMNANTS: usize = 4096;
/// Most broken voxels a particles tool's plan samples for its chips
/// ([`DestroyPlan::chips`]; presentation, an even stride past it).
pub const MAX_PLAN_CHIPS: usize = 512;
/// Index of `-Y` in [`FACES`].
const DOWN: usize = 2;

const NO_PAGE: u32 = u32::MAX;

/// Reusable memory of the steps after the fill.
#[derive(Debug, Default)]
pub struct PostScratch {
    pub(super) work: Work,
    pub(super) connect: ConnectScratch,
    pub(super) settle: SettleScratch,
    air_of: Vec<u32>,
    air: Vec<(usize, Mask)>,
    stack: Vec<IVec3>,
    /// Fracture cells of the brick being split.
    pub(super) cells: CellCache,
    /// Region-local voxels removed because nothing held them.
    pub(super) remnants: Vec<(IVec3, u8)>,
}

impl PostScratch {
    pub(super) fn reset(&mut self, region: &Region) {
        self.work.reset(region);
        self.air_of.clear();
        self.air_of.resize(region.slot_count(), NO_PAGE);
        self.air.clear();
        self.remnants.clear();
    }

    /// Record that the voxels `m` of `slot` became air.
    pub(super) fn add_air(&mut self, slot: usize, m: &Mask) {
        match self.air_of[slot] {
            NO_PAGE => {
                self.air_of[slot] = self.air.len() as u32;
                self.air.push((slot, *m));
            }
            p => {
                let e = &mut self.air[p as usize].1;
                *e = mask::or(e, m);
            }
        }
    }

    /// The event's air, ascending by slot.
    pub(super) fn air_sorted(&self) -> Vec<(usize, Mask)> {
        let mut a = self.air.clone();
        a.sort_unstable_by_key(|e| e.0);
        a
    }
}

/// Build the plan of `job` from the fill in `scratch`.
pub(crate) fn build_plan(job: &DestroyJob, scratch: &mut DestroyScratch) -> DestroyPlan {
    let region = &job.region;
    let t = &job.post;
    let fill = &scratch.fill;
    let mut report = DestroyReport {
        broken: 0,
        damaged: fill.worn.len() as u32,
        interior_bricks: scratch.coarse.interior.len() as u32,
        pops: fill.pops,
        capped: fill.capped,
        coarse: false,
        broken_by_material: Box::new([0; 256]),
        compute_ms: 0.0,
        plan_ms: 0.0,
        floating: 0,
        objects: 0,
        chunks: 0,
        deleted: 0,
        deposited: 0,
        settle_moves: 0,
        crown_leaves: 0,
    };
    let post = &mut scratch.post;
    post.reset(region);
    // 1. The fill's outcomes over the copy.
    let mut changes: Vec<(u32, u16, Outcome)> =
        Vec::with_capacity(fill.broken.len() + fill.worn.len());
    changes.extend(
        fill.broken
            .iter()
            .map(|&id| (id >> 9, (id & 511) as u16, Outcome::Break)),
    );
    changes.extend(
        fill.worn
            .iter()
            .map(|&(id, w)| (id >> 9, (id & 511) as u16, Outcome::Wear(w))),
    );
    for &slot in &scratch.coarse.interior {
        changes.push((slot as u32, u16::MAX, Outcome::Break));
    }
    changes.sort_unstable_by_key(|&(slot, vi, _)| (slot, vi));
    let mut removed = Vec::new();
    let mut wear = Vec::with_capacity(fill.worn.len());
    let mut broken: Vec<(IVec3, u8)> = Vec::new();
    let base_voxel = region.voxel_min();
    for group in changes.chunk_by(|a, b| a.0 == b.0) {
        let slot = group[0].0 as usize;
        let base = region.slot_coord(slot) * 8;
        let mut m_air = mask::NONE;
        for &(_, vi, outcome) in group {
            if vi == u16::MAX {
                // A whole interior brick (uniform): cleared at once.
                let m = region.material_at(slot, 0);
                report.broken += BRICK_VOXELS as u32;
                report.broken_by_material[m as usize] += BRICK_VOXELS as u32;
                m_air = mask::ALL;
                for i in 0..BRICK_VOXELS {
                    post.work.set_at(region, slot, i, 0);
                    broken.push((base + brick_coord(i).as_ivec3(), m));
                }
                continue;
            }
            let vi = vi as usize;
            match outcome {
                Outcome::Break => {
                    let m = region.material_at(slot, vi);
                    report.broken += 1;
                    report.broken_by_material[m as usize] += 1;
                    mask::set(&mut m_air, vi);
                    post.work.set_at(region, slot, vi, 0);
                    broken.push((base + brick_coord(vi).as_ivec3(), m));
                }
                Outcome::Wear(w) => {
                    let v = base_voxel + base + brick_coord(vi).as_ivec3();
                    wear.push((v, region.material_at(slot, vi), w));
                }
                Outcome::Nothing => {}
            }
        }
        if !mask::is_none(&m_air) {
            removed.push((region.min_brick + region.slot_coord(slot), m_air));
            post.add_air(slot, &m_air);
        }
    }
    // 2. Pieces cut loose.
    let air = post.air_sorted();
    post.connect.run(region, &post.work, t, &air);
    let mut pieces: Vec<Piece> = Vec::new();
    let floating = std::mem::take(&mut post.connect.floating);
    let tall = std::mem::take(&mut post.connect.tall);
    report.floating = floating.len() as u32;
    let fseed = job.tables.fracture_seed;
    for c in &floating {
        report.deleted += take_split(post, region, c, Floating, t, fseed, &mut pieces);
    }
    // 3. Fates: objects, deposits, deleted.
    let objects_allowed = if job.command.serial.is_some() {
        MAX_DEBRIS_OBJECTS
    } else {
        0
    };
    let (fates, used) = debris::classify(&pieces, t, objects_allowed);
    let mut deposits: Vec<(IVec3, u8)> = Vec::new();
    let mut objects: Vec<Piece> = Vec::new();
    for (p, fate) in pieces.into_iter().zip(fates) {
        match fate {
            Fate::Object => objects.push(p),
            Fate::Deposit => deposits.extend(p.voxels.iter().copied()),
            Fate::Delete => {
                for &(v, m) in &p.voxels {
                    if t.granular(m) {
                        deposits.push((v, m));
                    } else {
                        report.deleted += 1;
                        scratch.post.remnants.push((v, m));
                    }
                }
            }
        }
    }
    // 4. A digging tool's broken volume is gone: a sample of it for the
    // chips the presentation throws (no debris).
    let particles = job.command.tool.broken == BrokenAs::Particles;
    let chips = if particles {
        chip_sample(&broken, base_voxel)
    } else {
        Vec::new()
    };
    // 5. A chunks tool: brittle chunks of the broken volume.
    let mut left = objects_allowed - used;
    if left > 0 && job.tables.force > 0 && !particles {
        // The crater's skin (broken voxels touching what stays) is dust:
        // a chunk starts clear of the walls, or contact friction stops
        // it where it is.
        let work = &scratch.post.work;
        broken.retain(|&(v, _)| {
            FACES
                .iter()
                .all(|d| !t.supports[work.material(region, v + *d) as usize])
        });
        broken.sort_unstable_by_key(|&(v, m)| (m, v.z, v.y, v.x));
        let fill = &scratch.fill;
        let axis = |v: IVec3| -> Option<u8> {
            if !region.contains(v) {
                return None;
            }
            let slot = region.slot_of(v >> 3);
            match fill.page_of.get(slot) {
                Some(&p) if p != u32::MAX => {
                    let vi = brick_index_v((v & 7).as_uvec3());
                    Some(voxel_axis(region, slot, vi, fill.pages[p as usize].axis))
                }
                _ => stored_axis(
                    region
                        .structure_at(slot, brick_index_v((v & 7).as_uvec3()))
                        .0,
                ),
            }
        };
        for group in broken.chunk_by(|a, b| a.1 == b.1) {
            let material = group[0].1;
            let grained = job.tables.grained[material as usize];
            let axis_of = |v: IVec3| if grained { axis(v) } else { None };
            let b = Broken {
                material,
                voxels: group,
                axis: &axis_of,
            };
            let made = chunks_of(&b, job, t, &mut scratch.post.cells, left);
            left -= made.len();
            report.chunks += made.len() as u32;
            objects.extend(made);
            if left == 0 {
                break;
            }
        }
    }
    // The objects, with their throw.
    let tool = &job.command.tool;
    let debris: Vec<DebrisPiece> = objects
        .iter()
        .map(|p| {
            let (velocity, angular_velocity) = debris::throw_of(
                &p.voxels,
                job.tables.origin,
                job.command.force,
                tool.throw,
                job.command.seed,
                p.key ^ (p.kind as u32) << 28,
                t,
            );
            let mut voxels: Vec<(IVec3, u8)> =
                p.voxels.iter().map(|&(v, m)| (base_voxel + v, m)).collect();
            voxels.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
            DebrisPiece {
                voxels,
                velocity,
                angular_velocity,
                kind: p.kind,
            }
        })
        .collect();
    report.objects = debris.len() as u32;
    // 6. Granular settle.
    let post = &mut scratch.post;
    report.deposited = deposits.len() as u32;
    let air = post.air_sorted();
    post.settle.run(region, &mut post.work, t, &air, &deposits);
    report.settle_moves = post.settle.moves;
    // What the settle took away may have held something (a stone resting
    // against a sand column): those pieces go too.
    if !post.settle.vacated.is_empty() {
        let mut vac: Vec<(usize, Mask)> = Vec::new();
        let mut cells: Vec<(usize, usize)> = post
            .settle
            .vacated
            .iter()
            .map(|v| (region.slot_of(*v >> 3), brick_index_v((*v & 7).as_uvec3())))
            .collect();
        cells.sort_unstable();
        for (slot, vi) in cells {
            if vac.last().is_none_or(|e| e.0 != slot) {
                vac.push((slot, mask::NONE));
            }
            let last = vac.last_mut().expect("just pushed");
            mask::set(&mut last.1, vi);
        }
        for (slot, m) in &vac {
            post.add_air(*slot, m);
        }
        post.connect.run(region, &post.work, t, &vac);
        let loose = std::mem::take(&mut post.connect.floating);
        for c in &loose {
            report.deleted += c.count;
            let p = take_piece(post, region, c, debris::DebrisKind::Floating);
            post.remnants.extend(p.voxels.iter().copied());
        }
    }
    // 7. Foliage left in the air.
    let post = &mut scratch.post;
    let air = post.air_sorted();
    clear_hanging_foliage(post, region, t, &air);
    // The writes: every changed brick, in slot (global z, y, x) order.
    let post = &mut scratch.post;
    let writes = changed_bricks(post, region);
    let remnants = global_remnants(&mut post.remnants, base_voxel);
    let prepared = super::prepare::prepare_debris(region, &debris, t);
    DestroyPlan {
        command: job.command,
        region: job.region.clone(),
        writes,
        wear,
        removed,
        debris,
        remnants,
        chips,
        report,
        prepared,
        verified: false,
        tall,
        felled: false,
    }
}

/// Every brick of `region` the work copy changed, in slot (global z, y,
/// x) order.
pub(super) fn changed_bricks(post: &PostScratch, region: &Region) -> BrickWrites {
    let mut writes = BrickWrites::default();
    for slot in post.work.changed_slots() {
        let b: Brick = post.work.brick(region, slot);
        if b != region.brick(slot) {
            writes
                .bricks
                .push((region.min_brick + region.slot_coord(slot), b));
        }
    }
    writes
}

/// The region-local `remnants` as global voxels, ascending `(z, y, x)`,
/// each once, at most [`MAX_PLAN_REMNANTS`] (an even stride past it).
pub(super) fn global_remnants(
    remnants: &mut Vec<(IVec3, u8)>,
    base_voxel: IVec3,
) -> Vec<(IVec3, u8)> {
    remnants.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
    // A voxel can reach the list twice (rarely: a piece's voxel the
    // foliage pass also clears); it falls once.
    remnants.dedup_by_key(|e| e.0);
    let stride = remnants.len().div_ceil(MAX_PLAN_REMNANTS).max(1);
    remnants
        .iter()
        .step_by(stride)
        .map(|&(v, m)| (base_voxel + v, m))
        .collect()
}

/// The broken voxels (region-local, with the material each held) as
/// global voxels and materials, ascending `(z, y, x)`, at most
/// [`MAX_PLAN_CHIPS`] by an even stride: what a particles tool's chips
/// come from.
fn chip_sample(broken: &[(IVec3, u8)], base_voxel: IVec3) -> Vec<(IVec3, u8)> {
    let mut all: Vec<(IVec3, u8)> = broken.iter().map(|&(v, m)| (base_voxel + v, m)).collect();
    all.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
    let stride = all.len().div_ceil(MAX_PLAN_CHIPS).max(1);
    all.into_iter().step_by(stride).collect()
}

/// Collect the voxels of `c` (with their materials) as a piece and make
/// them air in the working copy.
pub(super) fn take_piece(
    post: &mut PostScratch,
    region: &Region,
    c: &Component,
    kind: debris::DebrisKind,
) -> Piece {
    let mut voxels = Vec::with_capacity(c.count as usize);
    for &(slot, m) in &c.bricks {
        let base = region.slot_coord(slot) * 8;
        for vi in mask::indices(&m) {
            voxels.push((
                base + brick_coord(vi).as_ivec3(),
                post.work.material_at(region, slot, vi),
            ));
            post.work.set_at(region, slot, vi, 0);
        }
        post.add_air(slot, &m);
    }
    Piece {
        voxels,
        key: c.key,
        kind,
    }
}

/// Delete foliage next to the event's air that no longer touches anything
/// that holds it up (a blade over a crater, leaves of a fallen branch);
/// the deleted voxels become remnants. A region of foliage is held if a
/// standing voxel of it (a blade, [`PostTables::stands`]) rests on a
/// supporting voxel below it, a hanging voxel (a leaf) touches a
/// supporting voxel, it reaches the box edge or a missing slot (unknown:
/// kept), or it is larger than [`MAX_FOLIAGE_REGION`]. Standing foliage
/// touching a crater wall only from the side is not held. Foliage that
/// detaches by its reach ([`PostTables::detaches`], leaves) is not
/// foliage here, for a destroy event and a burn-out settle alike: the
/// foliage checks that follow both decide it, and it falls as leaves.
///
/// [`PostTables::detaches`]: super::props::PostTables::detaches
pub(super) fn clear_hanging_foliage(
    post: &mut PostScratch,
    region: &Region,
    t: &super::props::PostTables,
    air: &[(usize, Mask)],
) {
    let foliage = |m: u8| t.foliage[m as usize] && !t.detaches[m as usize];
    let mut seen: std::collections::BTreeSet<(i32, i32, i32)> = std::collections::BTreeSet::new();
    for &(slot, m) in air {
        let base = region.slot_coord(slot) * 8;
        let around = mask::grow(&m);
        for vi in mask::indices(&around) {
            check_seed(
                post,
                region,
                t,
                &foliage,
                base + brick_coord(vi).as_ivec3(),
                &mut seen,
            );
        }
        for (f, d) in FACES.iter().enumerate() {
            if !mask::on_face(&m, f) {
                continue;
            }
            let handed = mask::across(&m, f);
            let nbase = base + *d * 8;
            for vi in mask::indices(&handed) {
                check_seed(
                    post,
                    region,
                    t,
                    &foliage,
                    nbase + brick_coord(vi).as_ivec3(),
                    &mut seen,
                );
            }
        }
    }
}

fn check_seed(
    post: &mut PostScratch,
    region: &Region,
    t: &super::props::PostTables,
    foliage: &impl Fn(u8) -> bool,
    v: IVec3,
    held_before: &mut std::collections::BTreeSet<(i32, i32, i32)>,
) {
    if !region.contains(v) || !foliage(post.work.material(region, v)) {
        return;
    }
    if held_before.contains(&(v.z, v.y, v.x)) {
        return;
    }
    // Regions checked before are held (the others are air now), so
    // reaching one means this one is held too.
    let mut cur: std::collections::BTreeSet<(i32, i32, i32)> = std::collections::BTreeSet::new();
    post.stack.clear();
    post.stack.push(v);
    cur.insert((v.z, v.y, v.x));
    let mut held = false;
    'bfs: while let Some(p) = post.stack.pop() {
        if cur.len() > MAX_FOLIAGE_REGION {
            held = true;
            break;
        }
        let stands = t.stands[post.work.material(region, p) as usize];
        for (f, d) in FACES.iter().enumerate() {
            let n = p + *d;
            if !region.contains(n) || region.is_missing(region.slot_of(n >> 3)) {
                held = true;
                break 'bfs;
            }
            let m = post.work.material(region, n);
            let key = (n.z, n.y, n.x);
            let rests = t.supports[m as usize] && (f == DOWN || !stands);
            if rests || (foliage(m) && held_before.contains(&key)) {
                held = true;
                break 'bfs;
            }
            if foliage(m) && cur.insert(key) {
                post.stack.push(n);
            }
        }
    }
    if held {
        held_before.extend(cur);
        return;
    }
    for (z, y, x) in cur {
        let p = IVec3::new(x, y, z);
        let slot = region.slot_of(p >> 3);
        let vi = brick_index_v((p & 7).as_uvec3());
        let m = post.work.material_at(region, slot, vi);
        post.remnants.push((p, m));
        post.work.set_at(region, slot, vi, 0);
    }
}
