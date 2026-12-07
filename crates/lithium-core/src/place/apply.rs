//! Applying a [`PlaceCommand`]: plan (rasterise, overlap mode, piece
//! colours, report) against the world as it is, refuse or write whole.
//! The dry run ([`World::place_preview`]) is the same plan without the
//! writes, plus the check against objects and moving boxes.

use std::collections::HashMap;

use glam::IVec3;

use super::pattern::Cell;
use super::raster::{for_each_voxel, sort_bricks};
use super::records::PlacementRecord;
use super::rotate::Yaw;
use super::{
    MAX_PLACE_VOXELS, MAX_UNTAKEN_PLACEMENTS, MaterialUse, Overlap, PlaceCommand, PlaceRefusal,
};
use crate::attr::StructureByte;
use crate::command::restore::loaded;
use crate::command::{CommandError, CommandOutcome};
use crate::consts::{BRICK_VOXELS, VOXELS_PER_METER, brick_index_v};
use crate::destruct::load::Overlay;
use crate::object::structure::grain_turn_matrix;
use crate::sweep::Aabb;
use crate::world::{World, WorldError};

/// What a placement would do: [`World::place_preview`]'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacePreview {
    /// Materials it would write and replace.
    pub report: MaterialUse,
    /// Pieces it would write at least one voxel of.
    pub pieces: u32,
    /// Level 0 storage bricks it would write, sorted (z, y, x).
    pub bricks: Vec<IVec3>,
    /// Pieces the load check would drop right after it (the limits): 0
    /// when the structure stands. `None` when not known: the structure is
    /// too big to tell, or the preview does not check (a removal's).
    pub falls: Option<u32>,
}

/// One voxel to write.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Write {
    pub(crate) v: IVec3,
    pub(crate) material: u8,
    pub(crate) byte: u8,
}

/// A checked placement, ready to write.
#[derive(Debug)]
pub(crate) struct Plan {
    /// Sorted by storage brick (z, y, x), then voxel.
    pub(crate) writes: Vec<Write>,
    pub(crate) bricks: Vec<IVec3>,
    pub(crate) pieces: u32,
    pub(crate) report: MaterialUse,
}

/// What a candidate voxel becomes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Want {
    /// Part of piece `piece`, grain in the source's frame (turned by the
    /// yaw when written), coloured by the planner.
    Piece { piece: u32, grain: u8 },
    /// Written with this structure byte as is.
    Fixed { byte: u8 },
}

/// A candidate voxel in the planning tables.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Candidate {
    v: IVec3,
    want: Want,
    material: u8,
    old: u8,
    write: bool,
}

impl Candidate {
    /// Voxel `v` to become `material` as `want`.
    pub(crate) fn new(v: IVec3, want: Want, material: u8) -> Self {
        Self {
            v,
            want,
            material,
            old: 0,
            write: false,
        }
    }
}

/// The six face neighbours.
const FACES: [IVec3; 6] = [
    IVec3::X,
    IVec3::NEG_X,
    IVec3::Y,
    IVec3::NEG_Y,
    IVec3::Z,
    IVec3::NEG_Z,
];

/// Candidates grouped by storage brick, with a per-brick lookup table.
struct Grid {
    cands: Vec<Candidate>,
    /// Storage brick to its slot table: candidate index + 1, 0 none.
    bricks: HashMap<IVec3, Box<[u32; BRICK_VOXELS]>>,
}

impl Grid {
    /// The candidate at voxel `v` (lookups only; nothing iterates the
    /// map).
    fn at(&self, v: IVec3) -> Option<&Candidate> {
        let t = self.bricks.get(&(v >> 3i32))?;
        let i = t[brick_index_v((v & 7).as_uvec3())];
        (i != 0).then(|| &self.cands[i as usize - 1])
    }
}

