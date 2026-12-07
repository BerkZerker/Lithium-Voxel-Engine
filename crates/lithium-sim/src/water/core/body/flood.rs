//! What a body operation reads of the world, and the bit-parallel floods it
//! is built from.
//!
//! The world is read a level 0 brick at a time as two masks, solid and
//! water (bit `x + 8 y + 64 z`); a voxel of a chunk that is not loaded
//! reads as solid and marks the operation as touching the frontier. A
//! *layer* is one voxel row of a set of brick columns: per brick column
//! `(bz, bx)` a `u64` with bit `x + 8 z` ([`row`]). The floods dilate
//! masks with shifts, never voxel by voxel, and walk bricks and brick
//! columns in a FIFO seeded in key order, so what they find does not
//! depend on anything but the world.

use std::collections::{BTreeMap, VecDeque};

use glam::IVec3;
use lithium_core::World;
use lithium_core::consts::brick_index_v;
use lithium_core::materials::AIR;
use lithium_core::refs::{BrickRefKind, ChunkRefKind};

use super::blocks::{Blocks, Slots};
use crate::keymap::KeyMap;
use crate::state::loaded;
use crate::view::brick_ref;

/// A global level 0 brick, as an ordered key `(z, y, x)`.
pub(crate) type BKey = (i32, i32, i32);
/// A brick column `(bz, bx)`.
pub(crate) type Col = (i32, i32);
/// One layer of a set of brick columns: bit `x + 8 z` per column.
pub(crate) type Layer = BTreeMap<Col, u64>;
/// A set of voxels: per brick, bit `x + 8 y + 64 z`.
pub(crate) type Cells = BTreeMap<BKey, [u64; 8]>;

/// Bits of a row (`x + 8 z`) or brick word whose `x` is not 0.
pub(crate) const NOT_X0: u64 = 0xFEFE_FEFE_FEFE_FEFE;
/// Bits whose `x` is not 7.
pub(crate) const NOT_X7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
/// Bits whose `x` is 0.
const X0: u64 = 0x0101_0101_0101_0101;

#[inline]
pub(crate) fn bkey(gb: IVec3) -> BKey {
    (gb.z, gb.y, gb.x)
}

#[inline]
pub(crate) fn unbkey(k: BKey) -> IVec3 {
    IVec3::new(k.2, k.1, k.0)
}

/// Row `ly` of brick mask `m` as a layer row (bit `x + 8 z`).
#[inline]
pub(crate) fn row(m: &[u64; 8], ly: i32) -> u64 {
    let mut r = 0u64;
    for (z, &w) in m.iter().enumerate() {
        r |= ((w >> (8 * ly)) & 0xFF) << (8 * z);
    }
    r
}

/// Set row `ly` of brick mask `m` to the bits of `r` (bit `x + 8 z`).
#[inline]
pub(crate) fn or_row(m: &mut [u64; 8], ly: i32, r: u64) {
    for (z, w) in m.iter_mut().enumerate() {
        *w |= ((r >> (8 * z)) & 0xFF) << (8 * ly);
    }
}

/// The voxel bit of `v` in its brick: (word, bit).
#[inline]
pub(crate) fn bit_of(v: IVec3) -> (usize, u32) {
    let l = v & 7;
    (l.z as usize, (l.x + 8 * l.y) as u32)
}

/// Whether voxel `v` is in `cells`.
#[inline]
pub(crate) fn has(cells: &Cells, v: IVec3) -> bool {
    let (w, b) = bit_of(v);
    cells
        .get(&bkey(v >> 3))
        .is_some_and(|m| (m[w] >> b) & 1 != 0)
}

/// Add voxel `v` to `cells`.
#[inline]
pub(crate) fn insert(cells: &mut Cells, v: IVec3) {
    let (w, b) = bit_of(v);
    cells.entry(bkey(v >> 3)).or_insert([0; 8])[w] |= 1 << b;
}

/// Voxels in `cells`.
pub(crate) fn count(cells: &Cells) -> u64 {
    cells
        .values()
        .map(|m| m.iter().map(|w| w.count_ones() as u64).sum::<u64>())
        .sum()
}

/// `a` without the voxels of `b`.
pub(crate) fn minus(a: &Cells, b: &Cells) -> Cells {
    let mut out = Cells::new();
    for (k, m) in a {
        let o = b.get(k);
        let mut r = *m;
        if let Some(o) = o {
            for (w, x) in r.iter_mut().zip(o) {
                *w &= !x;
            }
        }
        if r != [0; 8] {
            out.insert(*k, r);
        }
    }
    out
}

/// The lowest voxel of `cells` in (y, z, x) order.
pub(crate) fn lowest(cells: &Cells) -> Option<IVec3> {
    let mut best: Option<IVec3> = None;
    for (k, m) in cells {
        for ly in 0..8 {
            let r = row(m, ly);
            if r != 0 {
                let i = r.trailing_zeros() as i32;
                let v = unbkey(*k) * 8 + IVec3::new(i & 7, ly, i >> 3);
                if best.is_none_or(|b| (v.y, v.z, v.x) < (b.y, b.z, b.x)) {
                    best = Some(v);
                }
                break;
            }
        }
    }
    best
}

/// Solid and water masks of one level 0 brick.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Masks {
    pub(crate) solid: [u64; 8],
    pub(crate) water: [u64; 8],
    /// Open voxels the columns hold water in: not a body's to fill, but
    /// open for its outlets.
    pub(crate) held: [u64; 8],
    pub(crate) unloaded: bool,
}

impl Masks {
    /// Open voxels that hold no water, still or moving (air, for the
    /// bodies' regions).
    #[inline]
    pub(crate) fn air(&self) -> [u64; 8] {
        let mut a = [0u64; 8];
        for (z, w) in a.iter_mut().enumerate() {
            *w = !(self.solid[z] | self.water[z] | self.held[z]);
        }
        a
    }

    /// Open voxels that hold no still water (air or the columns' water:
    /// where a body's water can run out).
    #[inline]
    pub(crate) fn open(&self) -> [u64; 8] {
        let mut a = [0u64; 8];
        for (z, w) in a.iter_mut().enumerate() {
            *w = !(self.solid[z] | self.water[z]);
        }
        a
    }
}

