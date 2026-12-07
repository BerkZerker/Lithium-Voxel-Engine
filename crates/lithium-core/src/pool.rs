//! Pools with a free list and a hard capacity (§4.5). Pool indices are
//! GPU buffer indices: the mirror never remaps them, and grows its
//! buffers as the pool's high-water mark rises.

mod free_set;

use bytemuck::{Pod, Zeroable};
use thiserror::Error;

use crate::brick::{Brick, BrickMaterials};
use free_set::FreeSet;

/// A pool ran out of capacity. Callers back off and retry later; this is
/// never a panic.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
#[error("pool full ({capacity} entries in use)")]
pub struct PoolFull {
    /// Capacity of the pool that was full.
    pub capacity: u32,
}

/// A growable array of `T` with a free list and a hard capacity.
///
/// Storage for `capacity` entries is reserved up front (address space
/// only: pages are committed as entries are first written), so `alloc`
/// never reallocates. Growing a 300 MB `Vec` by doubling copied it on the
/// streaming thread and stalled frames for up to 125 ms (measured). Freed
/// slots are reused before the array grows, so `len()` (the high-water
/// mark) is what a GPU mirror must size its buffer to; the lowest free
/// index is reused first. The capacity is a ceiling, not a size: a pool
/// uses only the memory of its high-water mark. [`Pool::commit`] commits
/// the reserved pages ahead of use.
#[derive(Clone)]
pub struct Pool<T: Pod + Zeroable> {
    items: Vec<T>,
    /// Free indices below `items.len()`, lowest first: allocations
    /// cluster at low indices, so what one frame allocates tends to be
    /// contiguous and the GPU mirror uploads it in a few long runs (with a
    /// LIFO list, eviction churn scattered new bricks across the pool).
    /// A slot below the high-water mark is live iff it is not in here.
    free: FreeSet,
    capacity: u32,
    used: u32,
}

impl<T: Pod + Zeroable> std::fmt::Debug for Pool<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pool")
            .field("used", &self.used)
            .field("len", &self.items.len())
            .field("capacity", &self.capacity)
            .finish()
    }
}

impl<T: Pod + Zeroable> Pool<T> {
    /// An empty pool that will hold at most `capacity` entries.
    pub fn new(capacity: u32) -> Self {
        Self {
            items: Vec::with_capacity(capacity as usize),
            free: FreeSet::with_capacity(capacity),
            capacity,
            used: 0,
        }
    }

    /// Allocate a zeroed entry and return its index.
    pub fn alloc(&mut self) -> Result<u32, PoolFull> {
        self.alloc_with(T::zeroed())
    }

    /// Allocate an entry initialised to `value` and return its index.
    pub fn alloc_with(&mut self, value: T) -> Result<u32, PoolFull> {
        if let Some(i) = self.free.pop_lowest() {
            self.items[i as usize] = value;
            self.used += 1;
            return Ok(i);
        }
        let i = self.items.len() as u32;
        if i >= self.capacity {
            return Err(PoolFull {
                capacity: self.capacity,
            });
        }
        self.items.push(value);
        self.used += 1;
        Ok(i)
    }

    /// Whether `n` more entries can be allocated. An insert that needs
    /// several entries checks first, so it never allocates part of them.
    pub fn has_room(&self, n: usize) -> bool {
        self.capacity as usize - self.used as usize >= n
    }

    /// Commit the reserved memory of every entry never written yet, so
    /// allocations do not take the page faults (on the frame thread they
    /// cost 0.2 µs a brick, most of a mixed insert). Touches each of
    /// those pages once, on the work pool; the contents and `len()` are
    /// unchanged.
    pub fn commit(&mut self)
    where
        T: Send,
    {
        commit_spare(&mut self.items, T::zeroed(), self.capacity);
    }

    /// Return entry `index` to the free list. Freeing a dead or out of range
    /// index is a programmer error (debug assert) and is ignored in release.
    pub fn free(&mut self, index: u32) {
        let live = self.is_live(index);
        debug_assert!(live, "pool invariant: double free or bad index {index}");
        if live {
            self.used -= 1;
            self.free.insert(index);
        }
    }

    /// Every entry by index, dead ones included: for a reader that
    /// borrows the pool's entries by index instead of copying them.
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Entry `index`. Indices come from `alloc`; an invalid index is a
    /// programmer error and panics.
    #[inline]
    pub fn get(&self, index: u32) -> &T {
        &self.items[index as usize]
    }

    /// Mutable entry `index`. Same contract as [`Pool::get`].
    #[inline]
    pub fn get_mut(&mut self, index: u32) -> &mut T {
        &mut self.items[index as usize]
    }

