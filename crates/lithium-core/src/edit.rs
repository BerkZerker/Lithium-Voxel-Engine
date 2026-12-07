//! Brush edits applied at level 0 (§4.5).
//!
//! A brush is placed in `f64` world metres ([`Edit`]); the voxel tests
//! run in `f32` metres from a lattice anchor near it (`LocalEdit`), so a
//! brush 10,000 km out covers the same voxels as the same brush at the
//! origin. Within 512 m of the origin the anchor is zero and the tests
//! are exactly those of an `f32` brush in world metres.

use glam::{DVec3, IVec3, Vec3};

use crate::brick::Brick;
use crate::consts::{BRICK_SHIFT, BRICK_VOXELS, VOXELS_PER_METER, brick_coord, brick_index_v};
use crate::coords::{lattice_anchor, offset_from};
use crate::level::Level;
use crate::refs::ChunkRef;
use crate::world::{World, WorldError};

/// A brush. Coordinates are world metres (`f64`); `material` 0 removes
/// voxels. A voxel is affected iff its centre is inside the shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edit {
    /// Ball of `radius` metres around `center`.
    Sphere {
        /// Centre in metres.
        center: DVec3,
        /// Radius in metres.
        radius: f32,
        /// Material to write (0 = remove).
        material: u8,
    },
    /// Axis-aligned box `[min, max)` in metres.
    Box {
        /// Min corner in metres.
        min: DVec3,
        /// Max corner in metres (exclusive).
        max: DVec3,
        /// Material to write (0 = remove).
        material: u8,
    },
    /// Solid cylinder around `axis` through `center` (e.g. a hole drilled
    /// along a surface normal).
    Cylinder {
        /// Centre of the axis segment in metres.
        center: DVec3,
        /// Unit axis direction.
        axis: Vec3,
        /// Radius in metres.
        radius: f32,
        /// Half the length along `axis`, in metres.
        half_height: f32,
        /// Material to write (0 = remove).
        material: u8,
    },
}

/// How a placing brush (material not 0) treats voxels that are already
/// occupied. Removing (material 0) clears every voxel inside the shape
/// either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EditWrite {
    /// Placing never deletes what matters: a brush of a material that
    /// does not flow fills air, ground cover (grass blades, flowers:
    /// [`crate::MaterialRegistry::replaceable`], the building
    /// framework's own rule) and liquid voxels (which the water displaces
    /// rather than loses); a liquid brush fills air only. Anything else
    /// inside the shape is left as it is. What every game-facing place
    /// does.
    #[default]
    Fill,
    /// Every voxel inside the shape becomes the brush material: for
    /// engine writers that convert voxels on purpose (an ignition, a test
    /// scene builder) and for recordings made before.
    Replace,
    /// [`EditWrite::Fill`] limited to the voxels inside the shape that
    /// are reachable from level 0 voxel `start` through face-connected
    /// voxels the fill may write: nothing when `start` is outside the
    /// shape or not writable. The brush places a flowing material this
    /// way from the voxel in front of the hit face, so water never lands
    /// in air the shape reaches only through rock.
    FillConnected {
        /// The level 0 voxel the fill starts from (global coordinates).
        start: IVec3,
    },
}

/// Which voxels a fill write may change, by their current material.
struct Writable([bool; 256]);

impl Writable {
    fn new(write: EditWrite, material: u8, materials: &crate::MaterialRegistry) -> Option<Self> {
        if material == 0 || write == EditWrite::Replace {
            return None;
        }
        // Placing liquid never overwrites existing solid voxels.
        let solid = !materials.flows(material);
        let mut ok = [false; 256];
        ok[0] = true;
        for (m, slot) in ok.iter_mut().enumerate().skip(1) {
            let m = m as u8;
            *slot = solid && (materials.replaceable(m) || materials.flows(m));
        }
        Some(Self(ok))
    }
}

/// [`Edit`]'s shape in `f32` metres from an anchor.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Sphere {
        center: Vec3,
        radius: f32,
    },
    Box {
        min: Vec3,
        max: Vec3,
    },
    Cylinder {
        center: Vec3,
        axis: Vec3,
        radius: f32,
        half_height: f32,
    },
}

/// An [`Edit`] as the voxel tests evaluate it: its shape in `f32` metres
/// from level 0 voxel `anchor` (the lattice point nearest the brush,
/// [`lattice_anchor`]). Build it once per application
/// ([`Edit::local`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LocalEdit {
    /// The level 0 voxel the shape is measured from.
    pub(crate) anchor: IVec3,
    shape: Shape,
}