impl World {
    /// Plan `place` against the world as it is: every refusal except the
    /// movers'.
    fn plan_place(&self, place: &PlaceCommand) -> Result<Plan, CommandError> {
        let pattern = self
            .patterns
            .get(place.pattern)
            .cloned()
            .ok_or(CommandError::Invalid("unknown pattern"))?;
        pattern.check(place).map_err(CommandError::Invalid)?;
        for &m in &place.materials[..pattern.material_slots()] {
            if m == 0 || self.materials.name(m).is_none() {
                return Err(CommandError::Invalid("placement material"));
            }
        }
        if self.placements.get(place.serial).is_some() {
            return Err(PlaceRefusal::SerialInUse(place.serial).into());
        }
        let bounds = pattern.bounds(place);
        if (bounds.max - bounds.min).max_element() > MAX_PLACE_VOXELS {
            return Err(CommandError::Invalid("placement too large"));
        }
        let material = |slot: u8| place.materials[slot as usize % place.materials.len()];
        let mut cands = Vec::new();
        for_each_voxel(place.pose(), bounds, |v, p| {
            match pattern.classify(place, p) {
                Cell::Empty => {}
                Cell::Joint { slot } => cands.push(Candidate::new(
                    v,
                    Want::Fixed {
                        byte: StructureByte::BUILT,
                    },
                    material(slot),
                )),
                Cell::Piece { piece, slot, grain } => cands.push(Candidate::new(
                    v,
                    Want::Piece { piece, grain },
                    material(slot),
                )),
            }
        });
        let turn = grain_turn_matrix(Yaw::new(place.yaw).matrix_q20());
        self.plan_candidates(cands, place.overlap, &turn)
    }

    /// Plan writing `cands` (any order) against the world as it is, with
    /// overlap mode `overlap`; piece grains are turned by `turn`
    /// ([`grain_turn_matrix`]). Refused whole as
    /// [`World::apply_command`] would refuse it.
    pub(crate) fn plan_candidates(
        &self,
        mut cands: Vec<Candidate>,
        overlap: Overlap,
        turn: &[u8; 14],
    ) -> Result<Plan, CommandError> {
        if cands.is_empty() {
            return Err(PlaceRefusal::Nothing.into());
        }
        cands.sort_unstable_by_key(|c| {
            let k = c.v >> 3i32;
            (k.z, k.y, k.x, brick_index_v((c.v & 7).as_uvec3()))
        });
        let mut chunks: Vec<IVec3> = cands.iter().map(|c| c.v >> 6i32).collect();
        sort_bricks(&mut chunks);
        if chunks.iter().any(|&c| !loaded(self, 0, c)) {
            return Err(CommandError::Unloaded);
        }
        let mut grid = Grid {
            cands,
            bricks: HashMap::new(),
        };
        // Old voxels, the overlap mode and the lookup tables, a storage
        // brick at a time.
        let mut bricks = Vec::new();
        let mut start = 0;
        // Foliage and liquids count as air.
        let open = |m: u8| m == 0 || self.materials.replaceable(m) || self.materials.flows(m);
        while start < grid.cands.len() {
            let k = grid.cands[start].v >> 3i32;
            let end = start + grid.cands[start..].partition_point(|c| c.v >> 3i32 == k);
            let old =
                self.expand_brick(self.brick_ref(0, k >> 3i32, brick_index_v((k & 7).as_uvec3())));
            let mut table = Box::new([0u32; BRICK_VOXELS]);
            let mut any = false;
            for (i, c) in grid.cands.iter_mut().enumerate().take(end).skip(start) {
                let li = brick_index_v((c.v & 7).as_uvec3());
                c.old = old.get_index(li);
                c.write = match overlap {
                    Overlap::Refuse if !open(c.old) => {
                        return Err(PlaceRefusal::Occupied.into());
                    }
                    Overlap::FillAir => open(c.old),
                    _ => true,
                };
                any |= c.write;
                table[li] = i as u32 + 1;
            }
            if any {
                bricks.push(k);
            }
            grid.bricks.insert(k, table);
            start = end;
        }
        if bricks.is_empty() {
            return Err(PlaceRefusal::Nothing.into());
        }
        let colours = self.colour_pieces(&grid)?;
        if colours.is_empty() {
            // Joints alone would leave a record with no piece to keep it.
            return Err(PlaceRefusal::Nothing.into());
        }
        let mut written = [0u32; 256];
        let mut replaced = [0u32; 256];
        let mut foliage = [0u32; 256];
        let mut displaced = [0u32; 256];
        let mut writes = Vec::new();
        for c in grid.cands.iter().filter(|c| c.write) {
            let byte = match c.want {
                Want::Piece { piece, grain } => {
                    let colour = colours[colours.partition_point(|p| p.0 < piece)].1;
                    let g = turn[grain.min(StructureByte::GRAIN_AXES) as usize];
                    StructureByte::new(g, colour, true).map_or(0, |b| b.0)
                }
                Want::Fixed { byte } => byte,
            };
            let material = c.material;
            written[material as usize] += 1;
            if self.materials.flows(c.old) {
                displaced[c.old as usize] += 1;
            } else if self.materials.replaceable(c.old) {
                foliage[c.old as usize] += 1;
            } else if c.old != 0 {
                replaced[c.old as usize] += 1;
            }
            writes.push(Write {
                v: c.v,
                material,
                byte,
            });
        }
        Ok(Plan {
            writes,
            bricks,
            pieces: colours.len() as u32,
            report: MaterialUse::from_counts(&written, &replaced, &foliage, &displaced),
        })
    }

