//! A list kept in fixed blocks, and bricks' slots kept by chunk: both grow
//! without moving what they hold (a sea's flood growing its per-brick masks
//! past 131, 072 and 262, 144 bricks copied 16 and 32 MB into new blocks,
//! 4-7 ms ticks; its brick-to-slot map rehashed 229, 376 bricks in 3.8 ms).

use std::ops::{Index, IndexMut};

use super::flood::BKey;
use crate::keymap::KeyMap;

/// Items a block holds.
const BLOCK: usize = 4096;

/// A list of `T` in blocks of [`BLOCK`]; cleared, it keeps its blocks.
#[derive(Debug, Clone)]
pub(super) struct Blocks<T> {
    blocks: Vec<Vec<T>>,
    len: usize,
}

impl<T> Default for Blocks<T> {
    fn default() -> Self {
        Self {
            blocks: Vec::new(),
            len: 0,
        }
    }
}

impl<T: Copy> Blocks<T> {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// Items it has room for without a new block.
    pub(super) fn capacity(&self) -> usize {
        self.blocks.len() * BLOCK
    }

    pub(super) fn push(&mut self, v: T) {
        let b = self.len / BLOCK;
        if b == self.blocks.len() {
            self.blocks.push(Vec::with_capacity(BLOCK));
        }
        self.blocks[b].push(v);
        self.len += 1;
    }

    pub(super) fn get(&self, i: usize) -> Option<&T> {
        (i < self.len).then(|| &self.blocks[i / BLOCK][i % BLOCK])
    }

    pub(super) fn get_mut(&mut self, i: usize) -> Option<&mut T> {
        (i < self.len).then(|| &mut self.blocks[i / BLOCK][i % BLOCK])
    }

    /// Grow to `n` items of `v` (never shrinks).
    pub(super) fn grow_to(&mut self, n: usize, v: T) {
        while self.len < n {
            self.push(v);
        }
    }

    pub(super) fn clear(&mut self) {
        for b in &mut self.blocks {
            b.clear();
        }
        self.len = 0;
    }
}

impl<T> Index<usize> for Blocks<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        assert!(i < self.len, "a block list's index past its end");
        &self.blocks[i / BLOCK][i % BLOCK]
    }
}

impl<T> IndexMut<usize> for Blocks<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        assert!(i < self.len, "a block list's index past its end");
        &mut self.blocks[i / BLOCK][i % BLOCK]
    }
}

/// A chunk's bricks.
const PAGE: usize = 512;

/// No slot.
const NONE: u32 = u32::MAX;

/// Bricks' slots, numbered in the order the bricks came: a page of
/// [`PAGE`] a chunk, found by the chunk's key, so only the chunks' map
/// grows (1,938 chunks for a sea's 372,518 bricks) and a brick's slot
/// never moves. Cleared, it keeps its pages.
#[derive(Default)]
pub(super) struct Slots {
    chunks: KeyMap<BKey, u32>,
    #[allow(clippy::vec_box)] // growing moves pointers, not pages
    pages: Vec<Box<[u32; PAGE]>>,
    /// Pages handed to chunks.
    used: usize,
    len: usize,
}

/// Brick `k`'s chunk and its index in the chunk's page (`x + y*8 + z*64`).
#[inline]
fn split(k: BKey) -> (BKey, usize) {
    (
        (k.0 >> 3, k.1 >> 3, k.2 >> 3),
        (k.2 & 7) as usize | ((k.1 & 7) as usize) << 3 | ((k.0 & 7) as usize) << 6,
    )
}

impl Slots {
    /// Bricks it holds.
    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// Chunks its map has room for without growing.
    pub(super) fn capacity(&self) -> usize {
        self.chunks.capacity()
    }

    /// Bytes its room takes.
    pub(super) fn bytes(&self) -> usize {
        self.chunks.capacity() * (size_of::<(BKey, u32)>() + 1) + self.pages.len() * PAGE * 4
    }

    pub(super) fn get(&self, k: BKey) -> Option<u32> {
        let (c, i) = split(k);
        let p = *self.chunks.get(&c)?;
        let s = self.pages[p as usize][i];
        (s != NONE).then_some(s)
    }

    pub(super) fn contains(&self, k: BKey) -> bool {
        self.get(k).is_some()
    }

    /// Brick `k`'s slot, and whether it is new (the next number).
    pub(super) fn slot(&mut self, k: BKey) -> (u32, bool) {
        let (c, i) = split(k);
        let p = match self.chunks.get(&c) {
            Some(&p) => p as usize,
            None => {
                if self.used == self.pages.len() {
                    self.pages.push(Box::new([NONE; PAGE]));
                } else {
                    self.pages[self.used].fill(NONE);
                }
                self.chunks.insert(c, self.used as u32);
                self.used += 1;
                self.used - 1
            }
        };
        let s = &mut self.pages[p][i];
        if *s != NONE {
            return (*s, false);
        }
        *s = self.len as u32;
        self.len += 1;
        (*s, true)
    }

    pub(super) fn clear(&mut self) {
        self.chunks.clear();
        self.used = 0;
        self.len = 0;
    }
}

#[cfg(test)]
#[test]
fn a_block_list_grows_without_moving_and_keeps_its_blocks() {
    let mut b = Blocks::default();
    for i in 0..(2 * BLOCK + 5) {
        b.push(i);
    }
    let first = &b[0] as *const usize;
    for i in 0..BLOCK {
        b.push(i);
    }
    assert_eq!(&b[0] as *const usize, first, "not moved");
    assert_eq!(b.len(), 3 * BLOCK + 5);
    assert_eq!(b[2 * BLOCK + 4], 2 * BLOCK + 4);
    assert_eq!(b.get(3 * BLOCK + 5), None);
    b[7] = 70;
    assert_eq!(b.get(7), Some(&70));
    let room = b.capacity();
    b.clear();
    assert_eq!(
        (b.len(), b.capacity()),
        (0, room),
        "cleared, its blocks kept"
    );
    b.grow_to(3, 9);
    assert_eq!((b[0], b[2], b.len()), (9, 9, 3));
}

#[cfg(test)]
#[test]
fn slots_number_bricks_in_order_and_keep_their_pages() {
    let mut s = Slots::default();
    let keys = [
        (0, 0, 0),
        (0, 0, 1),
        (-1, 7, -9),
        (8, 0, 0),
        (0, 0, 0),
        (-1, 7, -9),
    ];
    let got: Vec<_> = keys.iter().map(|&k| s.slot(k)).collect();
    assert_eq!(
        got,
        [
            (0, true),
            (1, true),
            (2, true),
            (3, true),
            (0, false),
            (2, false)
        ]
    );
    assert_eq!(
        (s.len(), s.get((-1, 7, -9)), s.get((0, 1, 0))),
        (4, Some(2), None)
    );
    let pages = s.pages.len();
    s.clear();
    assert_eq!((s.len(), s.get((0, 0, 1)), s.pages.len()), (0, None, pages));
    assert_eq!(s.slot((0, 0, 1)), (0, true), "a reused page starts empty");
    assert!(!s.contains((0, 0, 0)));
}
