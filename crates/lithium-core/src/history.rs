//! Undo and redo for brush edits (§4.5), on the command path.
//!
//! Before an edit command is applied, [`EditHistory::apply`] snapshots
//! what it is about to change: the level 0 bricks the brush touches and,
//! at every coarser level, the bricks propagation will rebuild (each as
//! empty, uniform or a copy of the brick); a coarse chunk that is still
//! unloaded (derived again when it loads, rebuilt whole in a world
//! without a chunk base) is recorded as such. The snapshot is a
//! [`Restore`]. Undo issues it as a [`CommandKind::Restore`] through
//! [`World::apply_command`] (undo is a forward command),
//! after reading the same keys again: that becomes the redo
//! entry. Pools, dirty sets and the edited-chunk set stay consistent and
//! the GPU mirror sees the restore next frame.
//!
//! Cutting a region into an object ([`EditHistory::cut`]) is an edit that
//! also records the object it created, by serial: undoing it restores the
//! voxels and deletes the object (if it still exists; an object already
//! stamped back into the world is not tracked), redoing it removes the
//! voxels again and recreates the object, under the same serial, as it
//! was when undone.
//!
//! Placement records (`crate::place::records`) ride along: every record
//! whose storage bricks a step snapshots is snapshotted with them (a
//! command may delete it once its pieces are gone), and a placement
//! records its new serial as absent, so undo deletes the record and redo
//! brings it back ([`EditHistory::place`], [`EditHistory::remove_piece`]).
//!
//! Edits made while a mouse button is held form one *stroke* and undo as a
//! unit ([`EditHistory::begin_stroke`]); each key is snapshotted only the
//! first time a stroke touches it. Memory is capped: the oldest entries are
//! dropped first.

use std::collections::{HashSet, VecDeque};

use glam::IVec3;

use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::command::restore::brick_patch;
use crate::command::{
    BrickPatch, BrickValue, ChunkPatch, Command, CommandError, CommandKind, CommandOutcome,
    CutCommand, FixedEdit, Restore,
};
use crate::consts::{BRICK_SHIFT, BRICK_VOXELS, brick_index_v};
use crate::destruct::{BrickWrites, DestroyPlan, DestroyReport};
use crate::edit::{ChunkRange, Coverage, Edit};
use crate::edited::ChunkKey;
use crate::object::ObjectState;
use crate::packed::PackedChunk;
use crate::place::PlacementPatch;
use crate::propagate::{CoarseSource, coarse_brick_ranges};
use crate::world::World;

/// Default memory cap of an [`EditHistory`]: 256 MiB.
pub const DEFAULT_HISTORY_BYTES: usize = 256 << 20;

/// One undo step (a stroke): the values to write back.
#[derive(Debug, Clone, Default)]
struct Entry {
    restore: Restore,
    bytes: usize,
}

fn brick_snap_bytes(p: &BrickPatch) -> usize {
    size_of::<BrickPatch>()
        + match p.value {
            BrickValue::Mixed(_) => size_of::<Brick>(),
            _ => 0,
        }
        + p.structure.as_ref().map_or(0, |_| BRICK_VOXELS)
}

fn object_snap_bytes(p: &PackedChunk) -> usize {
    size_of::<(PackedChunk, ObjectState)>()
        + p.mixed.len() * size_of::<Brick>()
        + p.structure.len() * (size_of::<crate::attr::StructurePage>() + BRICK_VOXELS)
}

fn chunk_snap_bytes(p: &Option<PackedChunk>) -> usize {
    size_of::<ChunkPatch>()
        + p.as_ref().map_or(0, |p| {
            size_of::<ChunkData>() + p.mixed.len() * size_of::<Brick>()
        })
}

