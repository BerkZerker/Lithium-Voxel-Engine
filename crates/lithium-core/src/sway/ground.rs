//! The world side of the sway: the ground under a column, the field of a
//! brick column, and the definition of what a swayed voxel shows
//! ([`World::swayed_voxel`]).

use glam::IVec3;

use super::{
    GROUND_NONE_DEPTH, SOURCE_ORDER, SWAY_FLAGS, SWAY_LEVELS, SwayClass, SwayColumn, SwayParams,
};
use crate::consts::brick_index;
use crate::refs::{BrickRefKind, ChunkRefKind};
use crate::world::World;

impl World {
    /// The sway class of material `m` ([`SwayClass::of_flags`]).
    #[inline]
    pub fn sway_class(&self, m: u8) -> Option<SwayClass> {
        SwayClass::of_flags(self.materials.get(m).flags)
    }

    /// Whether material `m` is solid and stays where it is: occupied and
    /// of no sway class (what the ground of a column is made of).
    #[inline]
    fn sway_still(&self, m: u8) -> bool {
        m != 0 && self.materials.get(m).flags & SWAY_FLAGS == 0
    }

    /// The ground of level `li`'s voxel column `(x, z)` (absolute level
    /// voxels): the y of its highest voxel inside the level window that is
    /// occupied and of no sway class (unloaded chunks count as empty), or
    /// [`GROUND_NONE_DEPTH`] voxels below the window when there is none.
    /// The GPU twin is `sway_ground` in `sway_field.wgsl`, which
    /// scans the mirror the same way.
    pub fn sway_ground(&self, li: usize, x: i32, z: i32) -> i32 {
        let Some(l) = self.levels.get(li) else {
            return 0;
        };
        let none = l.origin.y * 64 - GROUND_NONE_DEPTH;
        let (cx, cz) = (x >> 6, z >> 6);
        if !l.contains(IVec3::new(cx, l.origin.y, cz)) {
            return none;
        }
        let (bx, bz) = (((x >> 3) & 7) as u32, ((z >> 3) & 7) as u32);
        let (vx, vz) = ((x & 7) as u32, (z & 7) as u32);
        for cy in (l.origin.y..l.origin.y + l.dims.y as i32).rev() {
            let ci = match l.chunk_ref(IVec3::new(cx, cy, cz)).kind() {
                ChunkRefKind::Empty | ChunkRefKind::Unloaded => continue,
                ChunkRefKind::Uniform(m) => {
                    if self.sway_still(m) {
                        return cy * 64 + 63;
                    }
                    continue;
                }
                ChunkRefKind::Pool(ci) => ci,
            };
            let chunk = self.chunk_data(ci);
            for by in (0..8u32).rev() {
                match chunk.bricks[brick_index(bx, by, bz)].kind() {
                    BrickRefKind::Empty => {}
                    BrickRefKind::Uniform(m) => {
                        if self.sway_still(m) {
                            return cy * 64 + by as i32 * 8 + 7;
                        }
                    }
                    BrickRefKind::Pool(i) => {
                        let b = self.brick_data(i);
                        for vy in (0..8u32).rev() {
                            if self.sway_still(b.get(vx, vy, vz)) {
                                return cy * 64 + (by * 8 + vy) as i32;
                            }
                        }
                    }
                }
            }
        }
        none
    }

    /// The field of level `li`'s brick column `(bx, bz)` (absolute level
    /// brick coordinates) under `params`: the amplitudes at its centre
    /// column and the highest of its four corner columns' grounds; what
    /// the GPU's field pass stores for it on a frame without a previous
    /// field to hold against ([`hold_amplitudes`](super::hold_amplitudes)).
    pub fn sway_column(&self, li: usize, params: &SwayParams, bx: i32, bz: i32) -> SwayColumn {
        let ground = [(0, 0), (1, 0), (0, 1), (1, 1)]
            .into_iter()
            .map(|(dx, dz)| self.sway_ground(li, (bx + dx) * 8, (bz + dz) * 8))
            .max()
            .unwrap_or(0);
        self.sway_column_on(li, params, bx, bz, ground)
    }

    /// [`World::sway_column`] of the brick column `(bx, bz)` and its eight
    /// horizontal neighbours, index `(dx + 1) + (dz + 1) * 3` (the 16
    /// corner grounds scanned once): every field a swayed voxel of the
    /// brick column can come from ([`World::swayed_voxel`]).
    pub fn sway_neighbourhood(
        &self,
        li: usize,
        params: &SwayParams,
        bx: i32,
        bz: i32,
    ) -> [SwayColumn; 9] {
        let corners: [i32; 16] = std::array::from_fn(|k| {
            let (cx, cz) = ((k % 4) as i32 - 1, (k / 4) as i32 - 1);
            self.sway_ground(li, (bx + cx) * 8, (bz + cz) * 8)
        });
        std::array::from_fn(|k| {
            let (i, j) = (k % 3, k / 3);
            let c = |di: usize, dj: usize| corners[(i + di) + (j + dj) * 4];
            let ground = c(0, 0).max(c(1, 0)).max(c(0, 1)).max(c(1, 1));
            self.sway_column_on(li, params, bx + i as i32 - 1, bz + j as i32 - 1, ground)
        })
    }