/// An inclusive range of chunk coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkRange {
    /// Min chunk (inclusive).
    pub min: IVec3,
    /// Max chunk (inclusive).
    pub max: IVec3,
}

impl ChunkRange {
    /// Iterate the chunk coords, x fastest.
    pub fn iter(self) -> impl Iterator<Item = IVec3> {
        let (a, b) = (self.min, self.max);
        (a.z..=b.z).flat_map(move |z| {
            (a.y..=b.y).flat_map(move |y| (a.x..=b.x).map(move |x| IVec3::new(x, y, z)))
        })
    }
}

/// How a brush relates to a brick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coverage {
    Outside,
    Inside,
    Partial,
}

/// The level 0 bricks a brush may touch, clipped to the level 0 window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EditSpan {
    /// Min global brick coord (inclusive).
    pub bmin: IVec3,
    /// Max global brick coord (inclusive).
    pub bmax: IVec3,
    /// Level 0 chunks covered.
    pub chunks: ChunkRange,
}

impl EditSpan {
    /// Global brick coords in the span, x fastest.
    pub(crate) fn bricks(&self) -> impl Iterator<Item = IVec3> + use<> {
        ChunkRange {
            min: self.bmin,
            max: self.bmax,
        }
        .iter()
    }
}

const VPM: f32 = VOXELS_PER_METER as f32;

/// Half the diagonal of the box spanned by a brick's voxel centres.
const BRICK_CENTRES_RADIUS: f32 = 3.5 * 1.732_051;

impl Edit {
    /// Material written by the brush.
    pub fn material(&self) -> u8 {
        match *self {
            Edit::Sphere { material, .. }
            | Edit::Box { material, .. }
            | Edit::Cylinder { material, .. } => material,
        }
    }

    /// The same brush writing `material` instead (e.g. 0 to remove).
    pub fn with_material(self, material: u8) -> Edit {
        match self {
            Edit::Sphere { center, radius, .. } => Edit::Sphere {
                center,
                radius,
                material,
            },
            Edit::Box { min, max, .. } => Edit::Box { min, max, material },
            Edit::Cylinder {
                center,
                axis,
                radius,
                half_height,
                ..
            } => Edit::Cylinder {
                center,
                axis,
                radius,
                half_height,
                material,
            },
        }
    }

    /// The brush in `f32` metres from the lattice point nearest it.
    pub(crate) fn local(&self) -> LocalEdit {
        let reference = match *self {
            Edit::Sphere { center, .. } | Edit::Cylinder { center, .. } => center,
            Edit::Box { min, .. } => min,
        };
        let anchor = lattice_anchor(reference);
        let rel = |p: DVec3| offset_from(p, anchor);
        let shape = match *self {
            Edit::Sphere { center, radius, .. } => Shape::Sphere {
                center: rel(center),
                radius,
            },
            Edit::Box { min, max, .. } => Shape::Box {
                min: rel(min),
                max: rel(max),
            },
            Edit::Cylinder {
                center,
                axis,
                radius,
                half_height,
                ..
            } => Shape::Cylinder {
                center: rel(center),
                axis,
                radius,
                half_height,
            },
        };
        LocalEdit { anchor, shape }
    }

    /// World-space bounds `(min, max)` in metres (conservative).
    pub fn bounds_m(&self) -> (DVec3, DVec3) {
        let l = self.local();
        let a = l.anchor.as_dvec3() / VOXELS_PER_METER as f64;
        let (lo, hi) = l.shape.bounds_m();
        (a + lo.as_dvec3(), a + hi.as_dvec3())
    }

    /// Whether level 0 voxel `v` is inside the brush (centre test). In a
    /// loop, build `Edit::local` once instead.
    pub fn contains_voxel(&self, v: IVec3) -> bool {
        self.local().contains_voxel(v)
    }

    /// The level 0 bricks the brush may touch inside `level`'s window, or
    /// `None` if it misses the window.
    pub(crate) fn span(&self, level: &Level) -> Option<EditSpan> {
        self.local().span(level)
    }
}

impl LocalEdit {
    /// Whether level 0 voxel `v` is inside the brush (centre test).
    #[inline]
    pub(crate) fn contains_voxel(&self, v: IVec3) -> bool {
        self.shape
            .contains_point_vox((v - self.anchor).as_vec3() + 0.5)
    }

