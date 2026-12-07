//! A clipmap level: a toroidally addressed window of chunk references (§4.4).

use glam::{IVec3, UVec3, Vec3};

use crate::consts::CHUNK_SHIFT;
use crate::coords::{chunk_size_m, voxel_size_m};
use crate::refs::ChunkRef;

/// Result of moving a level's window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecenterDelta {
    /// Chunk coords that were in the old window and are not in the new one.
    pub invalidated: Vec<IVec3>,
    /// Chunk coords that are in the new window and were not in the old one.
    /// Their slots are `ChunkRef::UNLOADED`.
    pub required: Vec<IVec3>,
    /// Pool-allocated chunk refs taken out of invalidated slots. The owner of
    /// the pools must free them (see `World::recenter_level`).
    pub released: Vec<ChunkRef>,
}

impl RecenterDelta {
    /// Empty the lists, keeping their allocations.
    pub fn clear(&mut self) {
        self.invalidated.clear();
        self.required.clear();
        self.released.clear();
    }

    /// True if the window did not move.
    pub fn is_empty(&self) -> bool {
        self.invalidated.is_empty() && self.required.is_empty()
    }
}

/// One clipmap ring. All levels share the world's brick and chunk pools.
#[derive(Debug, Clone)]
pub struct Level {
    /// Voxel edge is `2^lod / 16` m.
    pub lod: u8,
    /// Window size in chunks.
    pub dims: UVec3,
    /// Chunk coord of the window's min corner.
    pub origin: IVec3,
    /// `dims.x * dims.y * dims.z` entries, toroidally addressed.
    pub table: Vec<ChunkRef>,
    /// Metres; rays beyond this distance use the next coarser level.
    pub max_trace_distance: f32,
    /// Chunks of the window on each horizontal face that the tracers do
    /// not read (level 0's simulation margin,
    /// [`crate::WorldConfig::sim_margin`]): they are loaded for the
    /// simulation only. Rays see the *traced box*, the window less this
    /// margin, so frames are the same with or without it. 0 for every
    /// other level.
    pub trace_margin: u32,
}

impl Level {
    /// A level whose window is centred on chunk `center`, all slots unloaded.
    pub fn new(lod: u8, dims: UVec3, max_trace_distance: f32, center: IVec3) -> Self {
        assert!(dims.min_element() > 0, "level dims must be positive");
        let n = (dims.x * dims.y * dims.z) as usize;
        Self {
            lod,
            dims,
            origin: Self::origin_for_center(dims, center),
            table: vec![ChunkRef::UNLOADED; n],
            max_trace_distance,
            trace_margin: 0,
        }
    }

    /// The trace margin as a chunk offset: `(m, 0, m)`.
    #[inline]
    pub fn trace_margin_v(&self) -> IVec3 {
        let m = self.trace_margin as i32;
        IVec3::new(m, 0, m)
    }

    /// Min corner chunk of the traced box (see [`Level::trace_margin`]).
    #[inline]
    pub fn trace_origin(&self) -> IVec3 {
        self.origin + self.trace_margin_v()
    }

    /// Size of the traced box in chunks.
    #[inline]
    pub fn trace_dims(&self) -> UVec3 {
        (self.dims.as_ivec3() - 2 * self.trace_margin_v()).as_uvec3()
    }

    /// Whether chunk `c` is inside the traced box.
    #[inline]
    pub fn in_trace_box(&self, c: IVec3) -> bool {
        let rel = c - self.trace_origin();
        rel.cmpge(IVec3::ZERO).all() && rel.cmplt(self.trace_dims().as_ivec3()).all()
    }

    /// Traced box min corner in metres from level 0 voxel `anchor` (see
    /// [`Level::window_min_from`]).
    pub fn trace_min_from(&self, anchor: IVec3) -> Vec3 {
        let a = anchor >> (self.lod as i32 + CHUNK_SHIFT as i32);
        (self.trace_origin() - a).as_vec3() * self.chunk_size_m()
    }

    /// Traced box max corner in metres from level 0 voxel `anchor`.
    pub fn trace_max_from(&self, anchor: IVec3) -> Vec3 {
        let a = anchor >> (self.lod as i32 + CHUNK_SHIFT as i32);
        (self.max_chunk() - self.trace_margin_v() - a).as_vec3() * self.chunk_size_m()
    }

    /// Whether world point `p` (metres) is inside the traced box.
    pub fn trace_contains_m(&self, p: Vec3) -> bool {
        p.cmpge(self.trace_min_from(IVec3::ZERO)).all()
            && p.cmplt(self.trace_max_from(IVec3::ZERO)).all()
    }

