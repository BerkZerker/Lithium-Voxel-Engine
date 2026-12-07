//! Structural load per piece (`destruction.md`, "Structural load per
//! piece"; `destruction-math.md` §13.2): a placed piece holds while its
//! path to the ground stays within its material's cantilever and span
//! limits, counted in pieces over the seam graph ([`graph`], [`check`]).
//! Connectivity alone would keep a 20 m brick cantilever standing.
//!
//! The check is a command, [`LoadCheck`], that the authority issues after
//! a command that wrote near pieces (`EditHistory::place`,
//! `remove_piece`, `apply`, `destroy`), never per tick. It names the
//! storage bricks the command wrote; the world reads the whole structure
//! connected to the pieces in or next to them, and the pieces past their
//! limits fall as debris objects at rest, outermost first, in key order,
//! under fresh serials (the burn-out settle's way), with the mortar left
//! touching nothing (it falls as particles, as the loose mortar). A world
//! without pieces never issues it.

mod check;
mod graph;
mod source;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_graph;
#[cfg(test)]
mod tests_preview;
#[cfg(test)]
mod tests_residue;
#[cfg(test)]
mod tests_sim;

use glam::IVec3;

use super::BrickWrites;
use super::debris::{self, DebrisKind, Fate, MAX_DEBRIS_OBJECTS, Piece};
use super::post::MAX_PLAN_REMNANTS;
use super::props::PostTables;
use crate::command::{CommandError, CommandOutcome};
use crate::consts::brick_index_v;
use crate::materials::MaterialRegistry;
use crate::world::World;

use graph::{FACES, Graph, Kind};
pub(crate) use source::{Overlay, Source};

/// No entry.
const NONE: u32 = u32::MAX;

/// Storage bricks one check reads at most (a structure of
/// about 2,000 m³ of mixed bricks); past it nothing falls and the
/// outcome says so.
pub const MAX_LOAD_BRICKS: usize = 1 << 15;
/// Pieces one check numbers at most; past it nothing
/// falls.
pub const MAX_LOAD_PIECES: usize = 1 << 17;
/// Storage bricks per axis a [`LoadCheck`] may name.
pub const MAX_LOAD_CHECK_BRICKS: i32 = 256;
/// Storage bricks per axis of one check the simulation issues
/// ([`World::load_checks_near`]): 2 m, so the box scan
/// stays a few thousand page lookups.
pub const SIM_CHECK_BRICKS: i32 = 16;

/// Check the load of the pieces in or next to level 0 storage bricks
/// `min..=max` (global brick coordinates, inclusive): what a command
/// wrote ([`CommandKind::CheckLoad`](crate::CommandKind::CheckLoad)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LoadCheck {
    /// Lowest brick.
    pub min: IVec3,
    /// Highest brick.
    pub max: IVec3,
}

impl LoadCheck {
    /// The check of the bricks `keys` span; `None` for none.
    pub fn spanning(keys: impl IntoIterator<Item = IVec3>) -> Option<Self> {
        let mut it = keys.into_iter();
        let first = it.next()?;
        let (min, max) = it.fold((first, first), |(lo, hi), k| (lo.min(k), hi.max(k)));
        Some(Self { min, max })
    }

    /// Whether the fields are in range.
    pub fn is_valid(&self) -> bool {
        let d = self.max - self.min;
        d.cmpge(IVec3::ZERO).all() && d.cmplt(IVec3::splat(MAX_LOAD_CHECK_BRICKS)).all()
    }
}

/// Per-material data of the check.
#[derive(Debug, Clone)]
pub(crate) struct Limits {
    /// Holds things up.
    pub supports: [bool; 256],
    /// A joint material.
    pub mortar: [bool; 256],
    /// The joint materials when there are at most four (`None`: more),
    /// for a brick's test eight voxels at a time.
    pub mortar_ids: Option<([u8; 4], usize)>,
    /// Cantilever limit in pieces (`u8::MAX`: none).
    pub cantilever: [u8; 256],
    /// Span limit in pieces (`u8::MAX`: none).
    pub span: [u8; 256],
}