    /// The field of brick column `(bx, bz)` whose ground is `ground`.
    fn sway_column_on(
        &self,
        li: usize,
        params: &SwayParams,
        bx: i32,
        bz: i32,
        ground: i32,
    ) -> SwayColumn {
        let lod = self.levels.get(li).map_or(0, |l| l.lod);
        // Off, the amplitudes are zero.
        let amps = if params.is_on() {
            params.amplitudes((bx * 8 + 4) << lod, (bz * 8 + 4) << lod, lod)
        } else {
            0
        };
        let flutter = if params.is_on() && lod == 0 {
            params.flutter(bx, bz)
        } else {
            0
        };
        SwayColumn {
            amps,
            ground,
            flutter,
        }
    }

    /// The material level `li` shows at voxel `v` (absolute level voxels)
    /// with the sway `params` (the definition every tracer implements,
    /// `crate::sway`): a voxel of no sway class where it is, else, for
    /// each class in turn ([`SwayClass::ALL`]) and each brick column a
    /// source can lie in ([`SOURCE_ORDER`]: `v`'s own first, then its
    /// eight neighbours), the voxel at `v` minus that column's
    /// displacement of the class, if it lies in that column and is of
    /// that class; air otherwise. A voxel thus moves by its own (source)
    /// brick column's displacement, so a blade shows each of its voxels
    /// exactly once however the neighbouring columns move. Only the pool
    /// and empty bricks of pool chunks show swayed voxels (the GPU
    /// rewrites the mirror's pool bricks, and gives an empty brick next
    /// to sway voxels a GPU-only pool slot to receive them), so a voxel
    /// of a uniform brick, or of an empty, uniform or unloaded chunk, is
    /// itself. Without sway (off, or a level past [`SWAY_LEVELS`]) the
    /// voxel itself.
    pub fn swayed_voxel(&self, li: usize, v: IVec3, params: &SwayParams) -> u8 {
        self.swayed_voxel_by(li, v, params, |bx, bz| {
            self.sway_neighbourhood(li, params, bx, bz)
        })
    }

    /// [`World::swayed_voxel`] with the field of brick column `(bx, bz)`
    /// given by `field` (a field held across frames, as the GPU's:
    /// [`hold_amplitudes`](super::hold_amplitudes)).
    pub fn swayed_voxel_with(
        &self,
        li: usize,
        v: IVec3,
        params: &SwayParams,
        field: impl Fn(i32, i32) -> SwayColumn,
    ) -> u8 {
        self.swayed_voxel_by(li, v, params, |bx, bz| {
            std::array::from_fn(|k| field(bx + (k % 3) as i32 - 1, bz + (k / 3) as i32 - 1))
        })
    }

    fn swayed_voxel_by(
        &self,
        li: usize,
        v: IVec3,
        params: &SwayParams,
        neighbourhood: impl FnOnce(i32, i32) -> [SwayColumn; 9],
    ) -> u8 {
        let own = self.get_voxel(li, v);
        if li >= SWAY_LEVELS || !params.is_on() || self.sway_still(own) {
            return own;
        }
        if !self.sway_receives(li, v) {
            return own;
        }
        let n = neighbourhood(v.x >> 3, v.z >> 3);
        self.swayed_in_field(li, v, params, &n)
    }

    /// Whether level `li`'s voxel `v` lies in a brick that can show swayed
    /// voxels ([`World::swayed_voxel`]): a pool or empty brick of a pool
    /// chunk.
    fn sway_receives(&self, li: usize, v: IVec3) -> bool {
        let (c, b) = (v >> 6i32, (v >> 3i32) & 7);
        let ChunkRefKind::Pool(ci) = self.chunk_ref(li, c).kind() else {
            return false;
        };
        let bi = brick_index(b.x as u32, b.y as u32, b.z as u32);
        !matches!(
            self.chunk_data(ci).bricks[bi].kind(),
            BrickRefKind::Uniform(_)
        )
    }

    /// [`World::swayed_voxel`] for voxel `v` of a pool or empty brick (its
    /// own material of a sway class or air) whose brick column and its
    /// neighbours have the fields `n` ([`World::sway_neighbourhood`]).
    pub(crate) fn swayed_in_field(
        &self,
        li: usize,
        v: IVec3,
        params: &SwayParams,
        n: &[SwayColumn; 9],
    ) -> u8 {
        let lod = self.levels[li].lod;
        let (bx, bz) = (v.x >> 3, v.z >> 3);
        for class in SwayClass::ALL {
            for k in SOURCE_ORDER {
                let u = params.displacement(class, lod, &n[k], v.y);
                let s = super::source_of(v, u);
                // The source must lie in the column whose field moved it.
                let (dx, dz) = ((k % 3) as i32 - 1, (k / 3) as i32 - 1);
                if s.x >> 3 != bx + dx || s.z >> 3 != bz + dz {
                    continue;
                }
                let m = self.get_voxel(li, s);
                if self.sway_class(m) == Some(class) {
                    return m;
                }
            }
        }
        0
    }
}