    /// Whether `index` is currently allocated.
    pub fn is_live(&self, index: u32) -> bool {
        (index as usize) < self.items.len() && !self.free.contains(index)
    }

    /// High-water mark: number of slots ever created (live or free).
    pub fn len(&self) -> u32 {
        self.items.len() as u32
    }

    /// True if no slot was ever created.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Maximum number of live entries.
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Number of live entries.
    pub fn used(&self) -> u32 {
        self.used
    }

    /// All slots up to the high-water mark, for bulk GPU upload. Free slots
    /// hold stale data that nothing references.
    pub fn as_slice(&self) -> &[T] {
        &self.items
    }

    /// Bytes of live entries.
    pub fn used_bytes(&self) -> u64 {
        self.used as u64 * size_of::<T>() as u64
    }
}

/// The brick pool: a [`Pool`] of bricks with each slot's
/// [`BrickMaterials`] beside it. Reads go through `Deref`; every write
/// goes through this type, so a summary is never stale: a brick written
/// without one (an edit, the simulation) is [`BrickMaterials::UNKNOWN`]
/// and its readers scan its voxels.
#[derive(Clone)]
pub struct BrickPool {
    pool: Pool<Brick>,
    materials: Vec<BrickMaterials>,
}

impl std::fmt::Debug for BrickPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.pool.fmt(f)
    }
}

impl std::ops::Deref for BrickPool {
    type Target = Pool<Brick>;
    fn deref(&self) -> &Pool<Brick> {
        &self.pool
    }
}

impl BrickPool {
    /// An empty pool that will hold at most `capacity` bricks.
    pub fn new(capacity: u32) -> Self {
        Self {
            pool: Pool::new(capacity),
            materials: Vec::with_capacity(capacity as usize),
        }
    }

    /// Allocate a brick of `value` whose materials are `materials`.
    pub fn alloc_with_materials(
        &mut self,
        value: Brick,
        materials: BrickMaterials,
    ) -> Result<u32, PoolFull> {
        let i = self.pool.alloc_with(value)?;
        if i as usize == self.materials.len() {
            self.materials.push(materials);
        } else {
            self.materials[i as usize] = materials;
        }
        Ok(i)
    }

    /// Allocate a brick of `value` (materials unknown).
    pub fn alloc_with(&mut self, value: Brick) -> Result<u32, PoolFull> {
        self.alloc_with_materials(value, BrickMaterials::UNKNOWN)
    }

    /// Allocate an empty brick.
    pub fn alloc(&mut self) -> Result<u32, PoolFull> {
        self.alloc_with_materials(Brick::EMPTY, BrickMaterials::of(&Brick::EMPTY.voxels))
    }

    /// Commit the reserved memory of every brick and its materials
    /// ([`Pool::commit`]).
    pub fn commit(&mut self) {
        self.pool.commit();
        commit_spare(
            &mut self.materials,
            BrickMaterials::UNKNOWN,
            self.pool.capacity(),
        );
    }

    /// Return brick `index` to the free list ([`Pool::free`]).
    pub fn free(&mut self, index: u32) {
        self.pool.free(index);
    }

    /// Set brick `index`'s materials: `materials` must be
    /// [`BrickMaterials::of`] its voxels as they are.
    pub fn set_materials(&mut self, index: u32, materials: BrickMaterials) {
        debug_assert_eq!(materials, BrickMaterials::of(&self.pool.get(index).voxels));
        self.materials[index as usize] = materials;
    }

    /// Mutable brick `index`; its materials become unknown.
    pub fn get_mut(&mut self, index: u32) -> &mut Brick {
        self.materials[index as usize] = BrickMaterials::UNKNOWN;
        self.pool.get_mut(index)
    }

    /// Every slot's materials up to the high-water mark, parallel to
    /// [`Pool::as_slice`].
    pub fn materials(&self) -> &[BrickMaterials] {
        &self.materials
    }

    /// Whether brick `index` holds a voxel of material `m`: from its
    /// materials when known (a few ids), its voxels otherwise.
    pub fn holds(&self, index: u32, m: u8) -> bool {
        match self.materials[index as usize].ids() {
            Some(ids) if m != 0 => ids.contains(&m),
            _ => self.pool.get(index).voxels.contains(&m),
        }
    }
}