impl Limits {
    /// The tables of `materials`.
    pub(crate) fn new(materials: &MaterialRegistry) -> Self {
        let mut l = Limits {
            supports: [false; 256],
            mortar: [false; 256],
            mortar_ids: None,
            cantilever: [u8::MAX; 256],
            span: [u8::MAX; 256],
        };
        for id in 1..=255u8 {
            let i = id as usize;
            let p = materials.physics(id);
            l.supports[i] = p.supports && p.transmits;
            l.mortar[i] = p.mortar;
        }
        let mut ids = ([0u8; 4], 0usize);
        for id in (1..=255u8).filter(|&id| l.mortar[id as usize]) {
            if ids.1 == ids.0.len() {
                ids.1 = usize::MAX;
                break;
            }
            ids.0[ids.1] = id;
            ids.1 += 1;
        }
        l.mortar_ids = (ids.1 != usize::MAX).then_some(ids);
        for id in 1..=255u8 {
            let p = materials.physics(id);
            l.cantilever[id as usize] = p.cantilever_pieces.unwrap_or(u8::MAX);
            l.span[id as usize] = p.span_pieces.unwrap_or(u8::MAX);
        }
        l
    }
}

/// What a [`LoadCheck`] writes ([`World::plan_load`]).
#[derive(Debug, Clone, Default)]
pub struct LoadPlan {
    /// The level 0 bricks that change.
    pub writes: BrickWrites,
    /// Debris objects at rest: global voxels with materials,
    /// ascending `(z, y, x)`, outermost piece first.
    pub objects: Vec<Vec<(IVec3, u8)>>,
    /// Voxels removed as remnants (small pieces, mortar left touching
    /// nothing), global, ascending `(z, y, x)`.
    pub remnants: Vec<(IVec3, u8)>,
    /// Pieces that fell.
    pub dropped: u32,
    /// Pieces the check numbered.
    pub pieces: u32,
    /// The structure was too big to tell (nothing falls).
    pub capped: bool,
}

impl World {
    /// The check of the pieces in or next to storage bricks `keys`, or
    /// `None` when there is none there: what the authority issues after
    /// a command that wrote `keys` (`EditHistory`).
    pub fn load_check_for(&self, keys: impl IntoIterator<Item = IVec3>) -> Option<LoadCheck> {
        if self.structure_layer.is_empty() {
            return None;
        }
        let check = LoadCheck::spanning(keys)?;
        let limits = Limits::new(&self.materials);
        graph::any_seed(Source::of(self), check.min - 1, check.max + 1, &limits).then_some(check)
    }

    /// Whether a voxel rewritten from `old` to `new` may leave a piece
    /// without support, judging materials only: it held things up (a
    /// supporting material, as the check reads it) and no longer does.
    /// See [`World::write_removes_support`] for a voxel's full rule.
    pub fn removes_support(&self, old: u8, new: u8) -> bool {
        let holds = |m: u8| {
            let p = self.materials.physics(m);
            m != 0 && p.supports && p.transmits
        };
        holds(old) && !holds(new)
    }

    /// Whether writing `new` into level 0 voxel `v` may leave a piece
    /// without support: [`World::removes_support`] of its materials, or a
    /// piece voxel becoming another material, which turns it into residue
    /// that grounds nothing. A damage variant of its own base stays the
    /// piece. The simulation collects the bricks of such writes for
    /// [`World::load_checks_near`].
    pub fn write_removes_support(&self, v: IVec3, new: u8) -> bool {
        let i = brick_index_v((v & 7).as_uvec3());
        self.brick_writes_remove_support(v >> 3, std::iter::once((i, new)))
    }