    /// Piece colours: in piece order, the lowest of 1-7 that no touching
    /// piece uses, old pieces (voxels that keep their byte) and new ones
    /// alike. Returns `(piece, colour)` sorted by piece, for pieces with a
    /// written voxel.
    fn colour_pieces(&self, grid: &Grid) -> Result<Vec<(u32, u8)>, CommandError> {
        let piece_of = |c: &Candidate| match c.want {
            Want::Piece { piece, .. } if c.write => Some(piece),
            _ => None,
        };
        let mut pieces: Vec<u32> = grid.cands.iter().filter_map(piece_of).collect();
        pieces.sort_unstable();
        pieces.dedup();
        let dense = |p: u32| pieces.partition_point(|&q| q < p);
        let mut forbidden = vec![0u8; pieces.len()];
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for c in &grid.cands {
            let Some(p) = piece_of(c) else {
                continue;
            };
            let a = dense(p);
            for f in FACES {
                let n = c.v + f;
                match grid.at(n) {
                    Some(nc) if nc.write => {
                        if let Some(q) = piece_of(nc)
                            && q != p
                        {
                            edges.push((a, dense(q)));
                        }
                    }
                    // Keeps its byte: an old piece's colour is taken.
                    _ => {
                        let colour = self.structure(n).colour();
                        if colour != 0 {
                            forbidden[a] |= 1 << colour;
                        }
                    }
                }
            }
        }
        edges.sort_unstable();
        edges.dedup();
        let mut colour = vec![0u8; pieces.len()];
        let mut e = 0;
        for a in 0..pieces.len() {
            let mut used = forbidden[a];
            while e < edges.len() && edges[e].0 == a {
                used |= 1 << colour[edges[e].1];
                e += 1;
            }
            // Colour 0 of an uncoloured neighbour sets bit 0, never a
            // piece colour.
            let free = (1..=StructureByte::MAX_COLOUR).find(|c| used & (1 << c) == 0);
            colour[a] = free.ok_or(PlaceRefusal::NoColour)?;
        }
        Ok(pieces.into_iter().zip(colour).collect())
    }