    /// The window origin that puts `center` in the middle chunk of the window
    /// (for even dims, the chunk just above the midpoint).
    pub fn origin_for_center(dims: UVec3, center: IVec3) -> IVec3 {
        center - (dims / 2).as_ivec3()
    }

    /// Toroidal table slot of chunk `c`. Valid for any `c`; only meaningful
    /// for chunks inside the window.
    #[inline]
    pub fn slot_of(&self, c: IVec3) -> usize {
        let d = self.dims.as_ivec3();
        let w = c.rem_euclid(d);
        (w.x + w.y * d.x + w.z * d.x * d.y) as usize
    }

    /// Whether chunk `c` is inside the window.
    #[inline]
    pub fn contains(&self, c: IVec3) -> bool {
        let rel = c - self.origin;
        rel.cmpge(IVec3::ZERO).all() && rel.cmplt(self.dims.as_ivec3()).all()
    }

    /// Reference stored for chunk `c`, or `UNLOADED` if outside the window.
    #[inline]
    pub fn chunk_ref(&self, c: IVec3) -> ChunkRef {
        if self.contains(c) {
            self.table[self.slot_of(c)]
        } else {
            ChunkRef::UNLOADED
        }
    }

    /// Exclusive max chunk coord of the window.
    pub fn max_chunk(&self) -> IVec3 {
        self.origin + self.dims.as_ivec3()
    }

    /// Voxel edge length in metres.
    pub fn voxel_size_m(&self) -> f32 {
        voxel_size_m(self.lod)
    }

    /// Chunk edge length in metres.
    pub fn chunk_size_m(&self) -> f32 {
        chunk_size_m(self.lod)
    }

    /// Window min corner in world metres.
    pub fn window_min_m(&self) -> Vec3 {
        self.origin.as_vec3() * self.chunk_size_m()
    }

    /// Window max corner in world metres.
    pub fn window_max_m(&self) -> Vec3 {
        self.max_chunk().as_vec3() * self.chunk_size_m()
    }

    /// Window min corner in metres from level 0 voxel `anchor` (a
    /// multiple of this level's chunk in level 0 voxels, e.g. a
    /// [`crate::Ray`]'s anchor); with a zero anchor equal to
    /// [`Level::window_min_m`].
    pub fn window_min_from(&self, anchor: IVec3) -> Vec3 {
        let a = anchor >> (self.lod as i32 + CHUNK_SHIFT as i32);
        (self.origin - a).as_vec3() * self.chunk_size_m()
    }

    /// Window max corner in metres from level 0 voxel `anchor` (see
    /// [`Level::window_min_from`]).
    pub fn window_max_from(&self, anchor: IVec3) -> Vec3 {
        let a = anchor >> (self.lod as i32 + CHUNK_SHIFT as i32);
        (self.max_chunk() - a).as_vec3() * self.chunk_size_m()
    }

    /// Whether world point `p` (metres) is inside the window box.
    pub fn window_contains_m(&self, p: Vec3) -> bool {
        p.cmpge(self.window_min_m()).all() && p.cmplt(self.window_max_m()).all()
    }

    /// Iterate all chunk coords in the window, z-major then y then x.
    pub fn window_coords(&self) -> impl Iterator<Item = IVec3> + '_ {
        let (o, d) = (self.origin, self.dims.as_ivec3());
        (0..d.z).flat_map(move |z| {
            (0..d.y).flat_map(move |y| (0..d.x).map(move |x| o + IVec3::new(x, y, z)))
        })
    }

    /// Move the window so `center` is in its middle. See
    /// [`Level::recenter_into`].
    pub fn recenter(&mut self, center: IVec3) -> RecenterDelta {
        let mut delta = RecenterDelta::default();
        self.recenter_into(center, &mut delta);
        delta
    }

    /// Move the window so `center` is in its middle, writing into a reused
    /// `delta` (cleared first). Invalidated slots are set to `UNLOADED`; any
    /// pool refs they held are returned in `delta.released`. Does nothing
    /// (and allocates nothing) when the window does not move.
    ///
    /// Both lists are in window order (z, then y, then x, ascending), as
    /// if every chunk of the old (new) window were tested against the new
    /// (old) one, but only the slabs that left or entered are visited: a
    /// row of the window that stays inside contributes only its ends (the
    /// 31-wide cubes have 29,791 slots, a slab 961).
    pub fn recenter_into(&mut self, center: IVec3, delta: &mut RecenterDelta) {
        delta.clear();
        let new_origin = Self::origin_for_center(self.dims, center);
        if new_origin == self.origin {
            return;
        }
        let d = self.dims.as_ivec3();
        let old_origin = std::mem::replace(&mut self.origin, new_origin);
        for_each_outside(old_origin, new_origin, d, |c| {
            delta.invalidated.push(c);
            let slot = self.slot_of(c);
            let r = std::mem::replace(&mut self.table[slot], ChunkRef::UNLOADED);
            if r.index().is_some() {
                delta.released.push(r);
            }
        });
        for_each_outside(new_origin, old_origin, d, |c| delta.required.push(c));
    }
}