/// The voxels of a global brick the columns hold water in, for the bodies'
/// reads: `None` where no columns run.
pub(crate) type Held<'a> = Option<&'a (dyn Fn(IVec3) -> [u64; 8] + 'a)>;

/// Bricks read during one body operation (cached; lookups only, never
/// iterated, so the hash map's order cannot reach any state).
pub(crate) struct Reader<'w> {
    pub(crate) world: &'w World,
    water: u8,
    held: Held<'w>,
    cache: crate::keymap::KeyMap<IVec3, Masks>,
    /// Whether a read reached a chunk that is not loaded.
    pub(crate) frontier: bool,
    /// Unloaded chunks are walls, not a frontier: a finite body's shape
    /// stops at them as at stone (it freezes there).
    pub(crate) walls: bool,
    /// The chunks of the unloaded bricks that set [`Reader::frontier`],
    /// in the order met (repeats kept apart only when not consecutive).
    pub(crate) touched: Vec<IVec3>,
    /// Bricks read from the world (each once): the operation's cost, as 512
    /// voxels a brick (a bounded refresh reads only the bricks that
    /// changed).
    pub(crate) reads: u64,
    /// The window's outer ring of chunks reads as not loaded (the bodies'
    /// readers, that ring is their frontier).
    reach: bool,
    /// Time [`Reader::water_once`]'s reads from the world and count those
    /// of mixed bricks (read voxel by voxel): the stage costs.
    pub(crate) timed: bool,
    /// Of `reads`, the mixed bricks [`Reader::water_once`] read, and the
    /// time its reads took (when `timed`).
    pub(crate) mixed: u64,
    /// See [`Reader::mixed`].
    pub(crate) read_time: std::time::Duration,
}

/// [`flood3`]'s per-brick (eligible, reached) masks: a small index from
/// brick to slot, the slots in the order first reached (a sea's chunk row
/// is 50, 000 bricks, and a map holding the 128-byte masks themselves
/// missed the cache on every insert).
#[derive(Default)]
struct Seen {
    slot: Slots,
    masks: Blocks<([u64; 8], [u64; 8])>,
}

impl Seen {
    fn clear(&mut self) {
        self.slot.clear();
        self.masks.clear();
    }
}