    /// Per axis, the local coordinates of the level 0 brick whose min
    /// voxel is `bmin` that the brush covers on that axis, for a box
    /// brush (a voxel is inside exactly when all three are; `None` for
    /// other shapes: test each voxel).
    #[inline]
    pub(crate) fn axis_masks(&self, bmin: IVec3) -> Option<[u8; 3]> {
        self.shape.axis_masks(bmin - self.anchor)
    }

    /// Classify the voxel centres of the level 0 brick whose min voxel is
    /// `bmin`.
    #[inline]
    pub(crate) fn coverage(&self, bmin: IVec3) -> Coverage {
        self.shape.coverage(bmin - self.anchor)
    }

    /// The shape's bounds in metres from the anchor (conservative).
    pub(crate) fn bounds_rel(&self) -> (Vec3, Vec3) {
        self.shape.bounds_m()
    }

    /// The level 0 voxels holding the shape's bounds (inclusive).
    pub(crate) fn voxel_bounds(&self) -> (IVec3, IVec3) {
        let (lo, hi) = self.shape.bounds_vox();
        (
            lo.floor().as_ivec3() + self.anchor,
            hi.floor().as_ivec3() + self.anchor,
        )
    }

    /// The level 0 bricks the brush may touch inside `level`'s window, or
    /// `None` if it misses the window.
    pub(crate) fn span(&self, level: &Level) -> Option<EditSpan> {
        let (lo, hi) = self.voxel_bounds();
        let wmin = level.origin << 6;
        let wmax = (level.max_chunk() << 6) - 1;
        let vmin = lo.max(wmin);
        let vmax = hi.min(wmax);
        if vmin.cmpgt(vmax).any() {
            return None;
        }
        Some(EditSpan {
            bmin: vmin >> BRICK_SHIFT as i32,
            bmax: vmax >> BRICK_SHIFT as i32,
            chunks: ChunkRange {
                min: vmin >> 6,
                max: vmax >> 6,
            },
        })
    }
}

impl Shape {
    /// Bounds `(min, max)` in metres from the anchor (conservative).
    fn bounds_m(&self) -> (Vec3, Vec3) {
        match *self {
            Shape::Sphere { center, radius } => (center - radius, center + radius),
            Shape::Box { min, max } => (min, max),
            Shape::Cylinder {
                center,
                axis,
                radius,
                half_height,
            } => {
                let a = axis.abs();
                let radial = (Vec3::ONE - a * a).max(Vec3::ZERO);
                let e = a * half_height
                    + Vec3::new(radial.x.sqrt(), radial.y.sqrt(), radial.z.sqrt()) * radius;
                (center - e, center + e)
            }
        }
    }

    /// Voxel-space shape bounds from the anchor (continuous, conservative).
    fn bounds_vox(&self) -> (Vec3, Vec3) {
        let (lo, hi) = self.bounds_m();
        (lo * VPM, hi * VPM)
    }

    /// For a box, per axis the local coordinates `0..8` of the brick whose
    /// min voxel is `bmin` (voxels from the anchor) whose centres pass
    /// [`Shape::contains_point_vox`]'s test on that axis (bit `x` of
    /// `[x, y, z]`): the box's test is per component, so a voxel is inside
    /// exactly when its three coordinates are. `None` for other shapes.
    fn axis_masks(&self, bmin: IVec3) -> Option<[u8; 3]> {
        let Shape::Box { min, max } = *self else {
            return None;
        };
        let (lo, hi) = (min * VPM, max * VPM);
        let mut m = [0u8; 3];
        for (a, bits) in m.iter_mut().enumerate() {
            for l in 0..8 {
                let p = (bmin[a] + l) as f32 + 0.5;
                if p >= lo[a] && p < hi[a] {
                    *bits |= 1 << l;
                }
            }
        }
        Some(m)
    }

    fn contains_point_vox(&self, p: Vec3) -> bool {
        match *self {
            Shape::Sphere { center, radius } => {
                let r = radius * VPM;
                p.distance_squared(center * VPM) <= r * r
            }
            Shape::Box { min, max } => p.cmpge(min * VPM).all() && p.cmplt(max * VPM).all(),
            Shape::Cylinder {
                center,
                axis,
                radius,
                half_height,
            } => {
                let d = p - center * VPM;
                let h = d.dot(axis);
                let r = radius * VPM;
                h.abs() <= half_height * VPM && (d - axis * h).length_squared() <= r * r
            }
        }
    }

