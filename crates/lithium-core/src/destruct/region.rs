//! The copy of the world a destroy event reads (`destruction.md`, "One
//! destruction event", step 3): the level 0 bricks of a box around the
//! origin, copied so the fill can run on a worker thread while the world
//! keeps changing, and compared with the world again before the result is
//! applied.
//!
//! Since the box is the connectivity search box (reach plus 4 m) around
//! the fill's box. The fill's box must be loaded; bricks of the outer
//! part may lie in unloaded chunks or outside the window: they are kept
//! as *missing* slots, which read as air and anchor whatever touches them
//! (the search never detaches what it cannot). Since phase the copy
//! carries the structure pages of its bricks
//! ([`crate::World::structure`]): the fill reads piece colours for its
//! seams and the split for its pieces. It also carries the wear pages
//! ([`crate::World::wear`]): a hit adds to what the voxels already took.
//!
//! A burn-out settle runs on the tick's thread against the world itself,
//! so its region borrows the world's bricks and pages
//! ([`Region::view_around`]) instead of copying them.

use std::borrow::Cow;

use glam::IVec3;

use crate::attr::StructureByte;
use crate::brick::Brick;
use crate::command::restore::loaded;
use crate::consts::{BRICK_VOXELS, brick_index_v};
use crate::refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};
use crate::world::World;

/// Level 0 bricks of a box, as refs (`EMPTY`, uniform, or an index into
/// the mixed bricks, copied or borrowed from the world `'w`).
/// Coordinates inside are *local*: voxel `(0, 0, 0)` is the min corner of
/// brick `min_brick`.
#[derive(Debug, Clone, PartialEq)]
pub struct Region<'w> {
    /// Global level 0 brick coordinate of the first slot.
    pub min_brick: IVec3,
    /// Bricks per axis.
    pub dims: IVec3,
    slots: Vec<BrickRef>,
    /// The copied mixed bricks, or the world's brick pool.
    mixed: Cow<'w, [Brick]>,
    /// Per slot: the [`MISSING`] bit.
    flags: Vec<u8>,
    /// Per slot, an index into `pages` or [`NO_PAGE`]; empty when no
    /// slot has a structure page.
    page_of: Vec<u32>,
    /// Structure pages.
    pages: Vec<Cow<'w, [u8; BRICK_VOXELS]>>,
    /// Per slot, an index into `wear` or [`NO_PAGE`]; empty when no slot
    /// has worn voxels.
    wear_of: Vec<u32>,
    /// Wear pages.
    wear: Vec<Cow<'w, [u8; BRICK_VOXELS]>>,
}

