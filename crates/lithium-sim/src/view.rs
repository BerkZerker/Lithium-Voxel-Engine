//! The read-only view rules see: the world at the start of the tick
//! (level 0), with a padded copy of the brick being computed and its
//! neighbourhood ([`Hood`]) for fast neighbour reads.

use glam::IVec3;
use lithium_core::consts::brick_index_v;
use lithium_core::materials::{AIR, FLAG_FOLIAGE};
use lithium_core::refs::{BrickRefKind, ChunkRefKind};
use lithium_core::{MaterialRegistry, World};

use crate::mask::{self, Mask};

/// Voxels of margin around the centre brick (the largest periodic reach).
pub const HOOD_MARGIN: i32 = 3;
/// Edge of the padded block.
pub const HOOD_SIDE: i32 = 8 + 2 * HOOD_MARGIN;
const HOOD_LEN: usize = (HOOD_SIDE * HOOD_SIDE * HOOD_SIDE) as usize;

/// A 14^3 copy of the level 0 voxels around one brick (the brick plus 3
/// voxels on every side), index `x + y*14 + z*196`.
#[derive(Clone)]
pub struct Hood {
    /// Global voxel of the block's min corner.
    pub origin: IVec3,
    data: [u8; HOOD_LEN],
}

impl Default for Hood {
    fn default() -> Self {
        Self {
            origin: IVec3::ZERO,
            data: [0; HOOD_LEN],
        }
    }
}

impl Hood {
    /// Copy the neighbourhood of level 0 brick `brick` (global brick
    /// coordinate) out of `world`; unloaded voxels read as air.
    pub fn build(&mut self, world: &World, brick: IVec3) {
        self.origin = brick * 8 - IVec3::splat(HOOD_MARGIN);
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    self.copy_brick(world, brick + IVec3::new(dx, dy, dz));
                }
            }
        }
    }

    /// Copy the part of brick `nb` that overlaps the block.
    fn copy_brick(&mut self, world: &World, nb: IVec3) {
        let base = nb * 8;
        let lo = (self.origin - base).max(IVec3::ZERO);
        let hi = (self.origin + IVec3::splat(HOOD_SIDE) - base).min(IVec3::splat(8));
        if lo.cmpge(hi).any() {
            return;
        }
        let r = brick_ref(world, nb);
        let off = base - self.origin;
        match r {
            BrickRefKind::Empty | BrickRefKind::Uniform(_) => {
                let m = if let BrickRefKind::Uniform(m) = r {
                    m
                } else {
                    AIR
                };
                for z in lo.z..hi.z {
                    for y in lo.y..hi.y {
                        let row = idx(IVec3::new(lo.x, y, z) + off);
                        self.data[row..row + (hi.x - lo.x) as usize].fill(m);
                    }
                }
            }
            BrickRefKind::Pool(i) => {
                let b = world.brick_data(i);
                for z in lo.z..hi.z {
                    for y in lo.y..hi.y {
                        let row = idx(IVec3::new(lo.x, y, z) + off);
                        let src = (lo.x + y * 8 + z * 64) as usize;
                        let n = (hi.x - lo.x) as usize;
                        self.data[row..row + n].copy_from_slice(&b.voxels[src..src + n]);
                    }
                }
            }
        }
    }

    /// Material at global voxel `v`, if it lies in the block.
    #[inline]
    pub fn get(&self, v: IVec3) -> Option<u8> {
        let l = v - self.origin;
        if l.cmpge(IVec3::ZERO).all() && l.cmplt(IVec3::splat(HOOD_SIDE)).all() {
            Some(self.data[idx(l)])
        } else {
            None
        }
    }

    /// Mask over the centre brick of the voxels within Chebyshev distance
    /// `reach` (0..=3) of a voxel whose material is in `set`: separable
    /// dilation of per-row bit masks.
    pub fn near_mask(&self, set: &crate::rule::MaterialSet, reach: i32) -> Mask {
        let n = HOOD_SIDE as usize;
        let lut: [u8; 256] = std::array::from_fn(|m| set.contains(m as u8) as u8);
        // rows[z][y]: bit x set where the material is in the set.
        let mut rows = [[0u16; HOOD_SIDE as usize]; HOOD_SIDE as usize];
        let mut any = 0u16;
        for (z, plane) in rows.iter_mut().enumerate() {
            for (y, row) in plane.iter_mut().enumerate() {
                let start = z * n * n + y * n;
                let line = &self.data[start..start + n];
                let mut bits = 0u16;
                for (x, &m) in line.iter().enumerate() {
                    bits |= (lut[m as usize] as u16) << x;
                }
                any |= bits;
                *row = bits;
            }
        }
        let any = any != 0;
        if !any {
            return mask::EMPTY;
        }
        let r = reach.clamp(0, HOOD_MARGIN) as usize;
        // x: OR of shifts by up to r.
        for plane in rows.iter_mut() {
            for row in plane.iter_mut() {
                let b = *row;
                let mut d = b;
                for s in 1..=r {
                    d |= (b << s) | (b >> s);
                }
                *row = d;
            }
        }
        let m = HOOD_MARGIN as usize;
        let mut out = mask::EMPTY;
        for (cz, word) in out.iter_mut().enumerate() {
            let mut w = 0u64;
            for cy in 0..8 {
                let mut acc = 0u16;
                for plane in &rows[cz + m - r..=cz + m + r] {
                    for row in &plane[cy + m - r..=cy + m + r] {
                        acc |= row;
                    }
                }
                w |= (((acc >> m) & 0xFF) as u64) << (cy * 8);
            }
            *word = w;
        }
        out
    }
}