fn restore_bytes(r: &Restore) -> usize {
    r.bricks.iter().map(brick_snap_bytes).sum::<usize>()
        + r.chunks
            .iter()
            .map(|c| chunk_snap_bytes(&c.packed))
            .sum::<usize>()
        + r.create
            .iter()
            .map(|o| object_snap_bytes(&o.packed))
            .sum::<usize>()
        + r.remove.len() * size_of::<u64>()
        + r.placements.len() * size_of::<PlacementPatch>()
        + r.foliage
            .iter()
            .map(|p| {
                size_of::<crate::foliage::FoliagePatch>()
                    + p.job
                        .as_ref()
                        .map_or(0, |j| j.voxels.len() * size_of::<IVec3>())
            })
            .sum::<usize>()
}

/// [`EditHistory::mark`]: lengths of the open stroke's bricks, chunks
/// and placements, and its bytes.
type Mark = (usize, usize, usize, usize);

/// Undo/redo stacks of brush edits with a memory cap.
#[derive(Debug)]
pub struct EditHistory {
    undo: VecDeque<Entry>,
    redo: Vec<Entry>,
    /// The stroke being recorded.
    open: Option<Entry>,
    seen_bricks: HashSet<(u8, IVec3, u16)>,
    seen_chunks: HashSet<ChunkKey>,
    /// Placement records the open stroke snapshotted.
    seen_records: HashSet<u64>,
    /// Whether `open` was opened for a single edit (closed after it).
    implicit: bool,
    /// Bytes held by `undo`, `redo` and `open`.
    bytes: usize,
    cap: usize,
}

impl Default for EditHistory {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_BYTES)
    }
}