    /// What `place` would write, without writing: the material report,
    /// the pieces and the storage bricks, or why it is refused. Besides
    /// [`World::apply_command`]'s refusals, a placement whose voxels
    /// would overlap a solid voxel of a physics object, or a box in
    /// `movers` (the player, mobs; the caller's), is refused with
    /// [`PlaceRefusal::Object`] or [`PlaceRefusal::Mover`] whatever its
    /// overlap mode. The authority runs this before issuing a placement
    /// ([`crate::EditHistory::place`] does).
    pub fn place_preview(
        &self,
        place: &PlaceCommand,
        movers: &[Aabb],
    ) -> Result<PlacePreview, CommandError> {
        let plan = self.plan_place(place)?;
        self.check_movers(&plan, movers)?;
        let falls = self.forecast_load(&self.overlay(&plan), &plan.bricks);
        Ok(PlacePreview {
            report: plan.report,
            pieces: plan.pieces,
            bricks: plan.bricks,
            falls,
        })
    }

    /// The storage bricks `place` would write, with the checks of
    /// [`World::place_preview`] but not its load forecast (the history
    /// runs the real check after the step).
    pub(crate) fn place_bricks(
        &self,
        place: &PlaceCommand,
        movers: &[Aabb],
    ) -> Result<Vec<IVec3>, CommandError> {
        let plan = self.plan_place(place)?;
        self.check_movers(&plan, movers)?;
        Ok(plan.bricks)
    }

    /// The bricks `plan` writes as they would be after it.
    pub(crate) fn overlay(&self, plan: &Plan) -> Overlay {
        let mut over = Overlay::with_capacity(plan.bricks.len());
        for group in plan.writes.chunk_by(|a, b| a.v >> 3i32 == b.v >> 3i32) {
            let k = group[0].v >> 3i32;
            let r = self.brick_ref(0, k >> 3i32, brick_index_v((k & 7).as_uvec3()));
            let mut mats = self.expand_brick(r).voxels;
            let mut page = self
                .structure_layer
                .page(k)
                .copied()
                .unwrap_or([0; BRICK_VOXELS]);
            for w in group {
                let i = brick_index_v((w.v & 7).as_uvec3());
                mats[i] = w.material;
                page[i] = w.byte;
            }
            over.insert(k, (mats, page));
        }
        over
    }

    /// Refuse `plan` if a written voxel's centre lies in a solid voxel of
    /// an object, or its cube overlaps a mover's box.
    pub(crate) fn check_movers(&self, plan: &Plan, movers: &[Aabb]) -> Result<(), CommandError> {
        let Some(first) = plan.writes.first() else {
            return Ok(());
        };
        let (mut lo, mut hi) = (first.v, first.v);
        for w in &plan.writes {
            lo = lo.min(w.v);
            hi = hi.max(w.v);
        }
        for (i, m) in movers.iter().enumerate() {
            let vpm = VOXELS_PER_METER as f64;
            let bmin = m.anchor.as_dvec3() + m.min.as_dvec3() * vpm;
            let bmax = m.anchor.as_dvec3() + m.max.as_dvec3() * vpm;
            let hits = |v: IVec3| {
                let v = v.as_dvec3();
                (v + 1.0).cmpgt(bmin).all() && v.cmplt(bmax).all()
            };
            if (hi.as_dvec3() + 1.0).cmpgt(bmin).all()
                && lo.as_dvec3().cmplt(bmax).all()
                && plan.writes.iter().any(|w| hits(w.v))
            {
                return Err(PlaceRefusal::Mover(i as u32).into());
            }
        }
        let origin = lo.as_dvec3() / VOXELS_PER_METER as f64;
        let centre = |v: IVec3| (v.as_dvec3() + 0.5) / VOXELS_PER_METER as f64;
        let (plo, phi) = (
            (centre(lo) - origin).as_vec3(),
            (centre(hi) - origin).as_vec3(),
        );
        for (id, o) in self.objects.iter() {
            let (omin, omax) = o.world_bounds(origin);
            if omax.cmplt(plo).any() || omin.cmpgt(phi).any() {
                continue;
            }
            for w in &plan.writes {
                let c = centre(w.v);
                let rel = (c - origin).as_vec3();
                if rel.cmplt(omin).any() || rel.cmpgt(omax).any() {
                    continue;
                }
                let local = o.world_to_local(c).floor().as_ivec3();
                if self.object_voxel(id, local) != 0 {
                    return Err(PlaceRefusal::Object(o.serial).into());
                }
            }
        }
        Ok(())
    }