#[inline]
fn idx(l: IVec3) -> usize {
    (l.x + l.y * HOOD_SIDE + l.z * HOOD_SIDE * HOOD_SIDE) as usize
}

/// Unchecked reads around one voxel of the brick being computed, within
/// [`HOOD_MARGIN`] voxels: for rules that read a fixed neighbourhood many
/// times (fire's 124-voxel hazard sum). Offsets are turned into index
/// deltas once ([`Window::delta`]).
#[derive(Clone, Copy)]
pub struct Window<'a> {
    data: &'a [u8; HOOD_LEN],
    centre: usize,
}

impl Window<'_> {
    /// The index delta of offset `d` (each component within the margin).
    pub const fn delta(d: IVec3) -> isize {
        (d.x + d.y * HOOD_SIDE + d.z * HOOD_SIDE * HOOD_SIDE) as isize
    }

    /// Material at the voxel `delta` (from [`Window::delta`]) away.
    #[inline]
    pub fn at(&self, delta: isize) -> u8 {
        self.data[(self.centre as isize + delta) as usize]
    }
}

/// The kind of level 0 brick `gb` (global brick coordinate); unloaded
/// reads as empty.
#[inline]
pub(crate) fn brick_ref(world: &World, gb: IVec3) -> BrickRefKind {
    let c = gb >> 3;
    match world.level0_ref(c).kind() {
        ChunkRefKind::Pool(ci) => {
            world.chunk_data(ci).bricks[brick_index_v((gb & 7).as_uvec3())].kind()
        }
        ChunkRefKind::Uniform(m) => BrickRefKind::Uniform(m),
        ChunkRefKind::Empty | ChunkRefKind::Unloaded => BrickRefKind::Empty,
    }
}

/// What a rule reads: the world as it was at the start of the tick.
pub struct SimView<'a> {
    pub(crate) world: &'a World,
    pub(crate) tick: u64,
    pub(crate) seed: u32,
    pub(crate) hood: Option<&'a Hood>,
    /// Brick being computed and its disturbed mask.
    pub(crate) brick: IVec3,
    pub(crate) disturbed: Mask,
    /// The heat field (`None` without one).
    pub(crate) heat: Option<crate::heat::HeatRead<'a>>,
    /// The heat sources that may reach the brick being computed, found
    /// at the first temperature read (heat-math §4).
    pub(crate) near: std::cell::OnceCell<crate::heat::reach::Near>,
    /// The water simulation, for moving (particle-owned) voxels.
    pub(crate) water: Option<&'a crate::water::WaterSim>,
}

impl<'a> SimView<'a> {
    /// A view of `world` at `tick` with no brick context (tests, tools).
    pub fn new(world: &'a World, tick: u64, seed: u32) -> Self {
        Self {
            world,
            tick,
            seed,
            hood: None,
            brick: IVec3::splat(i32::MIN / 16),
            disturbed: mask::EMPTY,
            heat: None,
            near: std::cell::OnceCell::new(),
            water: None,
        }
    }

    /// Material of global level 0 voxel `v` (air where not loaded).
    #[inline]
    pub fn get(&self, v: IVec3) -> u8 {
        if let Some(h) = self.hood
            && let Some(m) = h.get(v)
        {
            return m;
        }
        self.world.level0_voxel(v)
    }