/// Write every element of `v`'s spare capacity below index `upto` once
/// (with `fill`, which nothing reads: the elements stay unused), so the OS
/// commits those pages now. Split over the engine's work pool (a
/// [`crate::work::Priority::Background`] job the caller, loading, waits
/// for): a million bricks (576 MB) take tens of milliseconds.
fn commit_spare<T: Copy + Send>(v: &mut Vec<T>, fill: T, upto: u32) {
    use rayon::prelude::*;
    let len = v.len();
    let spare = v.spare_capacity_mut();
    let n = spare.len().min((upto as usize).saturating_sub(len));
    let spare = &mut spare[..n];
    if spare.is_empty() {
        return;
    }
    crate::work::engine().install(crate::work::Priority::Background, move || {
        // 1 MiB-ish pieces, so every worker takes some.
        let per = ((1 << 20) / size_of::<T>().max(1)).max(1);
        spare.par_chunks_mut(per).for_each_with(fill, |fill, part| {
            for e in part {
                e.write(*fill);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brick_writes_keep_the_materials_honest() {
        let mut p = BrickPool::new(4);
        let known = BrickMaterials::of(&Brick::filled(3).voxels);
        let a = p.alloc_with_materials(Brick::filled(3), known).unwrap();
        let b = p.alloc_with(Brick::filled(4)).unwrap();
        assert_eq!(p.materials(), &[known, BrickMaterials::UNKNOWN]);
        p.get_mut(a).set(0, 0, 0, 0);
        assert_eq!(p.materials()[a as usize], BrickMaterials::UNKNOWN);
        p.free(b);
        assert_eq!(p.alloc_with_materials(Brick::filled(3), known), Ok(b));
        assert_eq!(p.materials()[b as usize], known);
    }

    /// `holds` agrees with a scan of the voxels, for bricks of few and
    /// many materials, with and without their materials, and after edits.
    #[test]
    fn holds_matches_a_voxel_scan() {
        let mut rng = crate::testutil::Rng(0x401D5);
        let mut p = BrickPool::new(400);
        for case in 0..400 {
            // 1 to 12 distinct materials (past BrickMaterials::MAX the
            // summary is unknown), sparse or dense, ids up to 255.
            let kinds: Vec<u8> = (0..1 + rng.below(12))
                .map(|_| rng.below(256) as u8)
                .collect();
            let mut b = Brick::default();
            for v in b.voxels.iter_mut() {
                if rng.below(4) != 0 {
                    *v = kinds[rng.below(kinds.len() as u32) as usize];
                }
            }
            b.rebuild_occupancy();
            let i = match case % 3 {
                0 => p.alloc_with(b),
                _ => p.alloc_with_materials(b, BrickMaterials::of(&b.voxels)),
            }
            .unwrap();
            if case % 5 == 0 {
                p.get_mut(i).voxels[rng.below(512) as usize] = rng.below(256) as u8;
            }
            for m in 0..=255u8 {
                assert_eq!(
                    p.holds(i, m),
                    p.get(i).voxels.contains(&m),
                    "case {case}, material {m}"
                );
            }
        }
    }

    #[test]
    fn committing_the_reserve_changes_nothing_visible() {
        let mut p = BrickPool::new(100);
        let known = BrickMaterials::of(&Brick::filled(3).voxels);
        let a = p.alloc_with_materials(Brick::filled(3), known).unwrap();
        let b = p.alloc_with(Brick::filled(4)).unwrap();
        p.free(a);
        p.commit();
        p.commit();
        assert_eq!((p.len(), p.used()), (2, 1));
        assert!(!p.is_live(a) && p.is_live(b) && !p.is_live(2));
        assert_eq!(*p.get(b), Brick::filled(4));
        assert_eq!(p.materials(), &[known, BrickMaterials::UNKNOWN]);
        assert_eq!(p.alloc_with(Brick::filled(5)), Ok(a));
        assert_eq!(p.alloc_with(Brick::filled(6)), Ok(2));
        assert_eq!(*p.get(2), Brick::filled(6));
        assert!(p.has_room(97) && !p.has_room(98));
    }

    #[test]
    fn alloc_free_reuse() {
        let mut p: Pool<u32> = Pool::new(3);
        let a = p.alloc_with(1).unwrap();
        let b = p.alloc_with(2).unwrap();
        let c = p.alloc_with(3).unwrap();
        assert_eq!((a, b, c), (0, 1, 2));
        assert_eq!(p.alloc(), Err(PoolFull { capacity: 3 }));
        p.free(b);
        assert_eq!(p.used(), 2);
        assert!(!p.is_live(b));
        let d = p.alloc_with(9).unwrap();
        assert_eq!(d, b, "freed slot is reused");
        assert_eq!(*p.get(d), 9);
        assert_eq!(p.len(), 3);
        assert_eq!(p.used(), 3);
        assert!(!p.is_live(7));
        p.free(c);
        p.free(a);
        assert_eq!(p.alloc().unwrap(), a, "lowest free index first");
        assert_eq!(p.used(), 2);
    }
}
