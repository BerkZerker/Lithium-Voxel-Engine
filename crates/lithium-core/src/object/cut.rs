//! Moving voxels between the world and objects: cut a brush region out
//! into a new object, stamp an object back into the world.

use glam::{DVec3, IVec3};

use super::grid::push_brick_to;
use super::structure::{grain_turn_table, page_byte, pages_from_bytes, turn_byte};
use super::{MAX_OBJECT_VOXELS, OBJECT_GRID, ObjectId, ObjectState, measure, push_brick};
use crate::attr::StructureByte;
use crate::brick::Brick;
use crate::consts::{BRICK_SHIFT, BRICK_VOXELS, VOXELS_PER_METER, brick_coord, brick_index_v};
use crate::edit::{Coverage, Edit};
use crate::packed::PackedChunk;
use crate::refs::BrickRefKind;
use crate::world::{World, WorldError};

impl World {
    /// Copy the solid level 0 voxels inside `edit`'s region (its material
    /// is ignored) into a new object with `serial`, at rest exactly where
    /// they are, without changing the world. `Ok(None)` if the region
    /// holds no solid voxel, misses the level 0 window or touches an
    /// unloaded chunk; [`WorldError::ObjectTooLarge`] if the voxels span
    /// more than [`OBJECT_GRID`] voxels on an axis (a brush cut stays one
    /// chunk: a huge brush would collect millions of voxels first).
    pub fn object_from_region(
        &mut self,
        edit: &Edit,
        serial: u64,
    ) -> Result<Option<ObjectId>, WorldError> {
        let Some(span) = edit.span(&self.levels[0]) else {
            return Ok(None);
        };
        if !self.edit_region_loaded(edit) {
            return Ok(None);
        }
        let mut voxels: Vec<(IVec3, u8)> = Vec::new();
        let (mut lo, mut hi) = (IVec3::splat(i32::MAX), IVec3::splat(i32::MIN));
        // Collect, refusing as soon as the solid voxels outgrow the grid.
        let local = edit.local();
        for gb in span.bricks() {
            let brick_min = gb << BRICK_SHIFT as i32;
            let cov = local.coverage(brick_min);
            if cov == Coverage::Outside {
                continue;
            }
            let r = self.brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()));
            let brick = match r.kind() {
                BrickRefKind::Empty => continue,
                BrickRefKind::Uniform(m) => Brick::filled(m),
                BrickRefKind::Pool(i) => *self.brick_data(i),
            };
            for i in 0..BRICK_VOXELS {
                let m = brick.get_index(i);
                let v = brick_min + brick_coord(i).as_ivec3();
                // Liquids stay in the world (a cut under water takes
                // the stone, not the water).
                if self.materials.solid(m) && (cov == Coverage::Inside || local.contains_voxel(v)) {
                    voxels.push((v, m));
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            // Refuse as soon as the solid voxels outgrow the grid, so a
            // huge brush collects at most about one grid of voxels.
            // (No voxel yet: lo and hi still hold their sentinels.)
            if !voxels.is_empty() && (hi - lo).cmpge(IVec3::splat(OBJECT_GRID)).any() {
                return Err(WorldError::ObjectTooLarge);
            }
        }
        self.object_from_voxels(&voxels, serial)
    }

    /// A new object with `serial` made of `voxels` (global level 0
    /// coordinates and materials), at rest exactly where they are,
    /// without changing the world: what cuts, destruction debris and
    /// felled trees share. The voxels' structure bytes are read from the
    /// world now and go with them. `Ok(None)` for no solid voxel;
    /// [`WorldError::ObjectTooLarge`] if they span more than
    /// [`MAX_OBJECT_VOXELS`] voxels on an axis (more than
    /// [`super::OBJECT_GRID`] makes a grid of chunks).
    pub fn object_from_voxels(
        &mut self,
        voxels: &[(IVec3, u8)],
        serial: u64,
    ) -> Result<Option<ObjectId>, WorldError> {
        let structure = self.structure_of(voxels);
        self.object_from_structured_voxels(voxels, &structure, serial)
    }

    /// [`World::object_from_voxels`] with the voxels' structure bytes
    /// given (`structure[i]` for `voxels[i]`; empty for all zero): for
    /// debris, whose voxels are gone from the world by the time the
    /// objects are made, so the bytes were read before
    /// ([`World::structure_of`]).
    pub fn object_from_structured_voxels(
        &mut self,
        voxels: &[(IVec3, u8)],
        structure: &[StructureByte],
        serial: u64,
    ) -> Result<Option<ObjectId>, WorldError> {
        let materials = &self.materials;
        let Some((packed, lo)) = pack_voxels(voxels, structure, |m| materials.solid(m))? else {
            return Ok(None);
        };
        let shape = measure(&packed, &self.materials).ok_or(WorldError::EmptyObject)?;
        let vpm = VOXELS_PER_METER as f64;
        let position = (lo.as_dvec3() + shape.com.as_dvec3()) / vpm;
        let id = self.add_object_measured(&packed, shape, ObjectState::at(position, lo), serial)?;
        Ok(Some(id))
    }