/// Call `f` for every chunk of the window at `from` (dims `d`) that is not
/// in the window at `to`, in window order (z, y, x ascending). Visits
/// `d.y * d.z` rows at most and only the chunks it reports.
pub(crate) fn for_each_outside(from: IVec3, to: IVec3, d: IVec3, mut f: impl FnMut(IVec3)) {
    let (lo, hi) = (to, to + d);
    // The part of a `from` row along x that lies inside `to`.
    let x0 = from.x.max(lo.x);
    let x1 = (from.x + d.x).min(hi.x);
    for z in from.z..from.z + d.z {
        let z_in = (lo.z..hi.z).contains(&z);
        for y in from.y..from.y + d.y {
            if z_in && (lo.y..hi.y).contains(&y) && x0 < x1 {
                // Only the ends of the row left (entered).
                for x in from.x..x0 {
                    f(IVec3::new(x, y, z));
                }
                for x in x1..from.x + d.x {
                    f(IVec3::new(x, y, z));
                }
            } else {
                for x in from.x..from.x + d.x {
                    f(IVec3::new(x, y, z));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toroidal_slots_are_a_bijection() {
        let l = Level::new(0, UVec3::new(4, 3, 5), 10.0, IVec3::new(-7, 2, 100));
        let mut seen = vec![false; l.table.len()];
        for c in l.window_coords() {
            let s = l.slot_of(c);
            assert!(!seen[s], "slot {s} used twice");
            seen[s] = true;
        }
        assert!(seen.iter().all(|&s| s));
        // Chunks one window apart share a slot.
        let c = IVec3::new(-7, 2, 100);
        assert_eq!(l.slot_of(c), l.slot_of(c + IVec3::new(4, -3, 10)));
        assert!(l.contains(l.origin));
        assert!(!l.contains(l.max_chunk()));
    }

    #[test]
    fn center_is_in_the_middle() {
        let l = Level::new(0, UVec3::new(32, 12, 32), 64.0, IVec3::ZERO);
        assert_eq!(l.origin, IVec3::new(-16, -6, -16));
        assert!(l.contains(IVec3::ZERO));
        assert_eq!(l.window_min_m(), Vec3::new(-64.0, -24.0, -64.0));
        assert_eq!(l.window_max_m(), Vec3::new(64.0, 24.0, 64.0));
        let l3 = Level::new(3, UVec3::new(32, 12, 32), f32::INFINITY, IVec3::ZERO);
        assert_eq!(l3.window_max_m().x, 512.0);
        assert_eq!(l3.voxel_size_m(), 0.5);
    }

    #[test]
    fn moving_one_chunk_invalidates_one_slab() {
        let dims = UVec3::new(6, 4, 5);
        let mut l = Level::new(0, dims, 10.0, IVec3::ZERO);
        // Fill every slot with a fake pool ref.
        for (i, r) in l.table.iter_mut().enumerate() {
            *r = ChunkRef::pool(i as u32);
        }
        let before = l.origin;
        let d = l.recenter(IVec3::new(1, 0, 0));
        assert_eq!(l.origin, before + IVec3::X);
        let slab = (dims.y * dims.z) as usize;
        assert_eq!(d.invalidated.len(), slab);
        assert_eq!(d.required.len(), slab);
        assert_eq!(d.released.len(), slab);
        assert!(d.invalidated.iter().all(|c| c.x == before.x));
        assert!(d.required.iter().all(|c| c.x == before.x + dims.x as i32));
        // Required chunks reuse exactly the invalidated slots, now unloaded.
        for c in &d.required {
            assert_eq!(l.chunk_ref(*c), ChunkRef::UNLOADED);
        }
        // Untouched chunks keep their refs.
        let unloaded = l.table.iter().filter(|r| **r == ChunkRef::UNLOADED).count();
        assert_eq!(unloaded, slab);

        // No move -> no work.
        assert!(l.recenter(IVec3::new(1, 0, 0)).is_empty());

        // Diagonal move by one chunk on two axes.
        let d = l.recenter(IVec3::new(2, 1, 0));
        let total = (dims.x * dims.y * dims.z) as usize;
        let kept = ((dims.x - 1) * (dims.y - 1) * dims.z) as usize;
        assert_eq!(d.invalidated.len(), total - kept);
        assert_eq!(d.required.len(), total - kept);

        // Teleport: everything changes.
        let d = l.recenter(IVec3::new(1000, 0, 0));
        assert_eq!(d.invalidated.len(), total);
        assert_eq!(d.required.len(), total);
        assert!(l.table.iter().all(|r| *r == ChunkRef::UNLOADED));
    }

    #[test]
    fn recenter_matches_scanning_both_windows() {
        // The slab walk reports exactly what testing every chunk of each
        // window against the other reports, in the same order.
        let mut rng = crate::testutil::Rng(0x5EED);
        for _ in 0..400 {
            let dims = UVec3::new(1 + rng.below(9), 1 + rng.below(9), 1 + rng.below(9));
            let c0 = IVec3::new(
                rng.below(40) as i32 - 20,
                rng.below(40) as i32 - 20,
                rng.below(40) as i32 - 20,
            );
            let step = IVec3::new(
                rng.below(7) as i32 - 3,
                rng.below(7) as i32 - 3,
                rng.below(7) as i32 - 3,
            ) * if rng.below(8) == 0 { 4 } else { 1 };
            let mut l = Level::new(0, dims, 10.0, c0);
            for (i, r) in l.table.iter_mut().enumerate() {
                *r = if i % 3 == 0 {
                    ChunkRef::EMPTY
                } else {
                    ChunkRef::pool(i as u32)
                };
            }
            let old = l.clone();
            let d = l.recenter(c0 + step);
            let mut moved = old.clone();
            moved.origin = Level::origin_for_center(dims, c0 + step);
            let left: Vec<IVec3> = old
                .window_coords()
                .filter(|c| !moved.contains(*c))
                .collect();
            let entered: Vec<IVec3> = moved
                .window_coords()
                .filter(|c| !old.contains(*c))
                .collect();
            let released: Vec<ChunkRef> = left
                .iter()
                .map(|c| old.table[old.slot_of(*c)])
                .filter(|r| r.index().is_some())
                .collect();
            assert_eq!(d.invalidated, left, "dims {dims} step {step}");
            assert_eq!(d.required, entered, "dims {dims} step {step}");
            assert_eq!(d.released, released);
            for c in &left {
                assert_eq!(l.table[l.slot_of(*c)], ChunkRef::UNLOADED);
            }
        }
    }

    #[test]
    fn recenter_across_negative_coordinates() {
        let dims = UVec3::new(4, 3, 5);
        let mut l = Level::new(0, dims, 10.0, IVec3::splat(-1));
        // Centre -1 with dims 4/3/5: origin -1 - dims / 2.
        assert_eq!(l.origin, IVec3::new(-3, -2, -3));
        for (i, r) in l.table.iter_mut().enumerate() {
            *r = ChunkRef::pool(i as u32);
        }
        let before = l.origin;
        let old_max = before + dims.as_ivec3() - 1;
        // One chunk towards -x, -y and -z at once.
        let d = l.recenter(IVec3::splat(-2));
        assert_eq!(l.origin, before - IVec3::ONE);
        let total = (dims.x * dims.y * dims.z) as usize;
        let kept = ((dims.x - 1) * (dims.y - 1) * (dims.z - 1)) as usize;
        assert_eq!(d.invalidated.len(), total - kept);
        assert_eq!(d.required.len(), total - kept);
        assert_eq!(d.released.len(), total - kept);
        // What left lies on the old max faces; what is new lies on the new
        // min faces and is unloaded.
        for c in &d.invalidated {
            assert!(!l.contains(*c) && c.cmpeq(old_max).any(), "{c}");
        }
        for c in &d.required {
            assert!(l.contains(*c) && c.cmpeq(l.origin).any(), "{c}");
            assert_eq!(l.chunk_ref(*c), ChunkRef::UNLOADED);
        }
        // Chunks that stayed kept their slot and reference (slots do not
        // depend on the origin), and the slots are still a bijection.
        let mut seen = vec![false; total];
        for c in l.window_coords() {
            let s = l.slot_of(c);
            assert!(!std::mem::replace(&mut seen[s], true));
            if !d.required.contains(&c) {
                assert_eq!(l.chunk_ref(c), ChunkRef::pool(s as u32));
            }
        }
    }
}