    /// Refused whole, never half written: room for a new pool brick per
    /// written storage brick and a chunk per touched chunk (conservative,
    /// as tree growth).
    pub(crate) fn check_room(&self, bricks: &[IVec3]) -> Result<(), CommandError> {
        let mut chunks: Vec<IVec3> = bricks.iter().map(|k| *k >> 3i32).collect();
        sort_bricks(&mut chunks);
        let free = |used: u32, cap: u32| cap - used.min(cap);
        if bricks.len() as u32 > free(self.bricks.used(), self.bricks.capacity())
            || chunks.len() as u32 > free(self.chunks.used(), self.chunks.capacity())
        {
            return Err(WorldError::BrickPoolFull(crate::pool::PoolFull {
                capacity: self.bricks.capacity(),
            })
            .into());
        }
        Ok(())
    }

    /// Mark placement `serial` as not yet seen by a water tick
    /// when it wrote anything (an undo before the next tick writes its
    /// water back as recorded: [`World::undo_displacements`]).
    pub(crate) fn note_untaken(&mut self, serial: u64, writes: &[Write]) {
        if writes.is_empty() {
            return;
        }
        if self.untaken.len() >= MAX_UNTAKEN_PLACEMENTS {
            self.untaken.remove(0);
        }
        self.untaken.push(serial);
    }

    /// Called by the water simulation every tick: the placements applied
    /// before it count as taken, so undoing one dries the liquid the
    /// world no longer holds (the water core displaced it from the
    /// journal).
    pub fn mark_placements_taken(&mut self) {
        self.untaken.clear();
    }

    /// Apply a [`PlaceCommand`] (the arm of `World::apply_command`).
    pub(crate) fn apply_place(
        &mut self,
        place: &PlaceCommand,
    ) -> Result<CommandOutcome, CommandError> {
        let plan = self.plan_place(place)?;
        self.write_plan(&plan)?;
        self.insert_placement(PlacementRecord::from_command(place, plan.pieces));
        self.note_untaken(place.serial, &plan.writes);
        Ok(CommandOutcome::Placed {
            serial: place.serial,
            pieces: plan.pieces,
            report: Box::new(plan.report),
        })
    }

    /// Write a checked plan (refused whole for a full edited store or
    /// pool) and propagate it to the coarse levels.
    pub(crate) fn write_plan(&mut self, plan: &Plan) -> Result<(), CommandError> {
        if let Some(cap) = self.config.edited_store_cap_bytes {
            let bytes = self.edited.stored_bytes();
            if bytes > cap {
                return Err(WorldError::EditedStoreFull { bytes, cap }.into());
            }
        }
        self.check_room(&plan.bricks)?;
        let mut changed = Vec::new();
        for group in plan.writes.chunk_by(|a, b| a.v >> 3i32 == b.v >> 3i32) {
            let k = group[0].v >> 3i32;
            let (chunk, bi) = (k >> 3i32, brick_index_v((k & 7).as_uvec3()));
            let mut mask = [false; BRICK_VOXELS];
            let mut bytes = [0u8; BRICK_VOXELS];
            for w in group {
                let i = brick_index_v((w.v & 7).as_uvec3());
                mask[i] = true;
                bytes[i] = w.byte;
            }
            let did = self.edit_brick(0, chunk, bi, |b| {
                for w in group {
                    b.set_index(brick_index_v((w.v & 7).as_uvec3()), w.material);
                }
            })?;
            if self.structure_layer.write_masked(k, &mask, &bytes) {
                self.edited.mark(0, chunk);
            }
            if did {
                changed.push(k);
            }
        }
        self.propagate_changed(changed)?;
        Ok(())
    }
}