thread_local! {
    /// Readers' brick caches, emptied and retained for the next reader on
    /// the thread so their allocation is reused (avoiding repeated
    /// rehashing up to 68,000 bricks on large sea floods). Lookups only.
    static MASK_MAPS: std::cell::RefCell<Vec<KeyMap<IVec3, Masks>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// [`flood3`]'s buffers, emptied, kept for the next flood on any thread
/// ([`Kept`]), at most [`KEPT_FLOOD_BYTES`] in all.
static KEPT_FLOODS: std::sync::Mutex<Vec<Kept>> = std::sync::Mutex::new(Vec::new());

/// Bytes of floods' buffers kept at most, across all threads: room for a
/// sea's flood at its largest seen (372, 000 bricks, room for 2^19 at about
/// 250 B a brick, 130 MB) and smaller ones. Kept per thread they could hold
/// 2 sets of 130 MB on each of 12 pool threads, 3 GB, on a machine whose
/// RAM ran out once and whose GPU floor is 4 GB. The smallest sets go first
/// when over.
const KEPT_FLOOD_BYTES: usize = 256 << 20;

/// Bytes of floods' buffers kept now (the bench's report).
pub(crate) fn kept_flood_bytes() -> usize {
    KEPT_FLOODS
        .lock()
        .map_or(0, |p| p.iter().map(Kept::bytes).sum())
}

/// A [`Flood3`]'s buffers, emptied, kept for the next flood (slow floods,
/// 4-7 ms, grew their per-brick masks past 131, 072 bricks, a 16 MB copy
/// into a new 32 MB block; `told`, the queue and the lists grew from empty
/// each flood).
#[derive(Default)]
struct Kept {
    seen: Seen,
    queue: VecDeque<(BKey, [u64; 8])>,
    order: Vec<(BKey, u32)>,
    listed: Vec<bool>,
    told: Blocks<[u64; 8]>,
    fresh: Vec<(BKey, u32)>,
    is_fresh: Vec<bool>,
    unfolded: Vec<(BKey, u32)>,
    is_unfolded: Vec<bool>,
}

impl Kept {
    /// The largest kept buffers, or new ones.
    fn take() -> Self {
        let Ok(mut p) = KEPT_FLOODS.lock() else {
            return Self::default();
        };
        (0..p.len())
            .max_by_key(|&i| p[i].bytes())
            .map(|i| p.swap_remove(i))
            .unwrap_or_default()
    }

    /// Bytes their room takes.
    fn bytes(&self) -> usize {
        use std::mem::size_of;
        self.seen.slot.bytes()
            + self.seen.masks.capacity() * size_of::<([u64; 8], [u64; 8])>()
            + self.queue.capacity() * size_of::<(BKey, [u64; 8])>()
            + self.order.capacity() * size_of::<(BKey, u32)>()
            + self.listed.capacity()
            + self.told.capacity() * size_of::<[u64; 8]>()
            + self.fresh.capacity() * size_of::<(BKey, u32)>()
            + self.is_fresh.capacity()
            + self.unfolded.capacity() * size_of::<(BKey, u32)>()
            + self.is_unfolded.capacity()
    }

    /// Empty them and keep them for the next flood, the smallest kept
    /// going first past [`KEPT_FLOOD_BYTES`].
    fn keep(mut self) {
        if self.seen.masks.capacity() == 0 || self.bytes() > KEPT_FLOOD_BYTES {
            return;
        }
        self.seen.clear();
        self.queue.clear();
        self.order.clear();
        self.listed.clear();
        self.told.clear();
        self.fresh.clear();
        self.is_fresh.clear();
        self.unfolded.clear();
        self.is_unfolded.clear();
        let Ok(mut p) = KEPT_FLOODS.lock() else {
            return;
        };
        p.push(self);
        trim(&mut p, KEPT_FLOOD_BYTES);
    }
}

/// Drop the smallest of `kept` until they take `cap` bytes at most.
fn trim(kept: &mut Vec<Kept>, cap: usize) {
    let mut total: usize = kept.iter().map(Kept::bytes).sum();
    while total > cap {
        let Some(i) = (0..kept.len()).min_by_key(|&i| kept[i].bytes()) else {
            break;
        };
        total -= kept.swap_remove(i).bytes();
    }
}

#[cfg(test)]
#[test]
fn kept_floods_stay_under_the_cap_the_smallest_going_first() {
    let set = |bricks: usize| Kept {
        order: Vec::with_capacity(bricks),
        ..Kept::default()
    };
    let one = set(1000).bytes();
    let mut kept = vec![set(1000), set(3000), set(2000)];
    trim(&mut kept, 5 * one);
    let mut left: Vec<usize> = kept.iter().map(Kept::bytes).collect();
    left.sort_unstable();
    assert_eq!(left, vec![2 * one, 3 * one], "the smallest went");
    trim(&mut kept, one);
    assert!(kept.is_empty(), "none fits");
}

/// Bytes of the readers' caches kept in `MASK_MAPS`, all threads.
static MASK_MAP_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Bytes a reader's cache `m` takes.
fn map_bytes(m: &KeyMap<IVec3, Masks>) -> usize {
    m.capacity() * (std::mem::size_of::<(IVec3, Masks)>() + 1)
}

/// Bytes of the readers' caches kept for the next readers, all threads
/// (the bench's report: `MASK_MAPS` is not bounded).
pub(crate) fn kept_mask_map_bytes() -> usize {
    MASK_MAP_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

/// A kept reader's cache, or a new one.
fn take_mask_map() -> KeyMap<IVec3, Masks> {
    let m = MASK_MAPS.with(|p| p.borrow_mut().pop()).unwrap_or_default();
    MASK_MAP_BYTES.fetch_sub(map_bytes(&m), std::sync::atomic::Ordering::Relaxed);
    m
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let mut m = std::mem::take(&mut self.cache);
        m.clear();
        MASK_MAP_BYTES.fetch_add(map_bytes(&m), std::sync::atomic::Ordering::Relaxed);
        MASK_MAPS.with(|p| p.borrow_mut().push(m));
    }
}

impl<'w> Reader<'w> {
    pub(crate) fn new(world: &'w World, water: u8) -> Self {
        Self::with_held(world, water, None)
    }

    /// A reader that also sees the columns' water (`held`).
    pub(crate) fn with_held(world: &'w World, water: u8, held: Held<'w>) -> Self {
        Self {
            world,
            water,
            held,
            cache: take_mask_map(),
            frontier: false,
            walls: false,
            touched: Vec::new(),
            reads: 0,
            reach: false,
            timed: false,
            mixed: 0,
            read_time: std::time::Duration::ZERO,
        }
    }

    /// The solid voxels of global brick `gb`, read past the cache (a tile's
    /// capture reads each brick once).
    pub(crate) fn solid_once(&self, gb: IVec3) -> [u64; 8] {
        match self.cache.get(&gb) {
            Some(m) => m.solid,
            None => read_with(self.world, self.water, gb, self.reach).solid,
        }
    }

    /// [`Reader::solid_once`] of bricks `by0..by1` of brick column
    /// `(gx, gz)`, pushed in order: a chunk's loaded state and kind read
    /// once for its bricks (a tile's capture reads 656-voxel bands).
    pub(crate) fn solid_column(
        &self,
        gx: i32,
        gz: i32,
        by0: i32,
        by1: i32,
        out: &mut Vec<[u64; 8]>,
    ) {
        let mut by = by0;
        while by < by1 {
            let end = (((by >> 3) + 1) * 8).min(by1);
            let c = IVec3::new(gx >> 3, by >> 3, gz >> 3);
            let ok = if self.reach {
                body_loaded(self.world, c)
            } else {
                loaded(self.world, c)
            };
            if !self.cache.is_empty() {
                out.extend((by..end).map(|y| self.solid_once(IVec3::new(gx, y, gz))));
            } else if !ok {
                out.extend(std::iter::repeat_n([u64::MAX; 8], (end - by) as usize));
            } else {
                match self.world.level0_ref(c).kind() {
                    ChunkRefKind::Pool(ci) => {
                        let d = self.world.chunk_data(ci);
                        out.extend((by..end).map(|y| {
                            let gb = IVec3::new(gx, y, gz);
                            let kind = d.bricks[brick_index_v((gb & 7).as_uvec3())].kind();
                            masks_of(self.world, self.water, kind).solid
                        }));
                    }
                    kind => {
                        let kind = match kind {
                            ChunkRefKind::Uniform(m) => BrickRefKind::Uniform(m),
                            _ => BrickRefKind::Empty,
                        };
                        let solid = masks_of(self.world, self.water, kind).solid;
                        out.extend(std::iter::repeat_n(solid, (end - by) as usize));
                    }
                }
            }
            by = end;
        }
    }

    /// This reader as the bodies read: the window's outer ring of chunks is
    /// not loaded.
    pub(crate) fn bodies(mut self) -> Self {
        self.reach = true;
        self
    }

    /// Read the bricks of `keys` not read yet, on the thread pool: what
    /// later reads find is the same, only sooner (a lake's 12, 000 bricks
    /// read one at a time in its refresh's flood and discovery's).
    pub(crate) fn prefetch(&mut self, keys: impl Iterator<Item = BKey>) {
        use rayon::prelude::*;
        let todo: Vec<IVec3> = keys
            .map(unbkey)
            .filter(|gb| !self.cache.contains_key(gb))
            .collect();
        let (world, water, reach) = (self.world, self.water, self.reach);
        let found: Vec<Masks> = todo
            .par_iter()
            .with_min_len(64)
            .map(|gb| read_with(world, water, *gb, reach))
            .collect();
        self.cache.reserve(todo.len());
        for (gb, mut m) in todo.into_iter().zip(found) {
            if let Some(h) = self.held {
                for (z, h) in h(gb).into_iter().enumerate() {
                    m.held[z] = h & !(m.solid[z] | m.water[z]);
                }
            }
            self.cache.insert(gb, m);
            self.reads += 1;
        }
    }

    /// A view of the bricks read so far that several threads may read
    /// at once ([`Shared`]).
    pub(crate) fn shared(&self) -> Shared<'_> {
        Shared {
            world: self.world,
            water: self.water,
            cache: &self.cache,
            reach: self.reach,
        }
    }

    /// Book what reads through [`Reader::shared`] did: `fresh` the bricks
    /// not read before (sorted and counted once each), `unloaded` whether
    /// one was not loaded.
    pub(crate) fn book_shared(&mut self, mut fresh: Vec<IVec3>, unloaded: bool) {
        fresh.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        fresh.dedup();
        self.reads += fresh.len() as u64;
        if unloaded && !self.walls {
            self.frontier = true;
        }
    }

    /// The masks of global brick `gb`.
    pub(crate) fn brick(&mut self, gb: IVec3) -> Masks {
        *self.masks(gb)
    }

    /// Row `z` (bit `x + 8 y`) of brick `gb`'s solid mask.
    pub(crate) fn solid_row(&mut self, gb: IVec3, z: usize) -> u64 {
        self.masks(gb).solid[z]
    }

    /// [`Reader::brick`] by reference (the layer reads of a lake's shape
    /// copied the masks a few hundred thousand times).
    fn masks(&mut self, gb: IVec3) -> &Masks {
        let (world, water, held, reach) = (self.world, self.water, self.held, self.reach);
        let mut fresh = false;
        let m = self.cache.entry(gb).or_insert_with(|| {
            fresh = true;
            let mut m = read_with(world, water, gb, reach);
            if let Some(h) = held {
                for (z, h) in h(gb).into_iter().enumerate() {
                    m.held[z] = h & !(m.solid[z] | m.water[z]);
                }
            }
            m
        });
        if fresh {
            self.reads += 1;
        }
        if m.unloaded && !self.walls {
            self.frontier = true;
            let c = gb >> 3;
            if self.touched.last() != Some(&c) {
                self.touched.push(c);
            }
        }
        m
    }

    /// Brick `gb`'s water mask, as [`Reader::brick`] reads it, but a brick
    /// not read yet is not kept: for a flood that meets each brick once (a
    /// sea's chunk row cached 50, 000 bricks of masks it never read again).
    pub(crate) fn water_once(&mut self, gb: IVec3) -> [u64; 8] {
        let (water, unloaded) = match self.cache.get(&gb) {
            Some(m) => (m.water, m.unloaded),
            None => {
                self.reads += 1;
                let t = self.timed.then(std::time::Instant::now);
                let m = read_with(self.world, self.water, gb, self.reach);
                if let Some(t) = t {
                    self.read_time += t.elapsed();
                    if !m.unloaded && matches!(brick_ref(self.world, gb), BrickRefKind::Pool(_)) {
                        self.mixed += 1;
                    }
                }
                (m.water, m.unloaded)
            }
        };
        if unloaded && !self.walls {
            self.frontier = true;
            let c = gb >> 3;
            if self.touched.last() != Some(&c) {
                self.touched.push(c);
            }
        }
        water
    }

    /// Whether voxel `v` holds water.
    pub(crate) fn is_water(&mut self, v: IVec3) -> bool {
        let (w, b) = bit_of(v);
        (self.masks(v >> 3).water[w] >> b) & 1 != 0
    }

    /// Whether voxel `v` holds water, still or the columns'.
    pub(crate) fn is_wet(&mut self, v: IVec3) -> bool {
        let (w, b) = bit_of(v);
        let m = self.masks(v >> 3);
        ((m.water[w] | m.held[w]) >> b) & 1 != 0
    }

    /// Whether voxel `v` is open and dry (air for the water).
    pub(crate) fn is_air(&mut self, v: IVec3) -> bool {
        let (w, b) = bit_of(v);
        (self.masks(v >> 3).air()[w] >> b) & 1 != 0
    }

    /// Layer `y` of brick column `c`: (air, water) rows.
    pub(crate) fn layer(&mut self, c: Col, y: i32) -> (u64, u64) {
        let m = self.masks(IVec3::new(c.1, y >> 3, c.0));
        let ly = y & 7;
        (row(&m.air(), ly), row(&m.water, ly))
    }

    /// Layer `y` of brick column `c`: the voxels water under is a free
    /// surface (the pool's), the open ones.
    pub(crate) fn layer_free(&mut self, c: Col, y: i32) -> u64 {
        let m = self.masks(IVec3::new(c.1, y >> 3, c.0));
        row(&m.open(), y & 7)
    }
}