    /// A new object with `serial` from a destroy job's prepared debris
    /// (packed and measured off the main thread), at rest where its
    /// voxels were.
    pub fn object_from_prepared(
        &mut self,
        p: &crate::destruct::PreparedObject,
        serial: u64,
    ) -> Result<ObjectId, WorldError> {
        let vpm = VOXELS_PER_METER as f64;
        let position = (p.lo.as_dvec3() + p.shape.com.as_dvec3()) / vpm;
        self.add_object_measured(
            &p.packed,
            p.shape.clone(),
            ObjectState::at(position, p.lo),
            serial,
        )
    }

    /// Cut the solid voxels inside `edit`'s region out of the world into a
    /// new object at rest where they were: [`World::object_from_region`],
    /// then the region is removed with [`World::apply_edit_propagated`]
    /// (dirty tracking and coarse levels as for any brush). The object
    /// holds exactly the voxels removed and gets a fresh serial. The
    /// inner operation of `CommandKind::Cut` (game code issues that, or
    /// `EditHistory::cut` for the undoable form); kept public for tests
    /// and benches.
    pub fn cut_to_object(&mut self, edit: &Edit) -> Result<Option<ObjectId>, WorldError> {
        let serial = self.objects.allocate_serial();
        let Some(id) = self.object_from_region(edit, serial)? else {
            return Ok(None);
        };
        if let Err(e) = self.apply_edit_propagated(&edit.with_material(0)) {
            self.remove_object(id);
            return Err(e);
        }
        Ok(Some(id))
    }

    /// Write object `id`'s voxels back into the world at its current
    /// transform and delete the object. Each level 0 voxel whose centre
    /// falls inside a solid object voxel (nearest-voxel resampling) and is
    /// air or liquid in the world takes that voxel's material and its
    /// structure byte, the grain turned by the object's rotation
    /// ([`super::structure::grain_turn_table`]); solid world voxels keep
    /// theirs. Propagated to the coarser levels like an edit. Returns
    /// `Ok(false)` (and keeps the object) while a level 0 chunk under it
    /// is not loaded. Not recorded in the edit history.
    pub fn stamp_object(&mut self, id: ObjectId) -> Result<bool, WorldError> {
        let Some(o) = self.objects.get(id) else {
            return Ok(false);
        };
        let (lo_m, hi_m) = o.world_bounds(DVec3::ZERO);
        let vpm = VOXELS_PER_METER as f32;
        let vlo = (lo_m * vpm).floor().as_ivec3();
        let vhi = (hi_m * vpm).floor().as_ivec3();
        let (clo, chi) = (vlo >> 6i32, vhi >> 6i32);
        for z in clo.z..=chi.z {
            for y in clo.y..=chi.y {
                for x in clo.x..=chi.x {
                    let c = IVec3::new(x, y, z);
                    if !self.level0_resident(c) {
                        return Ok(false);
                    }
                }
            }
        }
        let inv = o.state.rotation.inverse();
        let (pos, com) = (o.state.position, o.shape.com);
        // Structure bytes follow their voxels, grain turned with the
        // object; skipped while neither side has any.
        let pages = if o.structure.is_empty() && self.structure_layer.is_empty() {
            None
        } else {
            Some((o.structure.clone(), grain_turn_table(o.state.rotation)))
        };
        let mut changed = Vec::new();
        let mut writes = [0u8; BRICK_VOXELS];
        let mut bytes = [0u8; BRICK_VOXELS];
        let (blo, bhi) = (vlo >> BRICK_SHIFT as i32, vhi >> BRICK_SHIFT as i32);
        for bz in blo.z..=bhi.z {
            for by in blo.y..=bhi.y {
                for bx in blo.x..=bhi.x {
                    let gb = IVec3::new(bx, by, bz);
                    let base = gb << BRICK_SHIFT as i32;
                    let mut any = false;
                    for (i, w) in writes.iter_mut().enumerate() {
                        let v = base + brick_coord(i).as_ivec3();
                        let centre = (v.as_dvec3() + 0.5) / VOXELS_PER_METER as f64;
                        let local = inv * ((centre - pos).as_vec3() * vpm) + com;
                        let lv = local.floor().as_ivec3();
                        *w = self.object_voxel(id, lv);
                        any |= *w != 0;
                        if let Some((pages, turn)) = &pages {
                            bytes[i] = turn_byte(StructureByte(page_byte(pages, lv)), turn).0;
                        }
                    }
                    if !any {
                        continue;
                    }
                    let bi = brick_index_v((gb & 7).as_uvec3());
                    let materials = &self.materials;
                    let open: [bool; BRICK_VOXELS] = {
                        let r = self.brick_ref(0, gb >> 3, bi);
                        let b = self.expand_brick(r);
                        std::array::from_fn(|i| !materials.solid(b.get_index(i)))
                    };
                    let did = self.edit_brick(0, gb >> 3, bi, |b| {
                        for (i, &m) in writes.iter().enumerate() {
                            // Air and liquid give way (the object
                            // displaces the water it rests in).
                            if m != 0 && open[i] {
                                b.set_index(i, m);
                            }
                        }
                    })?;
                    if did {
                        changed.push(gb);
                    }
                    if pages.is_some() {
                        let written: [bool; BRICK_VOXELS] =
                            std::array::from_fn(|i| writes[i] != 0 && open[i]);
                        if self.structure_layer.write_masked(gb, &written, &bytes) {
                            self.edited.mark(0, gb >> 3);
                        }
                    }
                }
            }
        }
        self.propagate_changed(changed)?;
        self.remove_object(id);
        Ok(true)
    }
}

