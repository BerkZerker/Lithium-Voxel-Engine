//! A frame's changed bricks and their neighbours as flat bitmaps over each
//! level's box of them, with a bit per chunk holding one: the light store
//! removes each marked chunk's pages as one range of its trees, testing a
//! page's brick with an index and a bit, where a brick's 27 lookups
//! descended both trees. Boxes past [`MAX_BITS`] bricks (changes far apart)
//! are not mapped; the caller then takes the exact per-brick path.

use glam::IVec3;

/// Most bricks a level's box may hold (512 KiB of bits).
pub(super) const MAX_BITS: usize = 1 << 22;

/// Bricks per chunk edge (`PageKey::of_brick`).
const CHUNK: i32 = 8;

#[derive(Debug, Default)]
struct LevelBits {
    /// The box's lowest brick and its size, in bricks (0: no brick).
    lo: IVec3,
    dims: IVec3,
    words: Vec<u64>,
    /// The box's lowest chunk and its size, in chunks, and a bit per
    /// chunk holding a marked brick.
    chunk_lo: IVec3,
    chunk_dims: IVec3,
    chunks: Vec<u64>,
}

impl LevelBits {
    fn index(&self, b: IVec3) -> Option<usize> {
        let w = b - self.lo;
        if w.cmplt(IVec3::ZERO).any() || w.cmpge(self.dims).any() {
            return None;
        }
        Some((w.x + self.dims.x * (w.y + self.dims.y * w.z)) as usize)
    }
}

/// See the module docs.
#[derive(Debug, Default)]
pub(super) struct BrickBits {
    levels: Vec<LevelBits>,
}

fn bit(words: &[u64], i: usize) -> bool {
    words[i >> 6] & (1 << (i & 63)) != 0
}

impl BrickBits {
    /// Empty bitmaps over the box of `bricks` grown by `margin` on each
    /// level; false (nothing mapped) when a box holds more than
    /// [`MAX_BITS`] bricks.
    pub(super) fn reset<'a>(
        &mut self,
        bricks: impl Iterator<Item = &'a (u8, IVec3)> + Clone,
        margin: i32,
    ) -> bool {
        for l in &mut self.levels {
            l.dims = IVec3::ZERO;
            l.chunk_dims = IVec3::ZERO;
        }
        let mut boxes: Vec<Option<(IVec3, IVec3)>> = Vec::new();
        for &(level, b) in bricks.clone() {
            let k = level as usize;
            if boxes.len() <= k {
                boxes.resize(k + 1, None);
            }
            boxes[k] = Some(match boxes[k] {
                Some((lo, hi)) => (lo.min(b), hi.max(b)),
                None => (b, b),
            });
        }
        if self.levels.len() < boxes.len() {
            self.levels.resize_with(boxes.len(), LevelBits::default);
        }
        for (l, b) in self.levels.iter_mut().zip(&boxes) {
            let Some((lo, hi)) = *b else {
                continue;
            };
            let (lo, hi) = (lo - margin, hi + margin);
            let dims = hi - lo + 1;
            let n = dims.as_i64vec3().element_product();
            if n > MAX_BITS as i64 {
                return false;
            }
            l.lo = lo;
            l.dims = dims;
            l.words.clear();
            l.words.resize((n as usize).div_ceil(64), 0);
            l.chunk_lo = lo.div_euclid(IVec3::splat(CHUNK));
            l.chunk_dims = hi.div_euclid(IVec3::splat(CHUNK)) - l.chunk_lo + 1;
            l.chunks.clear();
            let c = l.chunk_dims.as_i64vec3().element_product() as usize;
            l.chunks.resize(c.div_ceil(64), 0);
        }
        true
    }

    /// Mark `b` at `level` (inside the box `reset` made); true when it
    /// was not marked yet.
    pub(super) fn insert(&mut self, level: u8, b: IVec3) -> bool {
        let l = &mut self.levels[level as usize];
        let i = l.index(b).expect("a brick inside the box reset made");
        let (w, m) = (i >> 6, 1u64 << (i & 63));
        if l.words[w] & m != 0 {
            return false;
        }
        l.words[w] |= m;
        let c = b.div_euclid(IVec3::splat(CHUNK)) - l.chunk_lo;
        let ci = (c.x + l.chunk_dims.x * (c.y + l.chunk_dims.y * c.z)) as usize;
        l.chunks[ci >> 6] |= 1 << (ci & 63);
        true
    }

    /// Whether `b` at `level` is marked.
    pub(super) fn contains(&self, level: u8, b: IVec3) -> bool {
        self.levels
            .get(level as usize)
            .and_then(|l| l.index(b).map(|i| bit(&l.words, i)))
            .unwrap_or(false)
    }

    /// The chunks holding a marked brick: level and chunk, in level then
    /// z, y, x order.
    pub(super) fn chunks(&self) -> impl Iterator<Item = (u8, IVec3)> + '_ {
        self.levels.iter().enumerate().flat_map(|(k, l)| {
            let d = l.chunk_dims;
            let n = d.as_i64vec3().element_product().max(0) as usize;
            (0..n).filter(|&i| bit(&l.chunks, i)).map(move |i| {
                let i = i as i32;
                let c = IVec3::new(i % d.x, i / d.x % d.y, i / (d.x * d.y));
                (k as u8, l.chunk_lo + c)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_test_and_list_their_chunks() {
        let mut bits = BrickBits::default();
        let bricks = [
            (0, IVec3::new(-1, 0, 7)),
            (0, IVec3::new(9, 2, 7)),
            (2, IVec3::ZERO),
        ];
        assert!(bits.reset(bricks.iter(), 1));
        assert!(bits.insert(0, IVec3::new(-1, 0, 7)));
        assert!(!bits.insert(0, IVec3::new(-1, 0, 7)));
        assert!(bits.insert(0, IVec3::new(10, 3, 8)));
        assert!(bits.insert(2, IVec3::new(-1, -1, -1)));
        assert!(bits.contains(0, IVec3::new(10, 3, 8)));
        assert!(!bits.contains(0, IVec3::new(9, 2, 7)));
        assert!(!bits.contains(1, IVec3::ZERO));
        assert!(!bits.contains(0, IVec3::new(100, 0, 0)));
        let chunks: Vec<_> = bits.chunks().collect();
        assert_eq!(
            chunks,
            [
                (0, IVec3::new(-1, 0, 0)),
                (0, IVec3::new(1, 0, 1)),
                (2, IVec3::new(-1, -1, -1)),
            ]
        );
        // A new reset forgets the marks.
        assert!(bits.reset(bricks.iter(), 1));
        assert!(!bits.contains(0, IVec3::new(10, 3, 8)));
        assert_eq!(bits.chunks().count(), 0);
        // Too big a box.
        let far = [(0, IVec3::ZERO), (0, IVec3::splat(200))];
        assert!(!bits.reset(far.iter(), 1));
    }
}