/// The bricks a [`Reader`] read, for reads of open voxels from several
/// threads (a lake's outlet search, a layer a task). A brick not read yet
/// is read again at each use and not kept; the open voxels do not depend on
/// the columns' water, so they are what the reader gives.
#[derive(Clone, Copy)]
pub(crate) struct Shared<'r> {
    world: &'r World,
    water: u8,
    cache: &'r crate::keymap::KeyMap<IVec3, Masks>,
    reach: bool,
}

impl Shared<'_> {
    /// The open row (air or the columns' water) of layer `y` of brick
    /// column `c`; a brick not read before goes to `fresh`, and `unloaded`
    /// notes one that is not loaded.
    pub(crate) fn open_row(
        &self,
        c: Col,
        y: i32,
        fresh: &mut Vec<IVec3>,
        unloaded: &mut bool,
    ) -> u64 {
        let gb = IVec3::new(c.1, y >> 3, c.0);
        let ly = y & 7;
        let m = match self.cache.get(&gb) {
            Some(m) => *m,
            None => {
                fresh.push(gb);
                read_with(self.world, self.water, gb, self.reach)
            }
        };
        *unloaded |= m.unloaded;
        row(&m.open(), ly)
    }
}

/// The masks of global brick `gb` (an unloaded one reads solid).
pub(crate) fn read(world: &World, water: u8, gb: IVec3) -> Masks {
    read_with(world, water, gb, false)
}

/// Whether the bodies read level 0 chunk `c` as loaded: inside the level 0
/// window at least one chunk from its faces, and loaded
/// ([`crate::state::in_window`]).
pub(crate) fn body_loaded(world: &World, c: IVec3) -> bool {
    crate::state::in_window(world, c)
}

/// [`read`], the window's outer ring not loaded when `reach`
/// ([`Reader::bodies`]).
fn read_with(world: &World, water: u8, gb: IVec3, reach: bool) -> Masks {
    let mut m = Masks::default();
    let c = gb >> 3;
    if !(if reach {
        body_loaded(world, c)
    } else {
        loaded(world, c)
    }) {
        m.solid = [u64::MAX; 8];
        m.unloaded = true;
        return m;
    }
    masks_of(world, water, brick_ref(world, gb))
}