    /// Classify the voxel centres of the brick whose min voxel is `bmin`
    /// (voxels from the anchor).
    fn coverage(&self, bmin: IVec3) -> Coverage {
        let lo = bmin.as_vec3() + 0.5;
        let hi = lo + 7.0;
        match *self {
            Shape::Sphere { center, radius } => {
                let c = center * VPM;
                // A multiply, not `powi` (an LLVM intrinsic with no
                // exactness guarantee), so every platform agrees.
                let r = radius * VPM;
                let r2 = r * r;
                let near = c.clamp(lo, hi);
                if near.distance_squared(c) > r2 {
                    return Coverage::Outside;
                }
                let far = Vec3::select(c.cmplt((lo + hi) * 0.5), hi, lo);
                if far.distance_squared(c) <= r2 {
                    Coverage::Inside
                } else {
                    Coverage::Partial
                }
            }
            Shape::Box { .. } => {
                let (a, b) = (self.contains_point_vox(lo), self.contains_point_vox(hi));
                if a && b {
                    Coverage::Inside
                } else {
                    let (mn, mx) = self.bounds_vox();
                    if hi.cmplt(mn).any() || lo.cmpge(mx).any() {
                        Coverage::Outside
                    } else {
                        Coverage::Partial
                    }
                }
            }
            Shape::Cylinder {
                center,
                axis,
                radius,
                half_height,
            } => {
                // Bounding sphere of the brick against the cylinder.
                let d = (lo + hi) * 0.5 - center * VPM;
                let h = d.dot(axis);
                let radial = (d - axis * h).length();
                if h.abs() > half_height * VPM + BRICK_CENTRES_RADIUS
                    || radial > radius * VPM + BRICK_CENTRES_RADIUS
                {
                    return Coverage::Outside;
                }
                // The cylinder is convex: all 8 corners inside => all inside.
                let all = (0..8).all(|i| {
                    let corner = Vec3::new(
                        if i & 1 == 0 { lo.x } else { hi.x },
                        if i & 2 == 0 { lo.y } else { hi.y },
                        if i & 4 == 0 { lo.z } else { hi.z },
                    );
                    self.contains_point_vox(corner)
                });
                if all {
                    Coverage::Inside
                } else {
                    Coverage::Partial
                }
            }
        }
    }
}

impl World {
    /// Apply `edit` to level 0 as a direct write ([`EditWrite::Replace`]:
    /// every voxel inside the shape becomes its material), visiting only
    /// the bricks the brush bounds touch. Parts outside the level 0 window
    /// are clipped. Returns the range of level 0 chunks touched (for
    /// propagation to coarser levels with [`World::propagate_edit`]), or
    /// `None` if the brush missed the window. Game-facing placing goes
    /// through the edit command, which fills ([`EditWrite::Fill`]).
    pub fn apply_edit(&mut self, edit: &Edit) -> Result<Option<ChunkRange>, WorldError> {
        self.apply_edit_tracked(edit, None, false, EditWrite::Replace)
    }

    /// [`World::apply_edit`] with an explicit write mode.
    pub fn apply_edit_with(
        &mut self,
        edit: &Edit,
        write: EditWrite,
    ) -> Result<Option<ChunkRange>, WorldError> {
        self.apply_edit_tracked(edit, None, false, write)
    }