    /// A [`Window`] around `v` if `v` is in the brick being computed and
    /// its neighbourhood was copied (periodic rules); `None` otherwise
    /// (use [`SimView::get`]).
    #[inline]
    pub fn window(&self, v: IVec3) -> Option<Window<'_>> {
        let h = self.hood?;
        if (v >> 3) != self.brick {
            return None;
        }
        Some(Window {
            data: &h.data,
            centre: idx(v - h.origin),
        })
    }

    /// The tick being computed.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The world's 32-bit simulation seed.
    pub fn seed(&self) -> u32 {
        self.seed
    }

    /// The material registry.
    pub fn materials(&self) -> &MaterialRegistry {
        &self.world.materials
    }

    /// Whether `m` is foliage (blades, leaves, flowers, saplings).
    #[inline]
    pub fn is_foliage(&self, m: u8) -> bool {
        m != AIR && self.world.materials.get(m).flags & FLAG_FOLIAGE != 0
    }

    /// Whether `m` lets light and rain through: air or foliage.
    #[inline]
    pub fn is_open(&self, m: u8) -> bool {
        m == AIR || self.is_foliage(m)
    }

    /// Whether voxel `v` of the brick being computed is disturbed (a
    /// command or rule changed it or a neighbour). Always false outside
    /// that brick.
    #[inline]
    pub fn disturbed(&self, v: IVec3) -> bool {
        (v >> 3) == self.brick && mask::get(&self.disturbed, brick_index_v((v & 7).as_uvec3()))
    }

    /// The world itself (read only).
    pub fn world(&self) -> &World {
        self.world
    }

    /// The heat field's temperature of the brick being computed, m°C,
    /// if it is in the field (near a heat source; `docs/systems/heat.md`).
    pub fn heat_mc(&self) -> Option<i32> {
        self.heat?.cell(self.brick)
    }

    /// The temperature voxel `v` feels, m°C, and whether a heat source's
    /// sphere holds it (heat-math §4): the ambient (`[heat] ambient_c`)
    /// outside every sphere; `None` without a heat field.
    pub fn temperature_at(&self, v: IVec3) -> Option<(i32, bool)> {
        let h = self.heat?;
        let b = v >> 3;
        Some(if b == self.brick {
            h.felt(self.near_here(&h), v)
        } else {
            h.felt(&h.near(b), v)
        })
    }

    /// Bounds on the temperatures the voxels of the brick being computed
    /// feel: `Some(None)` when no source's sphere touches it (every voxel
    /// at the ambient), `None` without a heat field.
    pub fn brick_temperatures(&self) -> Option<Option<(i32, i32)>> {
        let h = self.heat?;
        Some(h.bounds(self.near_here(&h), self.brick))
    }

    /// The ambient, m°C, if there is a heat field.
    pub fn ambient_mc(&self) -> Option<i32> {
        self.heat.map(|h| h.ambient())
    }

    fn near_here(&self, h: &crate::heat::HeatRead<'_>) -> &crate::heat::reach::Near {
        self.near.get_or_init(|| h.near(self.brick))
    }

    /// Whether any voxel of the brick being computed is disturbed.
    pub fn any_disturbed(&self) -> bool {
        mask::any(&self.disturbed)
    }

    /// Whether voxel `v` is moving water (its liquid is owned by the
    /// water's particles); rules leave such voxels to the water. Only air
    /// and the liquid can hold it: a stream's drawn sheet crosses solids
    /// too, and ice under one never melted.
    pub fn is_moving(&self, v: IVec3) -> bool {
        self.water.is_some_and(|w| {
            let m = self.get(v);
            (m == AIR || m == w.liquid()) && w.is_owned(v)
        })
    }
}

#[cfg(test)]
mod tests {
    use glam::UVec3;
    use lithium_core::PackedChunk;
    use lithium_core::config::{LevelConfig, WorldConfig};
    use lithium_core::testutil::mat::{DIRT, EMBER, STONE};

    use super::*;
    use crate::rule::MaterialSet;

    #[test]
    fn hood_copies_neighbours_and_dilates() {
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(2),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
        w.set_voxel(0, IVec3::new(8, 0, 9), DIRT).unwrap();
        w.set_voxel(0, IVec3::new(18, 1, 10), EMBER).unwrap();
        let mut h = Hood::default();
        h.build(&w, IVec3::new(1, 0, 1));
        for z in 5..19 {
            for y in -3..11 {
                for x in 5..19 {
                    let v = IVec3::new(x, y, z);
                    assert_eq!(h.get(v), Some(w.get_voxel(0, v)), "{v}");
                }
            }
        }
        assert_eq!(h.get(IVec3::new(4, 0, 9)), None);
        // An ember at x = 18 is 3 voxels right of the brick (x 8..16):
        // reach 2 does not reach the brick, reach 3 reaches x = 15.
        let set = MaterialSet::of(&[EMBER]);
        assert_eq!(h.near_mask(&set, 2), mask::EMPTY);
        let m = h.near_mask(&set, 3);
        let want: Vec<usize> = (0..512)
            .filter(|&i| {
                let c = mask::coord(i).as_ivec3() + IVec3::new(8, 0, 8);
                (c - IVec3::new(18, 1, 10)).abs().max_element() <= 3
            })
            .collect();
        assert_eq!(mask::iter(&m).collect::<Vec<_>>(), want);
    }
}