/// [`read_with`] of a loaded brick of kind `kind`.
fn masks_of(world: &World, water: u8, kind: BrickRefKind) -> Masks {
    let mut m = Masks::default();
    let voxels = match kind {
        BrickRefKind::Empty => return m,
        BrickRefKind::Uniform(id) if id == water => {
            m.water = [u64::MAX; 8];
            return m;
        }
        BrickRefKind::Uniform(id) if id == AIR => return m,
        BrickRefKind::Uniform(_) => {
            m.solid = [u64::MAX; 8];
            return m;
        }
        BrickRefKind::Pool(i) => &world.brick_data(i).voxels,
    };
    // A word of 64 voxels at a time, branch-free (the compiler packs the
    // compares; the bodies' reads spent most of their time here).
    for (z, row) in voxels.as_chunks::<64>().0.iter().enumerate() {
        let (mut w, mut a) = (0u64, 0u64);
        for (j, &id) in row.iter().enumerate() {
            w |= ((id == water) as u64) << j;
            a |= ((id == AIR) as u64) << j;
        }
        m.water[z] = w;
        m.solid[z] = !(w | a);
    }
    m
}

/// The runs of `e` along x (each byte of the word is a row of 8) that hold
/// a voxel of `m` (`m` within `e`), whole: a carry runs each up through its
/// run, and the reversed word runs it down (the floods grew a voxel a step,
/// up to 14 steps a visit, most of a lake's flood).
#[inline]
pub(crate) fn fill_x(m: u64, e: u64) -> u64 {
    #[inline]
    fn up(t: u64, e: u64) -> u64 {
        // Bit 7 of each row out of the carry's path: it stops there.
        let ep = e & NOT_X7;
        (((ep + (t & ep)) ^ ep) & e) | t
    }
    up(m, e) | up(m.reverse_bits(), e.reverse_bits()).reverse_bits()
}

/// Dilate a layer row by one voxel in x and z inside its brick column.
#[inline]
pub(crate) fn grow2(m: u64) -> u64 {
    m | ((m << 1) & NOT_X0) | ((m >> 1) & NOT_X7) | (m << 8) | (m >> 8)
}

/// The 2D flood of one layer from `seeds` over the voxels `eligible`
/// gives per brick column, at most `max` voxels. Returns the voxels
/// reached and whether it stopped at the limit.
pub(crate) fn flood2(
    seeds: &Layer,
    max: u64,
    eligible: &mut dyn FnMut(Col) -> u64,
) -> (Layer, bool) {
    let (l, over, _) = flood2_until(seeds, max, u64::MAX, &mut |c| (eligible(c), 0, 0));
    (l, over)
}

/// [`flood2`] that also stops, early and not at the limit, once it holds a
/// voxel of the `stop` mask `eligible` gives beside each column's eligible
/// voxels and at least `budget` voxels (the immersion's air flood stops at
/// a spill once it has grown past its body's budget, instead of covering
/// every open voxel of the layer). Columns are visited in the same FIFO
/// order, so what it finds is a prefix of what [`flood2`] finds. The third
/// mask `eligible` gives marks voxels to find first: the first visit (in
/// that order) that reaches one returns its column and the marked voxels it
/// reached (where a layer first spills), the same in a flood stopped early
/// as in a full one.
pub(crate) fn flood2_until(
    seeds: &Layer,
    max: u64,
    budget: u64,
    eligible: &mut dyn FnMut(Col) -> (u64, u64, u64),
) -> (Layer, bool, Option<(Col, u64)>) {
    // Per column: (eligible, stop, mark, reached), and the columns reached
    // in the order first reached (a lookup per visit, not a tree walk).
    let mut seen: KeyMap<Col, (u64, u64, u64, u64)> = KeyMap::default();
    let mut order: Vec<Col> = Vec::new();
    let mut first = None;
    let out = |seen: &KeyMap<Col, (u64, u64, u64, u64)>, order: &[Col]| -> Layer {
        order.iter().map(|c| (*c, seen[c].3)).collect()
    };
    let mut queue: VecDeque<(Col, u64)> = seeds.iter().map(|(k, m)| (*k, *m)).collect();
    let mut area = 0u64;
    let mut stopped = false;
    while let Some(((bz, bx), seed)) = queue.pop_front() {
        let slot = seen.entry((bz, bx)).or_insert_with(|| {
            let (e, stop, mark) = eligible((bz, bx));
            (e, stop, mark, 0)
        });
        let (e, stop, mark, have) = *slot;
        let mut m = seed & e & !have;
        if m == 0 {
            continue;
        }
        if e == u64::MAX && have == 0 {
            // A full row is one piece: any seed reaches all of it.
            m = u64::MAX;
        } else {
            let avail = e & !have;
            loop {
                m = fill_x(m, avail);
                let next = grow2(m) & avail;
                if next == m {
                    break;
                }
                m = next;
            }
        }
        slot.3 = have | m;
        if have == 0 {
            order.push((bz, bx));
        }
        if first.is_none() && m & mark != 0 {
            first = Some(((bz, bx), m & mark));
        }
        area += m.count_ones() as u64;
        if area > max {
            return (out(&seen, &order), true, first);
        }
        stopped |= m & stop != 0;
        if stopped && area >= budget {
            return (out(&seen, &order), false, first);
        }
        let east = (m & !NOT_X7) >> 7;
        if east != 0 {
            queue.push_back(((bz, bx + 1), east));
        }
        let west = (m & X0) << 7;
        if west != 0 {
            queue.push_back(((bz, bx - 1), west));
        }
        let north = (m >> 56) & 0xFF;
        if north != 0 {
            queue.push_back(((bz + 1, bx), north));
        }
        let south = m & 0xFF;
        if south != 0 {
            queue.push_back(((bz - 1, bx), south << 56));
        }
    }
    (out(&seen, &order), false, first)
}

/// Dilate a brick mask by one voxel in x, y and z inside the brick.
pub(crate) fn grow3(m: &[u64; 8]) -> [u64; 8] {
    let mut g = [0u64; 8];
    for z in 0..8 {
        let w = m[z];
        let mut r = w | ((w << 1) & NOT_X0) | ((w >> 1) & NOT_X7) | (w << 8) | (w >> 8);
        if z > 0 {
            r |= m[z - 1];
        }
        if z < 7 {
            r |= m[z + 1];
        }
        g[z] = r;
    }
    g
}