impl EditHistory {
    /// An empty history holding at most about `cap_bytes` of snapshots.
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            open: None,
            seen_bricks: HashSet::new(),
            seen_chunks: HashSet::new(),
            seen_records: HashSet::new(),
            implicit: false,
            bytes: 0,
            cap: cap_bytes,
        }
    }

    /// Steps that can be undone (an open stroke counts once).
    pub fn undo_depth(&self) -> usize {
        self.undo.len() + self.open.as_ref().is_some_and(|e| !e.restore.is_empty()) as usize
    }

    /// Steps that can be redone.
    pub fn redo_depth(&self) -> usize {
        self.redo.len()
    }

    /// Bytes of snapshots held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Forget everything (e.g. after loading a world).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open = None;
        self.seen_bricks.clear();
        self.seen_chunks.clear();
        self.seen_records.clear();
        self.bytes = 0;
    }

    /// Start a stroke: edits until [`EditHistory::end_stroke`] undo as one
    /// step. Ends any stroke still open.
    pub fn begin_stroke(&mut self) {
        self.end_stroke();
        self.open = Some(Entry::default());
        self.seen_bricks.clear();
        self.seen_chunks.clear();
        self.seen_records.clear();
    }

    /// Finish the current stroke (no-op if none is open).
    pub fn end_stroke(&mut self) {
        if let Some(mut e) = self.open.take() {
            // Finest level first: a coarse level is restored after the
            // finer one it may be rebuilt from (see `swap`).
            e.restore.bricks.sort_by_key(|b| b.level);
            e.restore.chunks.sort_by_key(|c| c.level);
            if e.restore.is_empty() {
                self.bytes -= e.bytes;
            } else {
                self.undo.push_back(e);
            }
            self.enforce_cap();
        }
    }

    /// Quantise `edit` to a command ([`FixedEdit::from_edit`]), snapshot
    /// what it will change, then apply it ([`CommandKind::Edit`]). Clears
    /// the redo stack. Outside a stroke the edit is its own undo step.
    /// Refused with [`CommandError::Unloaded`] (nothing recorded) while a
    /// level 0 chunk the brush touches is not loaded.
    pub fn apply(
        &mut self,
        world: &mut World,
        edit: &Edit,
    ) -> Result<Option<ChunkRange>, CommandError> {
        self.apply_fixed(world, &FixedEdit::from_edit(edit))
    }

    /// [`EditHistory::apply`] of an already quantised edit. Placed pieces
    /// near it that it leaves past their load limits fall in the same
    /// step.
    pub fn apply_fixed(
        &mut self,
        world: &mut World,
        edit: &FixedEdit,
    ) -> Result<Option<ChunkRange>, CommandError> {
        self.with_load_check(world, |h, world| {
            let e = edit.to_edit();
            h.snapshot(world, &e)?;
            let outcome = world.issue(CommandKind::Edit(*edit));
            if outcome.is_ok() {
                h.clear_redo();
            }
            h.close_implicit();
            let keys = e
                .span(&world.levels[0])
                .map_or_else(Vec::new, |s| vec![s.bmin, s.bmax]);
            match outcome? {
                CommandOutcome::Edited(r) => Ok((r, keys)),
                _ => Ok((None, keys)),
            }
        })
    }

    /// Record what `edit` (as applied) will change into the open stroke,
    /// opening an implicit one-edit stroke if none is open. Fails,
    /// recording nothing, if the region is not loaded. The caller clears
    /// the redo stack once the command applied.
    fn snapshot(&mut self, world: &World, edit: &Edit) -> Result<(), CommandError> {
        if !world.edit_region_loaded(edit) {
            return Err(CommandError::Unloaded);
        }
        let Some(span) = edit.span(&world.levels[0]) else {
            return Err(CommandError::Unloaded);
        };
        self.open_implicit();
        let local = edit.local();
        let level0: Vec<IVec3> = span
            .bricks()
            .filter(|&gb| local.coverage(gb << BRICK_SHIFT as i32) != Coverage::Outside)
            .collect();
        let coarse = coarse_brick_ranges(span.bmin, span.bmax, world.levels.len())
            .map(|(level, range)| (level, range.iter().collect()))
            .collect();
        self.snapshot_keys(world, &level0, coarse);
        Ok(())
    }

    /// Open an implicit one-command stroke if none is open.
    fn open_implicit(&mut self) {
        let implicit = self.open.is_none();
        if implicit {
            self.begin_stroke();
        }
        self.implicit = implicit;
    }

    /// Snapshot level 0 bricks `level0` (global brick coordinates) and,
    /// per coarser level, the coarse bricks `coarse` above them that
    /// propagation may rebuild (or the whole coarse chunk when it is
    /// unloaded), each key once per stroke.
    fn snapshot_keys(&mut self, world: &World, level0: &[IVec3], coarse: Vec<(usize, Vec<IVec3>)>) {
        let open = self
            .open
            .as_mut()
            .expect("history invariant: a stroke is open");
        let seen = &mut self.seen_bricks;
        let mut snap = |level: usize, chunk: IVec3, brick: u16, open: &mut Entry| {
            if seen.insert((level as u8, chunk, brick)) {
                let patch = brick_patch(world, level, chunk, brick);
                open.bytes += brick_snap_bytes(&patch);
                open.restore.bricks.push(patch);
            }
        };
        for &gb in level0 {
            snap(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()) as u16, open);
            // The records covering it, which the command may delete.
            for &serial in world.placements.at_brick(gb) {
                if self.seen_records.insert(serial) {
                    open.bytes += size_of::<PlacementPatch>();
                    open.restore.placements.push(PlacementPatch {
                        serial,
                        record: world.placement(serial).copied(),
                    });
                }
            }
        }
        // Coarse chunks this edit's propagation rebuilds whole, at the
        // previous level: the bricks above them are rebuilt too, so they
        // are snapshotted although their fine chunk is unloaded now.
        let (mut whole_below, mut whole_here) = (Vec::new(), Vec::new());
        for (level, keys) in coarse {
            std::mem::swap(&mut whole_below, &mut whole_here);
            whole_here.clear();
            for gb in keys {
                let will_load = whole_below.contains(&(gb >> 2));
                let source = world.coarse_source_if(level, gb, will_load);
                match source {
                    CoarseSource::Skip | CoarseSource::Outside => {}
                    CoarseSource::Brick { chunk, .. } => {
                        snap(
                            level,
                            chunk,
                            brick_index_v((gb & 7).as_uvec3()) as u16,
                            open,
                        );
                    }
                    CoarseSource::WholeChunk(coord) | CoarseSource::Derived(coord) => {
                        // Derived: propagation leaves it to the streamer,
                        // which may derive it with this edit before an
                        // undo; the marker derives it again then.
                        if matches!(source, CoarseSource::WholeChunk(_))
                            && !whole_here.contains(&coord)
                        {
                            whole_here.push(coord);
                        }
                        if self.seen_chunks.insert((level as u8, coord)) {
                            open.bytes += chunk_snap_bytes(&None);
                            open.restore.chunks.push(ChunkPatch {
                                level: level as u8,
                                coord,
                                packed: None,
                            });
                        }
                    }
                }
            }
        }
        self.bytes = self
            .undo
            .iter()
            .chain(&self.redo)
            .map(|e| e.bytes)
            .sum::<usize>()
            + open.bytes;
    }

    /// Snapshot exactly the level 0 bricks of `writes` and the coarse
    /// bricks above them into the open stroke (an implicit one-command
    /// stroke if none is open), then apply them with `issue` (the command
    /// that writes them). One call is one undoable step of the stroke; on
    /// error nothing is recorded. The general form behind
    /// [`EditHistory::destroy`]: adds debris objects and the granular
    /// settle to the same stroke.
    pub fn apply_bricks<T>(
        &mut self,
        world: &mut World,
        writes: &BrickWrites,
        issue: impl FnOnce(&mut World) -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        self.apply_keys(world, writes.keys().collect(), 0..0, issue)
    }

    /// [`EditHistory::apply_bricks`] for level 0 storage bricks `level0`;
    /// `created` names a placement record the command creates (recorded
    /// as absent, so undo deletes it).
    fn apply_keys<T>(
        &mut self,
        world: &mut World,
        level0: Vec<IVec3>,
        created: std::ops::Range<u64>,
        issue: impl FnOnce(&mut World) -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        if level0
            .iter()
            .any(|gb| !crate::command::restore::loaded(world, 0, *gb >> 3))
        {
            return Err(CommandError::Unloaded);
        }
        self.open_implicit();
        let mark = self.mark();
        let mut coarse = Vec::new();
        let mut keys = level0.clone();
        for level in 1..world.levels.len() {
            for k in &mut keys {
                *k >>= 1;
            }
            keys.sort_unstable_by_key(|v| (v.z, v.y, v.x));
            keys.dedup();
            coarse.push((level, keys.clone()));
        }
        self.snapshot_keys(world, &level0, coarse);
        for serial in created {
            if !self.seen_records.insert(serial) {
                continue;
            }
            let open = self
                .open
                .as_mut()
                .expect("history invariant: a stroke is open");
            open.bytes += size_of::<PlacementPatch>();
            self.bytes += size_of::<PlacementPatch>();
            open.restore.placements.push(PlacementPatch {
                serial,
                record: None,
            });
        }
        match issue(world) {
            Ok(v) => {
                self.clear_redo();
                self.close_implicit();
                Ok(v)
            }
            Err(e) => {
                self.rewind(mark);
                self.close_implicit();
                Err(e)
            }
        }
    }

    /// Apply a destroy event as an undoable step: `plan` (computed ahead,
    /// on a worker or in place) if it still matches the world, otherwise
    /// the command is recomputed now so the snapshot covers exactly what
    /// it writes. Issues `CommandKind::Destroy` at the current step.
    /// Undo restores the voxels (without the event's wear) and deletes the
    /// event's debris objects
    /// (by serial, like a cut); redo recreates them as they were when
    /// undone. The granular settle is part of the plan's writes, so the
    /// whole event is one step.
    pub fn destroy(
        &mut self,
        world: &mut World,
        plan: DestroyPlan,
    ) -> Result<DestroyReport, CommandError> {
        self.with_load_check(world, |h, world| h.destroy_step(world, plan))
    }

    /// [`EditHistory::destroy`] without the checks: the report and the
    /// storage bricks written (with a felled tree's).
    fn destroy_step(
        &mut self,
        world: &mut World,
        plan: DestroyPlan,
    ) -> Result<(DestroyReport, Vec<IVec3>), CommandError> {
        let mut plan = if world.destroy_plan_current(&plan) {
            plan
        } else {
            world.plan_destroy(&plan.command)?
        };
        // Nothing changes the world between here and the apply; tall
        // grown wood is followed before the snapshot.
        plan.verified = true;
        world.fell_tall(&mut plan);
        let keys: Vec<IVec3> = plan.writes.keys().collect();
        // The bricks the event only wore are snapshotted too, so undo
        // takes its wear back (a restored brick keeps none).
        let mut snapshot = keys.clone();
        snapshot.extend(plan.wear.iter().map(|&(v, _, _)| v >> 3i32));
        snapshot.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        snapshot.dedup();
        let debris = (plan.command.serial, plan.debris.len() as u64);
        let command = Command::local(CommandKind::Destroy(plan.command));
        let (_, report) = self.apply_keys(world, snapshot, 0..0, |w| {
            let step = w.clock.step;
            w.apply_command_planned(&command, step, Some(plan))
        })?;
        if let (Some(first), n) = debris
            && n > 0
        {
            // Into the explicit stroke still open, or the step
            // `apply_bricks` just closed.
            let entry = match self.open.as_mut() {
                Some(e) => Some(e),
                None => self.undo.back_mut(),
            };
            if let Some(e) = entry {
                e.restore.remove.extend(first..first + n);
                e.bytes += n as usize * size_of::<u64>();
                self.bytes += n as usize * size_of::<u64>();
            }
        }
        Ok((
            report.expect("history invariant: a destroy command reports"),
            keys,
        ))
    }

    /// A new step was applied: what was undone can no longer be redone.
    fn clear_redo(&mut self) {
        for e in self.redo.drain(..) {
            self.bytes -= e.bytes;
        }
    }

    /// Close the stroke [`EditHistory::snapshot`] opened implicitly.
    fn close_implicit(&mut self) {
        if std::mem::take(&mut self.implicit) {
            self.end_stroke();
        }
    }

    /// Cut the solid voxels inside the command's region into a new object
    /// ([`CommandKind::Cut`]) and remove them from the world as an
    /// undoable edit (part of the open stroke, if any). Returns the new
    /// object's serial, or `Ok(None)` if there was nothing to cut
    /// (nothing is recorded then). Leaves the cut leaves without wood
    /// fall in the same step.
    pub fn cut(
        &mut self,
        world: &mut World,
        cut: &CutCommand,
    ) -> Result<Option<u64>, CommandError> {
        let keys = world
            .edit_brick_span(&cut.region.to_edit())
            .map_or_else(Vec::new, |(lo, hi)| vec![lo, hi]);
        self.with_foliage_check(world, |h, world| h.cut_step(world, cut).map(|r| (r, keys)))
    }

    /// [`EditHistory::cut`] without the foliage check.
    fn cut_step(
        &mut self,
        world: &mut World,
        cut: &CutCommand,
    ) -> Result<Option<u64>, CommandError> {
        let mark = self.mark();
        self.snapshot(world, &cut.region.to_edit().with_material(0))?;
        let outcome = world.issue(CommandKind::Cut(*cut));
        let id = match outcome {
            Ok(CommandOutcome::Cut(Some(id))) => id,
            other => {
                // No voxels changed: forget what this call recorded.
                self.rewind(mark);
                self.close_implicit();
                return other.map(|_| None);
            }
        };
        self.open
            .as_mut()
            .expect("history invariant: a stroke is open")
            .restore
            .remove
            .push(cut.serial);
        self.clear_redo();
        self.close_implicit();
        Ok(Some(id))
    }

    /// Where the open stroke is, to undo a snapshot that turned out to be
    /// for nothing.
    fn mark(&self) -> Option<Mark> {
        self.open.as_ref().map(|e| {
            (
                e.restore.bricks.len(),
                e.restore.chunks.len(),
                e.restore.placements.len(),
                e.bytes,
            )
        })
    }

    /// Drop what was recorded since `mark` (and the seen keys with it).
    fn rewind(&mut self, mark: Option<Mark>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let (b, c, r, bytes) = mark.unwrap_or((0, 0, 0, 0));
        for p in open.restore.bricks.drain(b..) {
            self.seen_bricks.remove(&(p.level, p.chunk, p.brick));
        }
        for p in open.restore.chunks.drain(c..) {
            self.seen_chunks.remove(&(p.level, p.coord));
        }
        for p in open.restore.placements.drain(r..) {
            self.seen_records.remove(&p.serial);
        }
        self.bytes -= open.bytes - bytes;
        open.bytes = bytes;
    }

    /// Undo the last step: issue its snapshot as a
    /// [`CommandKind::Restore`]. Returns `Ok(false)` if there is nothing
    /// to undo. On error (a level 0 chunk unloaded, a full pool) the
    /// world is unchanged and the entry kept.
    pub fn undo(&mut self, world: &mut World) -> Result<bool, CommandError> {
        self.end_stroke();
        let Some(mut entry) = self.undo.pop_back() else {
            return Ok(false);
        };
        match swap(world, &mut entry) {
            Ok(inverse) => {
                self.bytes = self.bytes - entry.bytes + inverse.bytes;
                self.redo.push(inverse);
                self.enforce_cap();
                Ok(true)
            }
            Err(e) => {
                self.undo.push_back(entry);
                Err(e)
            }
        }
    }

    /// Redo the last undone step (another restore). Returns `Ok(false)`
    /// if there is none.
    pub fn redo(&mut self, world: &mut World) -> Result<bool, CommandError> {
        self.end_stroke();
        let Some(mut entry) = self.redo.pop() else {
            return Ok(false);
        };
        match swap(world, &mut entry) {
            Ok(inverse) => {
                self.bytes = self.bytes - entry.bytes + inverse.bytes;
                self.undo.push_back(inverse);
                self.enforce_cap();
                Ok(true)
            }
            Err(e) => {
                self.redo.push(entry);
                Err(e)
            }
        }
    }

    /// Drop the oldest undo entries (then redo entries) above the cap. The
    /// newest undo entry is always kept.
    fn enforce_cap(&mut self) {
        while self.bytes > self.cap && self.undo.len() > 1 {
            if let Some(e) = self.undo.pop_front() {
                self.bytes -= e.bytes;
            }
        }
        while self.bytes > self.cap && !self.redo.is_empty() {
            let e = self.redo.remove(0);
            self.bytes -= e.bytes;
        }
    }
}

/// Read the inverse of `entry`, then issue `entry` as a restore command.
/// Returns the inverse entry; on error `entry` is left as it was and
/// nothing changed.
fn swap(world: &mut World, entry: &mut Entry) -> Result<Entry, CommandError> {
    let inverse = world.restore_inverse(&entry.restore);
    let restore = std::mem::take(&mut entry.restore);
    let command = Command::local(CommandKind::Restore(Box::new(restore)));
    let step = world.clock.step;
    let result = world.apply_command(&command, step);
    if let CommandKind::Restore(r) = command.kind {
        entry.restore = *r;
    }
    result.map(|_| Entry {
        bytes: restore_bytes(&inverse),
        restore: inverse,
    })
}

mod foliage;
mod load;
mod place;
#[cfg(test)]
mod tests;