    /// Whether one of `writes` (voxel index, new material) into storage
    /// brick `gb` may leave a piece without support
    /// ([`World::write_removes_support`]), reading the brick and its
    /// structure page once (a fire's 90,000 writes a tick).
    pub fn brick_writes_remove_support(
        &self,
        gb: IVec3,
        mut writes: impl Iterator<Item = (usize, u8)>,
    ) -> bool {
        let r = self.brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()));
        let old = self.expand_brick(r);
        let page = self.structure_layer.page(gb);
        writes.any(|(i, new)| {
            let old = old.get_index(i);
            self.removes_support(old, new)
                || old != new
                    && new != 0
                    && page.is_some_and(|p| crate::attr::StructureByte(p[i]).colour() != 0)
        })
    }

    /// The checks of the pieces near storage bricks `keys` that the
    /// simulation's rules or settle wrote: `keys` is sorted and
    /// deduplicated in place, bricks with no structure page within one
    /// brick are dropped, the rest are grouped in key order into boxes of
    /// at most [`SIM_CHECK_BRICKS`] per axis (two fires far apart are two
    /// checks, never one huge box), and the boxes with pieces or joints
    /// near them are returned, in that order. Deterministic: the world
    /// and the key set decide it, not the write order.
    pub fn load_checks_near(&self, keys: &mut Vec<IVec3>) -> Vec<LoadCheck> {
        let mut out = Vec::new();
        if self.structure_layer.is_empty() || keys.is_empty() {
            return out;
        }
        keys.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        keys.dedup();
        graph::retain_near_pages(self, keys);
        let mut boxes: Vec<LoadCheck> = Vec::new();
        for &k in keys.iter() {
            let fits = |b: &LoadCheck| {
                (b.max.max(k) - b.min.min(k))
                    .cmplt(IVec3::splat(SIM_CHECK_BRICKS))
                    .all()
            };
            match boxes.iter_mut().find(|b| fits(b)) {
                Some(b) => {
                    b.min = b.min.min(k);
                    b.max = b.max.max(k);
                }
                None => boxes.push(LoadCheck { min: k, max: k }),
            }
        }
        for b in boxes {
            if let Some(check) = self.load_check_for([b.min, b.max]) {
                out.push(check);
            }
        }
        out
    }

    /// How many pieces the check of storage bricks `keys` would drop if
    /// the bricks were as `over` lays them (the placement preview's dry
    /// run): the same box, seeds and graph as the check the history
    /// issues after the step, read through the overlay. `None` when the
    /// structure is too big to tell.
    pub(crate) fn forecast_load(&self, over: &Overlay, keys: &[IVec3]) -> Option<u32> {
        let Some(check) = LoadCheck::spanning(keys.iter().copied()) else {
            return Some(0);
        };
        if !check.is_valid() {
            return Some(0);
        }
        let src = Source {
            world: self,
            over: Some(over),
        };
        let limits = Limits::new(&self.materials);
        let seeds = graph::seed_bricks(src, check.min - 1, check.max + 1, &limits);
        if seeds.is_empty() {
            return Some(0);
        }
        let g = Graph::build(src, &seeds, &limits).ok()?;
        Some(check::failing(&g, &limits).len() as u32)
    }

    /// What [`LoadCheck`] `cmd` would write now (reads only).
    pub fn plan_load(&self, cmd: &LoadCheck) -> LoadPlan {
        let mut plan = LoadPlan::default();
        if self.structure_layer.is_empty() || !cmd.is_valid() {
            return plan;
        }
        let limits = Limits::new(&self.materials);
        let seeds = graph::seed_bricks(Source::of(self), cmd.min - 1, cmd.max + 1, &limits);
        if seeds.is_empty() {
            return plan;
        }
        let g = match Graph::build(Source::of(self), &seeds, &limits) {
            Ok(g) => g,
            Err(e) => {
                log::debug!("load check: structure too big ({e:?}), nothing falls");
                plan.capped = true;
                return plan;
            }
        };
        plan.pieces = g.pieces.len() as u32;
        let failed = check::failing(&g, &limits);
        if failed.is_empty() {
            return plan;
        }
        plan.dropped = failed.len() as u32;
        // Each failing piece's voxels.
        let mut order = vec![NONE; g.pieces.len()];
        for (i, f) in failed.iter().enumerate() {
            order[f.id as usize] = i as u32;
        }
        let voxels = g.piece_voxels(self, &order, failed.len());
        // Mortar left touching no piece that stays and no ground.
        let gone = |id: u32| order[id as usize] != NONE;
        let mut joints: Vec<IVec3> = Vec::new();
        for list in &voxels {
            for &(v, _) in list {
                for d in FACES {
                    if g.kind(self, v + d, &limits) == Kind::Joint {
                        joints.push(v + d);
                    }
                }
            }
        }
        joints.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        joints.dedup();
        let mut remnants: Vec<(IVec3, u8)> = Vec::new();
        for j in joints {
            let held = FACES.iter().any(|d| match g.kind(self, j + *d, &limits) {
                Kind::Piece(p) => !gone(p),
                Kind::Ground => true,
                Kind::Joint | Kind::Open => false,
            });
            if !held {
                remnants.push((j, self.get_voxel(0, j)));
            }
        }
        // Fates (the rules): objects while the budget lasts, small or
        // granular pieces fall as remnants.
        let t = PostTables::new(&self.materials);
        let pieces: Vec<Piece> = voxels
            .into_iter()
            .zip(&failed)
            .map(|(voxels, f)| Piece {
                voxels,
                key: f.id,
                kind: DebrisKind::Detached,
            })
            .collect();
        let (fates, _) = debris::classify(&pieces, &t, MAX_DEBRIS_OBJECTS);
        let mut cleared: Vec<IVec3> = remnants.iter().map(|r| r.0).collect();
        for (p, fate) in pieces.into_iter().zip(fates) {
            cleared.extend(p.voxels.iter().map(|v| v.0));
            match fate {
                Fate::Object => plan.objects.push(p.voxels),
                Fate::Deposit | Fate::Delete => remnants.extend(p.voxels),
            }
        }
        // The bricks, with the voxels cleared.
        cleared.sort_unstable_by_key(|v: &IVec3| {
            let b: IVec3 = *v >> 3;
            (b.z, b.y, b.x, v.z, v.y, v.x)
        });
        for group in cleared.chunk_by(|a: &IVec3, b: &IVec3| (*a >> 3) == (*b >> 3)) {
            let gb: IVec3 = group[0] >> 3;
            let mut brick =
                self.expand_brick(self.brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3())));
            for v in group {
                brick.set_index(brick_index_v((*v & 7).as_uvec3()), 0);
            }
            plan.writes.bricks.push((gb, brick));
        }
        remnants.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
        let stride = remnants.len().div_ceil(MAX_PLAN_REMNANTS).max(1);
        plan.remnants = remnants.into_iter().step_by(stride).collect();
        plan
    }

    /// Apply [`LoadCheck`] `cmd` (the arm of `World::apply_command`):
    /// [`World::plan_load`], write the bricks, create the debris objects
    /// at rest under fresh serials (refused ones fall as remnants) and
    /// hand the remnants to the observer.
    pub(crate) fn apply_check_load(
        &mut self,
        cmd: &LoadCheck,
    ) -> Result<CommandOutcome, CommandError> {
        if !cmd.is_valid() {
            return Err(CommandError::Invalid("load check box"));
        }
        let plan = self.plan_load(cmd);
        self.apply_load_plan(cmd, plan)
    }

    /// Write `plan`, [`World::plan_load`] of `cmd` against the world as it
    /// is now (see [`World::apply_check_load`]).
    pub(crate) fn apply_load_plan(
        &mut self,
        cmd: &LoadCheck,
        plan: LoadPlan,
    ) -> Result<CommandOutcome, CommandError> {
        if !cmd.is_valid() {
            return Err(CommandError::Invalid("load check box"));
        }
        if plan.writes.is_empty() {
            return Ok(CommandOutcome::LoadChecked {
                dropped: 0,
                objects: 0,
                remnants: 0,
            });
        }
        self.destroy_preflight(&plan.writes)?;
        let bytes: Vec<_> = plan.objects.iter().map(|p| self.structure_of(p)).collect();
        let remnant_bytes = self.structure_of(&plan.remnants);
        let mut changed = Vec::with_capacity(plan.writes.len());
        for (gb, b) in &plan.writes.bricks {
            let bi = brick_index_v((*gb & 7).as_uvec3());
            if self.edit_brick(0, *gb >> 3, bi, |dst| *dst = *b)? {
                changed.push(*gb);
            }
        }
        self.propagate_changed(changed)?;
        for (piece, bytes) in plan.objects.iter().zip(&bytes) {
            self.drop_taken_structure(piece, bytes);
        }
        self.drop_taken_structure(&plan.remnants, &remnant_bytes);
        let mut objects = 0;
        let mut refused = Vec::new();
        for (piece, bytes) in plan.objects.iter().zip(&bytes) {
            let serial = self.objects.allocate_applied_serial();
            match self.object_from_structured_voxels(piece, bytes, serial) {
                Ok(Some(_)) => objects += 1,
                Ok(None) => {}
                Err(e) => {
                    log::debug!("load check: debris object not made: {e}");
                    refused.extend_from_slice(piece);
                }
            }
        }
        let remnants = super::apply::with_refused(&plan.remnants, refused);
        let count = remnants.len() as u32;
        if self.observe.particles_enabled() && !remnants.is_empty() {
            self.observe.record_remnants(crate::observe::RemnantBatch {
                origin: remnants[0].0,
                force: 0,
                throw: 0,
                step: self.clock.step,
                voxels: remnants,
            });
        }
        Ok(CommandOutcome::LoadChecked {
            dropped: plan.dropped,
            objects,
            remnants: count,
        })
    }
}