/// The 3D flood from `seeds` over the voxels `eligible` gives per brick
/// (6-connected), at most `max` voxels. Returns the voxels reached and
/// whether it stopped at the limit.
pub(crate) fn flood3(
    seeds: &Cells,
    max: u64,
    eligible: &mut dyn FnMut(IVec3) -> [u64; 8],
) -> (Cells, bool) {
    // Per brick: (eligible, reached), and the bricks reached in the order
    // first reached (as in `flood2_until`).
    Flood3::new(seeds)
        .run(max, u64::MAX, eligible)
        .expect("a flood with no read limit ends")
}

/// A [`flood3`] that can stop after a number of bricks and go on later (a
/// sea's first sight spread over ticks): its per-brick map, the bricks
/// waiting and the bricks reached in order.
#[derive(Default)]
pub(crate) struct Flood3 {
    seen: Seen,
    queue: VecDeque<(BKey, [u64; 8])>,
    order: Vec<(BKey, u32)>,
    total: u64,
    /// Per slot: listed in `order`, and the voxels [`Flood3::told`]
    /// handed on already (it reaches only what it had not).
    listed: Vec<bool>,
    told: Blocks<[u64; 8]>,
    /// The slots whose reached voxels grew since [`Flood3::take_fresh`].
    fresh: Vec<(BKey, u32)>,
    is_fresh: Vec<bool>,
    /// What it reached since [`Flood3::told`], built as it goes: the slots
    /// grown since it was last folded in go in at each stop for reads (a
    /// flood carried over ticks built its whole reach at its end, 35,
    /// 000-52, 000 bricks in 2-4 ms).
    folded: Cells,
    unfolded: Vec<(BKey, u32)>,
    is_unfolded: Vec<bool>,
    /// Its work so far ([`Flood3::work`]).
    work: FloodWork,
}

/// What a [`Flood3`] did (where a slow flood's time goes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FloodWork {
    /// Bricks taken from its queue.
    pub pops: u64,
    /// Of them, those that reached nothing new.
    pub idle: u64,
    /// Passes of the in-brick fill (a fill and a grow each).
    pub passes: u64,
    /// Time in its `eligible` calls (the world's reads and the caller's
    /// tests), nanoseconds.
    pub eligible_ns: u64,
    /// Time building what it reached, at each stop and its end,
    /// nanoseconds.
    pub out_ns: u64,
}

impl Flood3 {
    /// A flood from `seeds`, its buffers the largest kept ones ([`Kept`]; a
    /// sea's first sight grew a new map past 100, 000 bricks a doubling at
    /// a time, 5-7 ms ticks).
    pub(crate) fn new(seeds: &Cells) -> Self {
        let Kept {
            seen,
            mut queue,
            order,
            listed,
            told,
            fresh,
            is_fresh,
            unfolded,
            is_unfolded,
        } = Kept::take();
        queue.extend(seeds.iter().map(|(k, m)| (*k, *m)));
        Self {
            seen,
            queue,
            order,
            total: 0,
            listed,
            told,
            fresh,
            is_fresh,
            folded: Cells::new(),
            unfolded,
            is_unfolded,
            work: FloodWork::default(),
        }
    }

    /// Its work since it started.
    pub(crate) fn work(&self) -> FloodWork {
        self.work
    }

    /// Room in its brick map and its queue (grown: moved).
    pub(crate) fn room(&self) -> (usize, usize) {
        (self.seen.slot.capacity(), self.queue.capacity())
    }

    /// Bricks it has asked `eligible` about.
    pub(crate) fn bricks(&self) -> u64 {
        self.seen.slot.len() as u64
    }

    /// The bricks whose reached voxels grew since it was last asked.
    pub(crate) fn take_fresh(&mut self) -> Vec<BKey> {
        for &(_, i) in &self.fresh {
            self.is_fresh[i as usize] = false;
        }
        self.fresh.drain(..).map(|(k, _)| k).collect()
    }

    /// Brick `k`'s voxels reached since it was last [`Flood3::told`].
    pub(crate) fn reached_in(&self, k: BKey) -> [u64; 8] {
        let Some(i) = self.seen.slot.get(k) else {
            return [0; 8];
        };
        let have = self.seen.masks[i as usize].1;
        let told = self.told.get(i as usize).copied().unwrap_or([0; 8]);
        std::array::from_fn(|z| have[z] & !told[z])
    }

    /// Whether it has asked about brick `k`.
    pub(crate) fn has_brick(&self, k: BKey) -> bool {
        self.seen.slot.contains(k)
    }

    /// Flood on until it ends (the voxels reached and whether it stopped
    /// at `max`, as [`flood3`]) or has asked about `reads` more bricks
    /// (`None`: call again to go on).
    pub(crate) fn run(
        &mut self,
        max: u64,
        reads: u64,
        eligible: &mut dyn FnMut(IVec3) -> [u64; 8],
    ) -> Option<(Cells, bool)> {
        let limit = self.bricks().saturating_add(reads);
        while let Some((k, seed)) = self.queue.pop_front() {
            if self.seen.slot.len() as u64 >= limit && !self.seen.slot.contains(k) {
                // Out of reads for this call: the brick waits for the next.
                self.queue.push_front((k, seed));
                self.fold();
                return None;
            }
            self.work.pops += 1;
            let gb = unbkey(k);
            let (i, new) = self.seen.slot.slot(k);
            if new {
                let t = std::time::Instant::now();
                let e = eligible(gb);
                self.work.eligible_ns += t.elapsed().as_nanos() as u64;
                self.seen.masks.push((e, [0; 8]));
                self.listed.push(false);
                self.is_fresh.push(false);
                self.is_unfolded.push(false);
            }
            let slot = &mut self.seen.masks[i as usize];
            let (e, have) = *slot;
            let mut m = [0u64; 8];
            for z in 0..8 {
                m[z] = seed[z] & e[z] & !have[z];
            }
            if m == [0; 8] {
                self.work.idle += 1;
                continue;
            }
            if e == [u64::MAX; 8] && have == [0; 8] {
                // A full brick is one piece: any seed reaches all of it.
                m = [u64::MAX; 8];
            } else {
                let mut avail = [0u64; 8];
                for z in 0..8 {
                    avail[z] = e[z] & !have[z];
                }
                loop {
                    self.work.passes += 1;
                    for z in 0..8 {
                        m[z] = fill_x(m[z], avail[z]);
                    }
                    let g = grow3(&m);
                    let mut next = [0u64; 8];
                    for z in 0..8 {
                        next[z] = g[z] & avail[z];
                    }
                    if next == m {
                        break;
                    }
                    m = next;
                }
            }
            self.total += m.iter().map(|w| w.count_ones() as u64).sum::<u64>();
            for z in 0..8 {
                slot.1[z] = have[z] | m[z];
            }
            if !self.listed[i as usize] {
                self.listed[i as usize] = true;
                self.order.push((k, i));
            }
            if !self.is_fresh[i as usize] {
                self.is_fresh[i as usize] = true;
                self.fresh.push((k, i));
            }
            if !self.is_unfolded[i as usize] {
                self.is_unfolded[i as usize] = true;
                self.unfolded.push((k, i));
            }
            if self.total > max {
                return Some((self.out(), true));
            }
            // Faces into the six neighbours.
            let mut east = [0u64; 8];
            let mut west = [0u64; 8];
            let mut up = [0u64; 8];
            let mut down = [0u64; 8];
            for z in 0..8 {
                east[z] = (m[z] & !NOT_X7) >> 7;
                west[z] = (m[z] & X0) << 7;
                up[z] = m[z] >> 56;
                down[z] = (m[z] & 0xFF) << 56;
            }
            let mut north = [0u64; 8];
            north[0] = m[7];
            let mut south = [0u64; 8];
            south[7] = m[0];
            for (d, f) in [
                (IVec3::X, east),
                (IVec3::NEG_X, west),
                (IVec3::Y, up),
                (IVec3::NEG_Y, down),
                (IVec3::Z, north),
                (IVec3::NEG_Z, south),
            ] {
                if f != [0; 8] {
                    self.queue.push_back((bkey(gb + d), f));
                }
            }
        }
        Some((self.out(), false))
    }