/// How a region holds the world's bricks and pages: copied (`'o` free of
/// the world's borrow `'r`) or borrowed.
trait Hold<'r, 'o> {
    /// The mixed bricks to start from: none copied, or the pool.
    fn mixed(world: &'r World) -> Cow<'o, [Brick]>;
    fn page(p: &'r [u8; BRICK_VOXELS]) -> Cow<'o, [u8; BRICK_VOXELS]>;
}

struct Copied;

impl<'r> Hold<'r, 'static> for Copied {
    fn mixed(_: &'r World) -> Cow<'static, [Brick]> {
        Cow::Owned(Vec::new())
    }
    fn page(p: &'r [u8; BRICK_VOXELS]) -> Cow<'static, [u8; BRICK_VOXELS]> {
        Cow::Owned(*p)
    }
}

struct Borrowed;

impl<'r> Hold<'r, 'r> for Borrowed {
    fn mixed(world: &'r World) -> Cow<'r, [Brick]> {
        Cow::Borrowed(world.bricks.items())
    }
    fn page(p: &'r [u8; BRICK_VOXELS]) -> Cow<'r, [u8; BRICK_VOXELS]> {
        Cow::Borrowed(p)
    }
}

/// No structure page for this slot.
const NO_PAGE: u32 = u32::MAX;

/// Slot flag: the brick's chunk is unloaded or outside the window.
const MISSING: u8 = 1;

impl Region<'static> {
    /// Copy level 0 bricks `min_brick..=max_brick` (global brick
    /// coordinates). `None` if any of them lies in a level 0 chunk that is
    /// outside the window or not loaded: an event never reads terrain it
    /// cannot see.
    pub fn capture(world: &World, min_brick: IVec3, max_brick: IVec3) -> Option<Self> {
        Self::capture_around(world, min_brick, max_brick, min_brick, max_brick)
    }

    /// Copy level 0 bricks `min_brick..=max_brick`, of which
    /// `inner_min..=inner_max` (inside it) must be loaded: `None`
    /// otherwise. Outer bricks in unloaded chunks become missing slots.
    pub fn capture_around(
        world: &World,
        min_brick: IVec3,
        max_brick: IVec3,
        inner_min: IVec3,
        inner_max: IVec3,
    ) -> Option<Self> {
        build::<Copied>(world, min_brick, max_brick, inner_min, inner_max)
    }
}

impl<'w> Region<'w> {
    /// [`Region::capture_around`] borrowing the world's bricks and pages,
    /// for a reader that runs while the world stands still.
    pub fn view_around(
        world: &'w World,
        min_brick: IVec3,
        max_brick: IVec3,
        inner_min: IVec3,
        inner_max: IVec3,
    ) -> Option<Self> {
        build::<Borrowed>(world, min_brick, max_brick, inner_min, inner_max)
    }

    /// Whether the world still holds exactly these bricks (nothing
    /// changed them since the copy): a result computed from this copy is
    /// then what the world would compute now.
    pub fn matches(&self, world: &World) -> bool {
        let mut chunk_loaded = (IVec3::splat(i32::MIN), false, ChunkRef::UNLOADED);
        let mut slot = 0;
        for z in 0..self.dims.z {
            for y in 0..self.dims.y {
                for x in 0..self.dims.x {
                    let gb = self.min_brick + IVec3::new(x, y, z);
                    let c = gb >> 3;
                    if chunk_loaded.0 != c {
                        chunk_loaded = (c, loaded(world, 0, c), world.chunk_ref(0, c));
                    }
                    let flags = self.flags[slot];
                    let mine = self.slots[slot];
                    slot += 1;
                    if chunk_loaded.1 == (flags & MISSING != 0) {
                        return false;
                    }
                    if !chunk_loaded.1 {
                        continue;
                    }
                    if world.structure_layer.page(gb) != self.structure_page(slot - 1)
                        || world.wear.page(gb) != self.wear_page(slot - 1)
                    {
                        return false;
                    }
                    let r = brick_in(world, chunk_loaded.2, gb);
                    let same = match (mine.kind(), r.kind()) {
                        (BrickRefKind::Pool(a), BrickRefKind::Pool(b)) => {
                            self.mixed[a as usize] == *world.brick_data(b)
                        }
                        (BrickRefKind::Pool(_), _) | (_, BrickRefKind::Pool(_)) => false,
                        _ => mine == r,
                    };
                    if !same {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Size in voxels per axis.
    pub fn size_vox(&self) -> IVec3 {
        self.dims * 8
    }

    /// Global level 0 voxel of local voxel `(0, 0, 0)`.
    pub fn voxel_min(&self) -> IVec3 {
        self.min_brick * 8
    }

    /// Number of brick slots.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Whether local voxel `v` is inside the region.
    #[inline]
    pub fn contains(&self, v: IVec3) -> bool {
        v.cmpge(IVec3::ZERO).all() && v.cmplt(self.size_vox()).all()
    }

    /// Slot of local brick `b` (inside the region).
    #[inline]
    pub fn slot_of(&self, b: IVec3) -> usize {
        (b.x + self.dims.x * (b.y + self.dims.y * b.z)) as usize
    }

    /// Local brick coordinate of `slot`.
    #[inline]
    pub fn slot_coord(&self, slot: usize) -> IVec3 {
        let s = slot as i32;
        IVec3::new(
            s % self.dims.x,
            (s / self.dims.x) % self.dims.y,
            s / (self.dims.x * self.dims.y),
        )
    }

    /// Whether `slot`'s chunk was unloaded or outside the window (the
    /// slot reads as air and anchors the connectivity search).
    #[inline]
    pub fn is_missing(&self, slot: usize) -> bool {
        self.flags[slot] & MISSING != 0
    }

    /// The ref of `slot` (pool refs index this region's copies).
    #[inline]
    pub fn slot_ref(&self, slot: usize) -> BrickRef {
        self.slots[slot]
    }

    /// Material of voxel `vi` (`x + y*8 + z*64`) of `slot`.
    #[inline]
    pub fn material_at(&self, slot: usize, vi: usize) -> u8 {
        match self.slots[slot].kind() {
            BrickRefKind::Empty => 0,
            BrickRefKind::Uniform(m) => m,
            BrickRefKind::Pool(i) => self.mixed[i as usize].voxels[vi],
        }
    }

    /// Whether any slot carries a structure page (otherwise every colour
    /// is 0 and the seam and split rules have nothing to do).
    #[inline]
    pub fn has_structure(&self) -> bool {
        !self.pages.is_empty()
    }

    /// The structure page of `slot`, if its brick has one.
    #[inline]
    pub fn structure_page(&self, slot: usize) -> Option<&[u8; BRICK_VOXELS]> {
        match self.page_of.get(slot) {
            Some(&p) if p != NO_PAGE => Some(&self.pages[p as usize]),
            _ => None,
        }
    }

    /// Whether any voxel of the copy is worn.
    pub fn has_wear(&self) -> bool {
        !self.wear.is_empty()
    }

    /// The wear page of `slot`, if its brick has worn voxels.
    #[inline]
    pub fn wear_page(&self, slot: usize) -> Option<&[u8; BRICK_VOXELS]> {
        match self.wear_of.get(slot) {
            Some(&p) if p != NO_PAGE => Some(&self.wear[p as usize]),
            _ => None,
        }
    }

    /// Wear points of voxel `vi` of `slot` (0 without a page).
    #[inline]
    pub fn wear_at(&self, slot: usize, vi: usize) -> u8 {
        self.wear_page(slot).map_or(0, |p| p[vi])
    }

    /// Structure byte of voxel `vi` of `slot` (0 without a page).
    #[inline]
    pub fn structure_at(&self, slot: usize, vi: usize) -> StructureByte {
        StructureByte(self.structure_page(slot).map_or(0, |p| p[vi]))
    }

    /// Piece colour of voxel `vi` of `slot` (0: not a piece).
    #[inline]
    pub fn colour_at(&self, slot: usize, vi: usize) -> u8 {
        self.structure_at(slot, vi).colour()
    }

    /// Piece colour of local voxel `v`; 0 outside the region.
    #[inline]
    pub fn colour(&self, v: IVec3) -> u8 {
        if !self.contains(v) {
            return 0;
        }
        self.colour_at(self.slot_of(v >> 3), brick_index_v((v & 7).as_uvec3()))
    }

    /// Material of local voxel `v`; air outside the region.
    #[inline]
    pub fn material(&self, v: IVec3) -> u8 {
        if !self.contains(v) {
            return 0;
        }
        let slot = self.slot_of(v >> 3);
        self.material_at(slot, brick_index_v((v & 7).as_uvec3()))
    }

    /// The brick in `slot`, expanded.
    pub fn brick(&self, slot: usize) -> Brick {
        match self.slots[slot].kind() {
            BrickRefKind::Empty => Brick::EMPTY,
            BrickRefKind::Uniform(m) => Brick::filled(m),
            BrickRefKind::Pool(i) => self.mixed[i as usize],
        }
    }

    /// For each voxel of `slot`, how many of its 26 neighbours are of a
    /// material marked in `confines` (the confinement count,
    /// `destruction-math.md` §3: solids and water, not foliage). A box
    /// filter over the brick and a one-voxel border.
    pub fn solid_counts(&self, slot: usize, confines: &[bool; 256], out: &mut [u8; BRICK_VOXELS]) {
        const P: usize = 10;
        let base = self.slot_coord(slot) * 8 - 1;
        let mut a = [0u8; P * P * P];
        for z in 0..P {
            for y in 0..P {
                for x in 0..P {
                    let v = base + IVec3::new(x as i32, y as i32, z as i32);
                    a[x + P * (y + P * z)] = confines[self.material(v) as usize] as u8;
                }
            }
        }
        let mut b = [0u8; P * P * P];
        for z in 0..P {
            for y in 0..P {
                for x in 1..P - 1 {
                    let i = x + P * (y + P * z);
                    b[i] = a[i - 1] + a[i] + a[i + 1];
                }
            }
        }
        let mut c = [0u8; P * P * P];
        for z in 0..P {
            for y in 1..P - 1 {
                for x in 1..P - 1 {
                    let i = x + P * (y + P * z);
                    c[i] = b[i - P] + b[i] + b[i + P];
                }
            }
        }
        for z in 1..P - 1 {
            for y in 1..P - 1 {
                for x in 1..P - 1 {
                    let i = x + P * (y + P * z);
                    let n = c[i - P * P] + c[i] + c[i + P * P] - a[i];
                    out[(x - 1) + 8 * (y - 1) + 64 * (z - 1)] = n;
                }
            }
        }
    }

    /// Bytes this copy holds (brick table and mixed bricks).
    pub fn bytes(&self) -> usize {
        self.slots.len() * (size_of::<BrickRef>() + 1)
            + match &self.mixed {
                Cow::Owned(m) => m.len() * size_of::<Brick>(),
                Cow::Borrowed(_) => 0,
            }
            + self.page_of.len() * 4
            + self.pages.len() * BRICK_VOXELS
    }
}

/// The region of bricks `min_brick..=max_brick` (see
/// [`Region::capture_around`]), its bricks and pages held as `H` holds
/// them.
fn build<'r, 'o, H: Hold<'r, 'o>>(
    world: &'r World,
    min_brick: IVec3,
    max_brick: IVec3,
    inner_min: IVec3,
    inner_max: IVec3,
) -> Option<Region<'o>> {
    let dims = max_brick - min_brick + 1;
    if dims.cmple(IVec3::ZERO).any() || world.levels.is_empty() {
        return None;
    }
    let (cmin, cmax) = (inner_min >> 3i32, inner_max >> 3i32);
    for z in cmin.z..=cmax.z {
        for y in cmin.y..=cmax.y {
            for x in cmin.x..=cmax.x {
                if !loaded(world, 0, IVec3::new(x, y, z)) {
                    return None;
                }
            }
        }
    }
    let n = (dims.x * dims.y * dims.z) as usize;
    let mut slots = Vec::with_capacity(n);
    let mut flags = Vec::with_capacity(n);
    let mut mixed = H::mixed(world);
    let any_structure = !world.structure_layer.is_empty();
    let mut page_of = Vec::new();
    let mut pages = Vec::new();
    let any_wear = !world.wear.is_empty();
    let mut wear_of = Vec::new();
    let mut wear = Vec::new();
    let mut chunk_loaded = (IVec3::splat(i32::MIN), false, ChunkRef::UNLOADED);
    for z in 0..dims.z {
        for y in 0..dims.y {
            for x in 0..dims.x {
                let gb = min_brick + IVec3::new(x, y, z);
                let c = gb >> 3;
                if chunk_loaded.0 != c {
                    chunk_loaded = (c, loaded(world, 0, c), world.chunk_ref(0, c));
                }
                if !chunk_loaded.1 {
                    slots.push(BrickRef::EMPTY);
                    flags.push(MISSING);
                    continue;
                }
                if let Some(page) = any_structure
                    .then(|| world.structure_layer.page(gb))
                    .flatten()
                {
                    page_of.resize(flags.len(), NO_PAGE);
                    page_of.push(pages.len() as u32);
                    pages.push(H::page(page));
                }
                if let Some(page) = any_wear.then(|| world.wear.page(gb)).flatten() {
                    wear_of.resize(flags.len(), NO_PAGE);
                    wear_of.push(wear.len() as u32);
                    wear.push(H::page(page));
                }
                flags.push(0);
                let r = brick_in(world, chunk_loaded.2, gb);
                slots.push(match r.kind() {
                    BrickRefKind::Pool(i) => match &mut mixed {
                        Cow::Owned(copied) => {
                            copied.push(*world.brick_data(i));
                            BrickRef::pool(copied.len() as u32 - 1)
                        }
                        // The pool's own index.
                        Cow::Borrowed(_) => r,
                    },
                    _ => r,
                });
            }
        }
    }
    if !page_of.is_empty() {
        page_of.resize(flags.len(), NO_PAGE);
    }
    if !wear_of.is_empty() {
        wear_of.resize(flags.len(), NO_PAGE);
    }
    Some(Region {
        min_brick,
        dims,
        slots,
        mixed,
        flags,
        page_of,
        pages,
        wear_of,
        wear,
    })
}

/// Level 0 brick `gb`'s reference in the chunk whose reference is `cref`
/// ([`World::brick_ref`] with the chunk looked up once for its bricks:
/// the window's slot is three divisions a brick).
fn brick_in(world: &World, cref: ChunkRef, gb: IVec3) -> BrickRef {
    match cref.kind() {
        ChunkRefKind::Pool(ci) => world.chunk_data(ci).bricks[brick_index_v((gb & 7).as_uvec3())],
        ChunkRefKind::Uniform(m) => BrickRef::uniform(m),
        ChunkRefKind::Empty | ChunkRefKind::Unloaded => BrickRef::EMPTY,
    }
}