/// Pack `voxels` (global level 0 coordinates and materials; only those
/// `solid` says are solid) with their structure bytes
/// (`structure[i]` for `voxels[i]`; empty for all zero) into an object
/// grid whose voxel `(0, 0, 0)` is the returned min corner: what
/// [`World::object_from_structured_voxels`] and a destroy job's debris
/// preparation share. `Ok(None)` for no solid voxel.
pub(crate) fn pack_voxels(
    voxels: &[(IVec3, u8)],
    structure: &[StructureByte],
    solid: impl Fn(u8) -> bool,
) -> Result<Option<(PackedChunk, IVec3)>, WorldError> {
    let (mut lo, mut hi) = (IVec3::splat(i32::MAX), IVec3::splat(i32::MIN));
    for &(v, m) in voxels {
        if solid(m) {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if lo.x > hi.x {
        return Ok(None);
    }
    if (hi - lo).cmpge(IVec3::splat(MAX_OBJECT_VOXELS)).any() {
        return Err(WorldError::ObjectTooLarge);
    }
    // Only the bricks the voxels span (a masonry brick is one or two of
    // the grid's 512: measured 256 KB zeroed per object here).
    let dims = ((hi - lo) >> 3i32) + 1;
    let local = |b: IVec3| (b.x + dims.x * (b.y + dims.y * b.z)) as usize;
    let mut bricks = vec![Brick::EMPTY; (dims.x * dims.y * dims.z) as usize];
    for &(v, m) in voxels {
        if !solid(m) {
            continue;
        }
        let l = v - lo;
        let b = &mut bricks[local(l >> 3i32)];
        let i = (l & 7).as_uvec3();
        b.set(i.x, i.y, i.z, m);
    }
    let mut packed = PackedChunk::empty();
    if dims.cmple(IVec3::splat(8)).all() {
        for z in 0..dims.z {
            for y in 0..dims.y {
                for x in 0..dims.x {
                    let b = IVec3::new(x, y, z);
                    let bi = brick_index_v(b.as_uvec3());
                    push_brick(&mut packed, bi, &bricks[local(b)]);
                }
            }
        }
    } else {
        // A grid of chunks: chunk `c` takes bricks `c * 8..`.
        let chunks = (dims + 7) >> 3i32;
        for cz in 0..chunks.z {
            for cy in 0..chunks.y {
                for cx in 0..chunks.x {
                    let c = IVec3::new(cx, cy, cz);
                    let mut part = crate::packed::PackedPart {
                        offset: c,
                        ..Default::default()
                    };
                    let (lo_b, hi_b) = (c * 8, (c * 8 + 8).min(dims));
                    for z in lo_b.z..hi_b.z {
                        for y in lo_b.y..hi_b.y {
                            for x in lo_b.x..hi_b.x {
                                let b = IVec3::new(x, y, z);
                                let bi = brick_index_v((b & 7).as_uvec3());
                                push_brick_to(
                                    &mut part.data,
                                    &mut part.mixed,
                                    bi,
                                    &bricks[local(b)],
                                );
                            }
                        }
                    }
                    if c == IVec3::ZERO {
                        packed.data = part.data;
                        packed.mixed = part.mixed;
                    } else if !part.data.is_empty() {
                        packed.parts.push(part);
                    }
                }
            }
        }
    }
    if !structure.is_empty() {
        packed.structure = pages_from_bytes(
            voxels
                .iter()
                .zip(structure)
                .filter(|((_, m), _)| solid(*m))
                .map(|(&(v, _), &b)| (v - lo, b)),
        );
    }
    Ok(Some((packed, lo)))
}