    /// Brick `k`'s voxels `gone` are no water any more (a write after the
    /// flood read the brick): it neither holds nor reaches them.
    pub(crate) fn remove(&mut self, k: BKey, gone: &[u64; 8]) {
        if let Some(i) = self.seen.slot.get(k) {
            let mut no = [0; 8];
            let told = self.told.get_mut(i as usize).unwrap_or(&mut no);
            let (e, have) = &mut self.seen.masks[i as usize];
            for z in 0..8 {
                self.total -= (have[z] & gone[z] & !told[z]).count_ones() as u64;
                e[z] &= !gone[z];
                have[z] &= !gone[z];
                told[z] &= !gone[z];
            }
            if self.listed[i as usize] && !self.is_unfolded[i as usize] {
                self.is_unfolded[i as usize] = true;
                self.unfolded.push((k, i));
            }
        }
    }

    /// The voxels reached so far (since it was last [`Flood3::told`]), by
    /// brick in key order, handed over: [`Flood3::told`] or dropping it
    /// comes next, as after a [`Flood3::run`] that ends.
    pub(crate) fn reached(&mut self) -> Cells {
        self.out()
    }

    /// What it reached so far is handed on: from here on it finds only
    /// what it reaches next, and counts only that against its `max`.
    pub(crate) fn told(&mut self) {
        self.told.grow_to(self.seen.masks.len(), [0; 8]);
        for &(_, i) in &self.order {
            let i = i as usize;
            self.told[i] = self.seen.masks[i].1;
            self.listed[i] = false;
        }
        self.order.clear();
        self.total = 0;
        for &(_, i) in &self.unfolded {
            self.is_unfolded[i as usize] = false;
        }
        self.unfolded.clear();
        self.folded.clear();
    }

    /// The voxels reached, by brick in key order, handed over.
    fn out(&mut self) -> Cells {
        self.fold();
        std::mem::take(&mut self.folded)
    }

    /// The slots grown since the last fold into `folded`, its time in
    /// [`FloodWork::out_ns`].
    fn fold(&mut self) {
        let t = std::time::Instant::now();
        for &(k, i) in &self.unfolded {
            let i = i as usize;
            self.is_unfolded[i] = false;
            let have = self.seen.masks[i].1;
            let told = self.told.get(i).copied().unwrap_or([0; 8]);
            let m: [u64; 8] = std::array::from_fn(|z| have[z] & !told[z]);
            if m == [0; 8] {
                self.folded.remove(&k);
            } else {
                self.folded.insert(k, m);
            }
        }
        self.unfolded.clear();
        self.work.out_ns += t.elapsed().as_nanos() as u64;
    }
}

impl Drop for Flood3 {
    /// Its buffers, emptied, are kept for the next flood.
    fn drop(&mut self) {
        Kept {
            seen: std::mem::take(&mut self.seen),
            queue: std::mem::take(&mut self.queue),
            order: std::mem::take(&mut self.order),
            listed: std::mem::take(&mut self.listed),
            told: std::mem::take(&mut self.told),
            fresh: std::mem::take(&mut self.fresh),
            is_fresh: std::mem::take(&mut self.is_fresh),
            unfolded: std::mem::take(&mut self.unfolded),
            is_unfolded: std::mem::take(&mut self.is_unfolded),
        }
        .keep();
    }
}

/// The layers of `cells`: per y, its rows by brick column.
pub(crate) fn layers(cells: &Cells) -> BTreeMap<i32, Layer> {
    // A layer's rows come from one brick row, met in column order as the
    // bricks are walked in key order, so each layer is built from a sorted
    // list (a tree insert a row cost 5 ms for a lake).
    let (Some(lo), Some(hi)) = (
        cells.keys().map(|k| k.1).min(),
        cells.keys().map(|k| k.1).max(),
    ) else {
        return BTreeMap::new();
    };
    let mut rows: Vec<Vec<(Col, u64)>> = vec![Vec::new(); ((hi - lo + 1) * 8) as usize];
    for (k, m) in cells {
        for ly in 0..8 {
            let r = row(m, ly);
            if r != 0 {
                rows[((k.1 - lo) * 8 + ly) as usize].push(((k.0, k.2), r));
            }
        }
    }
    rows.into_iter()
        .enumerate()
        .filter(|(_, v)| !v.is_empty())
        .map(|(i, v)| (lo * 8 + i as i32, v.into_iter().collect()))
        .collect()
}

/// The voxel at bit `i` (`x + 8 z`) of brick column `c` in layer `y`.
#[inline]
pub(crate) fn voxel(c: Col, y: i32, i: u32) -> IVec3 {
    IVec3::new(c.1 * 8 + (i & 7) as i32, y, c.0 * 8 + (i >> 3) as i32)
}