    /// [`World::apply_edit_with`], also pushing the global coords of every
    /// level 0 brick that actually changed into `changed`. With `built`,
    /// the voxels the brush changed to its (solid) material get structure
    /// byte [`crate::StructureByte::BUILT`] (the edit command; direct
    /// writes leave the layer alone apart from air clearing its bytes).
    pub(crate) fn apply_edit_tracked(
        &mut self,
        edit: &Edit,
        mut changed: Option<&mut Vec<IVec3>>,
        built: bool,
        write: EditWrite,
    ) -> Result<Option<ChunkRange>, WorldError> {
        let level = 0;
        let Some(span) = edit.span(&self.levels[level]) else {
            return Ok(None);
        };
        if let Some(cap) = self.config.edited_store_cap_bytes {
            let bytes = self.edited.stored_bytes();
            if bytes > cap {
                log::debug!("edit refused: edited-chunk store {bytes} bytes over cap {cap}");
                return Err(WorldError::EditedStoreFull { bytes, cap });
            }
        }
        let material = edit.material();
        let built = built && material != 0;
        let fill = Writable::new(write, material, &self.materials);
        let edit = edit.local();
        let reach = match (write, &fill) {
            (EditWrite::FillConnected { start }, Some(f)) => {
                Some(self.connected_reach(&edit, &span, f, material, start))
            }
            _ => None,
        };
        for gb in span.bricks() {
            let brick_min = gb << BRICK_SHIFT as i32;
            let chunk = gb >> 3;
            let bi = brick_index_v((gb & 7).as_uvec3());
            // The voxels this brick changes to `material` (bit i of word
            // i >> 6), for the built bit.
            let mut placed = [0u64; 8];
            let mut place = |b: &mut Brick, i: usize| {
                let old = b.get_index(i);
                if old != material && fill.as_ref().is_none_or(|f| f.0[old as usize]) {
                    placed[i >> 6] |= 1 << (i & 63);
                    b.set_index(i, material);
                }
            };
            let did = match edit.coverage(brick_min) {
                Coverage::Outside => false,
                // A connected fill writes the voxels it reached (all
                // inside the shape and writable when reached).
                _ if reach.is_some() => match reach.as_ref().and_then(|r| r.brick(gb)) {
                    None => false,
                    Some(&mask) => self.edit_brick(level, chunk, bi, |b| {
                        for i in (0..BRICK_VOXELS).filter(|i| mask[i >> 6] >> (i & 63) & 1 != 0) {
                            place(b, i);
                        }
                    })?,
                },
                Coverage::Inside if !built && fill.is_none() => {
                    self.edit_brick(level, chunk, bi, |b| b.fill(material))?
                }
                Coverage::Inside => self.edit_brick(level, chunk, bi, |b| {
                    for i in 0..BRICK_VOXELS {
                        place(b, i);
                    }
                })?,
                Coverage::Partial => match edit.axis_masks(brick_min) {
                    // A box: the voxels whose three coordinates are
                    // inside (the dig's 3,900 face bricks tested 2
                    // million centres one by one), in index order as
                    // below.
                    Some([mx, my, mz]) => self.edit_brick(level, chunk, bi, |b| {
                        for z in (0..8).filter(|z| mz >> z & 1 != 0) {
                            for y in (0..8).filter(|y| my >> y & 1 != 0) {
                                for x in (0..8).filter(|x| mx >> x & 1 != 0) {
                                    place(b, x + y * 8 + z * 64);
                                }
                            }
                        }
                    })?,
                    None => self.edit_brick(level, chunk, bi, |b| {
                        for i in 0..BRICK_VOXELS {
                            let v = brick_min + brick_coord(i).as_ivec3();
                            if edit.contains_voxel(v) {
                                place(b, i);
                            }
                        }
                    })?,
                },
            };
            if did && built {
                self.structure_layer.place_built(gb, &placed);
            }
            if did && let Some(c) = changed.as_deref_mut() {
                c.push(gb);
            }
        }
        Ok(Some(span.chunks))
    }

    /// The level 0 global brick coords `(min, max)` (inclusive) `edit` may
    /// touch, clipped to the window; what [`World::propagate_bricks`]
    /// takes.
    pub fn edit_brick_span(&self, edit: &Edit) -> Option<(IVec3, IVec3)> {
        edit.span(&self.levels[0]).map(|s| (s.bmin, s.bmax))
    }

    /// Whether every level 0 chunk the whole brush touches (not clipped
    /// to the window) is in the window and loaded. Editing an `UNLOADED`
    /// chunk would treat it as air (and the generated chunk would then be
    /// dropped), and a brush clipped by the window would depend on where
    /// the window is, so commands are refused until this holds
    /// ([`crate::CommandError::Unloaded`]).
    pub fn edit_region_loaded(&self, edit: &Edit) -> bool {
        let level = &self.levels[0];
        let (lo, hi) = edit.local().voxel_bounds();
        let range = ChunkRange {
            min: lo >> 6,
            max: hi >> 6,
        };
        let size = (range.max - range.min + 1).as_uvec3();
        if size.cmpgt(level.dims).any() {
            return false;
        }
        range
            .iter()
            .all(|c| level.contains(c) && level.chunk_ref(c) != ChunkRef::UNLOADED)
    }
}

/// Level 0 voxels touched by a brush, for the brush tests.
#[cfg(test)]
pub(crate) fn voxels_in_edit(edit: &Edit) -> impl Iterator<Item = IVec3> + '_ {
    let local = edit.local();
    let (a, b) = local.voxel_bounds();
    (a.z..=b.z).flat_map(move |z| {
        (a.y..=b.y).flat_map(move |y| {
            (a.x..=b.x).filter_map(move |x| {
                let v = IVec3::new(x, y, z);
                local.contains_voxel(v).then_some(v)
            })
        })
    })
}

mod reach;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_fill;
#[cfg(test)]
mod tests_reach;