/// Bricks past which [`halo`] runs on the pool.
const HALO_PAR_BRICKS: usize = 4096;

/// The voxels 6-adjacent to `cells` and not in it (cost: `cells`' bricks).
pub(crate) fn halo(cells: &Cells) -> Cells {
    if cells.len() >= HALO_PAR_BRICKS {
        return halo_par(cells);
    }
    halo_seq(cells)
}

/// [`halo`] on the pool: each brick's neighbours found by a walk of the
/// sorted keys a direction, a brick in `cells` gathering its halo from its
/// own voxels and its neighbours', the voxels beside it in bricks outside
/// `cells` put there and merged (a sea's 226, 000 bricks on one thread, 81
/// ms).
pub(super) fn halo_par(cells: &Cells) -> Cells {
    use rayon::prelude::*;
    const SIX: [IVec3; 6] = [
        IVec3::X,
        IVec3::NEG_X,
        IVec3::Y,
        IVec3::NEG_Y,
        IVec3::Z,
        IVec3::NEG_Z,
    ];
    const NONE: u32 = u32::MAX;
    let keys: Vec<BKey> = cells.keys().copied().collect();
    let masks: Vec<[u64; 8]> = cells.values().copied().collect();
    // A shift along one axis keeps the keys' order, so each direction's
    // neighbours are one merge of the keys with themselves.
    let near: Vec<Vec<u32>> = SIX
        .par_iter()
        .map(|d| {
            let mut j = 0;
            keys.iter()
                .map(|k| {
                    let t = bkey(unbkey(*k) + *d);
                    while j < keys.len() && keys[j] < t {
                        j += 1;
                    }
                    if j < keys.len() && keys[j] == t {
                        j as u32
                    } else {
                        NONE
                    }
                })
                .collect()
        })
        .collect();
    let at = |i: usize, d: usize| match near[d][i] {
        NONE => [0; 8],
        n => masks[n as usize],
    };
    let inside: Vec<(BKey, [u64; 8])> = (0..keys.len())
        .into_par_iter()
        .with_min_len(1024)
        .filter_map(|i| {
            let m = [
                masks[i],
                at(i, 0),
                at(i, 1),
                at(i, 2),
                at(i, 3),
                at(i, 4),
                at(i, 5),
            ];
            let g = super::dilate(&m);
            let h: [u64; 8] = std::array::from_fn(|z| g[z] & !masks[i][z]);
            (h != [0; 8]).then_some((keys[i], h))
        })
        .collect();
    let (near, keys, masks) = (&near, &keys, &masks);
    let mut outside: Vec<(BKey, [u64; 8])> = (0..keys.len())
        .into_par_iter()
        .with_min_len(1024)
        .flat_map_iter(|i| {
            (0..6)
                .filter(move |&d| near[d][i] == NONE)
                .filter_map(move |d| {
                    // In the brick beside, this brick is the neighbour the
                    // other way.
                    let mut m = [[0u64; 8]; 7];
                    m[1 + (d ^ 1)] = masks[i];
                    let h = super::dilate(&m);
                    (h != [0; 8]).then(|| (bkey(unbkey(keys[i]) + SIX[d]), h))
                })
        })
        .collect();
    outside.par_sort_unstable_by_key(|e| e.0);
    outside.dedup_by(|b, a| {
        if a.0 != b.0 {
            return false;
        }
        for z in 0..8 {
            a.1[z] |= b.1[z];
        }
        true
    });
    let mut out = Vec::with_capacity(inside.len() + outside.len());
    let (mut i, mut o) = (
        inside.into_iter().peekable(),
        outside.into_iter().peekable(),
    );
    loop {
        let next = match (i.peek(), o.peek()) {
            (Some(a), Some(b)) if a.0 < b.0 => i.next(),
            (Some(_), Some(_)) | (None, Some(_)) => o.next(),
            (Some(_), None) => i.next(),
            (None, None) => break,
        };
        out.extend(next);
    }
    out.into_iter().collect()
}

/// [`halo`] on one thread.
pub(super) fn halo_seq(cells: &Cells) -> Cells {
    // Per brick (halo bits, its own bits) through a hashed index, in the
    // order first met, sorted once (as `shape::side`).
    let mut at: KeyMap<BKey, usize> = KeyMap::default();
    let mut out: Vec<(BKey, [u64; 8], [u64; 8])> = Vec::with_capacity(cells.len() * 2);
    let mut put = |k: BKey, m: [u64; 8], own: Option<&[u64; 8]>| {
        if own.is_none() && m == [0; 8] {
            return;
        }
        let i = *at.entry(k).or_insert_with(|| {
            out.push((k, [0; 8], [0; 8]));
            out.len() - 1
        });
        for (h, w) in out[i].1.iter_mut().zip(m) {
            *h |= w;
        }
        if let Some(o) = own {
            out[i].2 = *o;
        }
    };
    for (&k, m) in cells {
        let gb = unbkey(k);
        if *m != [0; 8] {
            put(k, grow3(m), Some(m));
        }
        let mut east = [0u64; 8];
        let mut west = [0u64; 8];
        let mut up = [0u64; 8];
        let mut down = [0u64; 8];
        for z in 0..8 {
            east[z] = (m[z] & !NOT_X7) >> 7;
            west[z] = (m[z] & X0) << 7;
            up[z] = m[z] >> 56;
            down[z] = (m[z] & 0xFF) << 56;
        }
        let mut north = [0u64; 8];
        north[0] = m[7];
        let mut south = [0u64; 8];
        south[7] = m[0];
        put(bkey(gb + IVec3::X), east, None);
        put(bkey(gb + IVec3::NEG_X), west, None);
        put(bkey(gb + IVec3::Y), up, None);
        put(bkey(gb + IVec3::NEG_Y), down, None);
        put(bkey(gb + IVec3::Z), north, None);
        put(bkey(gb + IVec3::NEG_Z), south, None);
    }
    out.retain_mut(|e| {
        for z in 0..8 {
            e.1[z] &= !e.2[z];
        }
        e.1 != [0; 8]
    });
    out.sort_unstable_by_key(|e| e.0);
    out.into_iter().map(|e| (e.0, e.1)).collect()
}
