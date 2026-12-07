//! Baked light kept in RAM for streaming chunks in and out without
//! re-baking or leaking memory. A page the resolve frees because its chunk
//! left the window (or under pool pressure; never because its brick
//! changed) is copied to a park slot on the GPU, read back a fixed
//! [`PARK_LAG`] frames later and kept here, keyed by level, chunk and
//! brick, within a byte budget (oldest out first). When a chunk comes back
//! into its level's window its parked pages go to a restore table on the
//! GPU; the page's next build copies the entries back when its exposure is
//! unchanged (`lpage_seed`). Light is presentation: none of this is world
//! state, saved in the world, hashed or recorded; it follows the pattern
//! of the world's attribute layers (coordinate-keyed pages) without being
//! one.
//!
//! WGSL twin: `light_park.wgsl`.

use std::collections::{BTreeMap, VecDeque};

use glam::IVec3;

/// Vec4s of the GPU park slot a frame (4 MiB; records past it are not
/// parked that frame).
pub const PARK_VEC4: u32 = 1 << 18;
/// Header words kept per page from `H_MASKS`: the six face masks (96
/// words) and the first 16 prefix words: equal words give the same entry
/// order.
pub const MASK_WORDS: u32 = 112;
/// [`MASK_WORDS`] in vec4s.
pub const MASK_VEC4: u32 = MASK_WORDS / 4;
/// Vec4s of a parked record before its entries: the key, then the masks.
pub const RECORD_HEAD_VEC4: u32 = 1 + MASK_VEC4;
/// Slots of the GPU restore table (two vec4s each; a power of two).
pub const RESTORE_SLOTS: u32 = 1 << 16;
/// Most slots a restore lookup or insert probes.
pub const RESTORE_PROBE: u32 = 32;
/// Vec4s of the GPU restore arena (64 MiB): the masks and entries of the
/// records in the table, a ring.
pub const ARENA_VEC4: u32 = 1 << 22;
/// Frames between a park and its readback: the CPU reads frame `f`'s slot
/// at frame `f + PARK_LAG`, waiting if it is not mapped yet, so what is
/// restored never depends on timing. Four, not three: with three the map
/// often landed in the frame before the readback, too late for the worker
/// that builds the slot's pages, and the main thread waited for it.
pub const PARK_LAG: usize = 4;
/// Frames between park frames while no level window moves (pages pool
/// pressure frees wait for one).
pub const PARK_EVERY: usize = 16;
/// Most arena vec4s uploaded a frame (2 MiB; the rest wait).
pub const UPLOAD_VEC4_PER_FRAME: u32 = 1 << 17;
/// Restore table key word: a slot in use.
pub const KEY_VALID: u32 = 1 << 31;
/// Restore table key word: a removed record (probing continues).
pub const KEY_TOMB: u32 = 1;
/// Samples a light entry needs to be worth parking (a reader uses it
/// from there, `CACHE_CONVERGED`).
pub const PARK_MIN_SAMPLES: u32 = 8;
/// Bytes a record costs beyond its masks and entries (map and queue).
const RECORD_OVERHEAD: u64 = 96;

/// A light page's place: level, chunk (absolute, at that level) and
/// brick index in the chunk (`x + y*8 + z*64`). Ordered by level, then
/// chunk, so a chunk's bricks are one range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageKey {
    /// Level index.
    pub level: u8,
    /// Chunk coordinate as (z, y, x).
    pub chunk_zyx: [i32; 3],
    /// Brick index in the chunk.
    pub brick: u16,
}

impl PageKey {
    /// The key of `brick` in `chunk` at `level`.
    pub fn new(level: u8, chunk: IVec3, brick: u16) -> Self {
        Self {
            level,
            chunk_zyx: [chunk.z, chunk.y, chunk.x],
            brick,
        }
    }

    /// The key of global brick `gb` (brick coordinates at `level`).
    pub fn of_brick(level: u8, gb: IVec3) -> Self {
        let chunk = gb.div_euclid(IVec3::splat(8));
        let b = gb - chunk * 8;
        Self::new(level, chunk, (b.x + b.y * 8 + b.z * 64) as u16)
    }

    /// The chunk coordinate.
    pub fn chunk(&self) -> IVec3 {
        IVec3::new(self.chunk_zyx[2], self.chunk_zyx[1], self.chunk_zyx[0])
    }

    /// The restore table's key word (WGSL twin: `lpark_key_word`).
    pub fn key_word(&self) -> u32 {
        KEY_VALID | self.level as u32 | ((self.brick as u32) << 4)
    }

    /// The restore table slot probing starts at (WGSL twin:
    /// `lpark_slot`).
    pub fn slot(&self) -> u32 {
        use crate::passes::cache::pcg_hash as h;
        let c = self.chunk().as_uvec3();
        h(self.key_word() ^ h(c.x ^ h(c.y ^ h(c.z)))) & (RESTORE_SLOTS - 1)
    }
}

/// The world as a record saw it: the counts of frames with world edits
/// and with emitter changes. A restore compares them with the present to
/// reopen what may be stale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// Frames with changed bricks so far.
    pub edits: u32,
    /// Frames whose emitter list changed through changed bricks so far.
    pub emits: u32,
}

/// One parked page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parked {
    /// Header words from `H_MASKS` ([`MASK_WORDS`]).
    pub masks: Box<[u32]>,
    /// The entries, in page order.
    pub entries: Box<[[u32; 4]]>,
    /// When it was parked.
    pub stamp: Stamp,
    /// Insertion order (oldest out first).
    age: u64,
}

impl Parked {
    fn bytes(&self) -> u64 {
        self.masks.len() as u64 * 4 + self.entries.len() as u64 * 16 + RECORD_OVERHEAD
    }

    /// A page of `masks` and `entries` parked at `stamp`; `None` when no
    /// entry has light worth keeping.
    pub fn new(masks: &[u32], entries: &[[u32; 4]], stamp: Stamp) -> Option<Self> {
        Self::worth_keeping(entries).then(|| Self {
            masks: masks.into(),
            entries: entries.into(),
            stamp,
            age: 0,
        })
    }

    /// Whether any entry has light worth keeping.
    fn worth_keeping(entries: &[[u32; 4]]) -> bool {
        entries.iter().any(|e| e[2] >> 24 >= PARK_MIN_SAMPLES)
    }

    /// The restore flags (none since the static bake: no sun term) and
    /// light sample cap against `now`: 255 when nothing reopens the light,
    /// [`PARK_MIN_SAMPLES`] after an edit (a new shadow of an emitter) or
    /// an emitter change since it was parked.
    pub fn restore_flags(&self, now: Stamp) -> (u32, u32) {
        let mut cap = 255;
        if self.stamp.edits != now.edits || self.stamp.emits != now.emits {
            cap = PARK_MIN_SAMPLES;
        }
        (0, cap)
    }
}

/// The parked pages in RAM: a byte budget, oldest out first, never past
/// it (the store cannot grow without bound however far the camera goes).
#[derive(Debug, Default)]
pub struct LightPark {
    pages: BTreeMap<PageKey, Parked>,
    order: BTreeMap<u64, PageKey>,
    next_age: u64,
    bytes: u64,
    budget: u64,
}

impl LightPark {
    /// An empty store holding at most `budget` bytes.
    pub fn new(budget: u64) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    /// Change the budget, dropping the oldest pages past it.
    pub fn set_budget(&mut self, budget: u64) {
        self.budget = budget;
        self.trim();
    }

    /// Keep `entries` of the page at `key` (replacing an older copy);
    /// pages with no entry worth keeping are dropped.
    pub fn insert(&mut self, key: PageKey, masks: &[u32], entries: &[[u32; 4]], stamp: Stamp) {
        self.put(key, Parked::new(masks, entries, stamp));
    }

    /// Keep `page` at `key`, replacing an older copy (`None` only drops
    /// it).
    pub fn put(&mut self, key: PageKey, page: Option<Parked>) {
        self.remove(&key);
        let Some(mut p) = page.filter(|_| self.budget > 0) else {
            return;
        };
        p.age = self.next_age;
        self.next_age += 1;
        self.bytes += p.bytes();
        self.order.insert(p.age, key);
        self.pages.insert(key, p);
        self.trim();
    }

    /// Forget the page at `key`; whether it was kept.
    pub fn remove(&mut self, key: &PageKey) -> bool {
        match self.pages.remove(key) {
            Some(p) => {
                self.bytes -= p.bytes();
                self.order.remove(&p.age);
                true
            }
            None => false,
        }
    }

    /// Forget the pages of global brick `gb` at `level` and of its 26
    /// neighbours (the rule the GPU frees pages by), pushing their keys
    /// onto `removed`.
    pub fn invalidate(&mut self, level: u8, gb: IVec3, removed: &mut Vec<PageKey>) {
        for z in -1..=1 {
            for y in -1..=1 {
                for x in -1..=1 {
                    let key = PageKey::of_brick(level, gb + IVec3::new(x, y, z));
                    if self.remove(&key) {
                        removed.push(key);
                    }
                }
            }
        }
    }

    /// Forget the pages of `chunk` at `level` whose brick index `gone`
    /// picks, pushing their keys onto `removed` (one tree range per chunk,
    /// not a descent per brick).
    pub fn invalidate_chunk(
        &mut self,
        level: u8,
        chunk: IVec3,
        gone: impl Fn(u16) -> bool,
        removed: &mut Vec<PageKey>,
    ) {
        let start = removed.len();
        removed.extend(
            self.chunk_pages(level, chunk)
                .map(|(k, _)| *k)
                .filter(|k| gone(k.brick)),
        );
        for k in &removed[start..] {
            self.remove(k);
        }
    }

    /// The pages of `chunk` at `level`.
    pub fn chunk_pages(
        &self,
        level: u8,
        chunk: IVec3,
    ) -> impl Iterator<Item = (&PageKey, &Parked)> + '_ {
        self.pages
            .range(PageKey::new(level, chunk, 0)..=PageKey::new(level, chunk, u16::MAX))
    }

    /// The page at `key`.
    pub fn get(&self, key: &PageKey) -> Option<&Parked> {
        self.pages.get(key)
    }

    /// Forget everything.
    pub fn clear(&mut self) {
        self.pages.clear();
        self.order.clear();
        self.bytes = 0;
    }

    /// Pages kept.
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    /// Whether nothing is kept.
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Bytes kept.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    fn trim(&mut self) {
        while self.bytes > self.budget {
            let Some((_, key)) = self.order.pop_first() else {
                break;
            };
            if let Some(p) = self.pages.remove(&key) {
                self.bytes -= p.bytes();
            }
        }
    }

    /// Keep a park slot's pages ([`slot_pages`]), in slot order; how
    /// many.
    pub fn put_slot(&mut self, pages: SlotPages) -> usize {
        let n = pages.len();
        for (key, page) in pages {
            self.put(key, page);
        }
        n
    }
}

/// A park slot's pages in slot order, `None` for one with no light worth
/// keeping (it still replaces an older copy).
pub type SlotPages = Vec<(PageKey, Option<Parked>)>;

/// The pages of a frame's park slot (`words`: the used vec4s and the record
/// count, then the records), parked at `stamp`: built on a worker straight
/// from the mapped readback, so the frame that reads it back only puts them
/// in the store.
pub fn slot_pages(words: &[u32], stamp: Stamp) -> SlotPages {
    records(words)
        .map(|r| (r.key, Parked::new(r.masks, r.entries, stamp)))
        .collect()
}

/// One record of a park slot, borrowed.
#[derive(Debug)]
pub struct Record<'a> {
    /// Its page.
    pub key: PageKey,
    /// Header words from `H_MASKS`.
    pub masks: &'a [u32],
    /// The entries.
    pub entries: &'a [[u32; 4]],
}

/// The records of a park slot readback: word 0 the vec4s used, word 1 the
/// records written (the first records reserved; a record past the slot
/// is not written), the records from word 4. A record: `[level | brick
/// << 4 | entries << 16, chunk x, y, z]`, the masks, the entries (WGSL
/// twin: `lpark_page`).
pub fn records(words: &[u32]) -> impl Iterator<Item = Record<'_>> + '_ {
    let count = words.get(1).copied().unwrap_or(0) as usize;
    let data = words.get(4..).unwrap_or(&[]);
    let mut pos = 0usize;
    (0..count).map_while(move |_| {
        let head = data.get(pos..pos + 4)?;
        let n = (head[0] >> 16) as usize;
        let masks = data.get(pos + 4..pos + 4 + MASK_WORDS as usize)?;
        let at = pos + 4 * RECORD_HEAD_VEC4 as usize;
        let entries: &[[u32; 4]] = bytemuck::cast_slice(data.get(at..at + 4 * n)?);
        let chunk = IVec3::new(head[1] as i32, head[2] as i32, head[3] as i32);
        let key = PageKey::new((head[0] & 15) as u8, chunk, ((head[0] >> 4) & 511) as u16);
        pos = at + 4 * n;
        Some(Record {
            key,
            masks,
            entries,
        })
    })
}

/// The restore table and arena as the GPU holds them (a mirror: the CPU
/// decides every placement). Records go into the arena as a ring; the
/// oldest leave the table when the ring comes round to them.
#[derive(Debug)]
pub struct RestoreTable {
    /// Two vec4s a slot: `[key word, chunk x, y, z]`, `[arena vec4,
    /// entries, flags | cap << 8, 0]`.
    slots: Vec<[u32; 8]>,
    /// Slot of each key in the table.
    index: BTreeMap<PageKey, u32>,
    /// Records in the arena, oldest first: key, start, length (vec4s).
    ring: VecDeque<(PageKey, u32, u32)>,
    head: u32,
}

/// A restore table slot the GPU needs written: its index and eight words.
pub type SlotWrite = (u32, [u32; 8]);

impl Default for RestoreTable {
    fn default() -> Self {
        Self {
            slots: vec![[0; 8]; RESTORE_SLOTS as usize],
            index: BTreeMap::new(),
            ring: VecDeque::new(),
            head: 0,
        }
    }
}

impl RestoreTable {
    /// Records in the table.
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Whether `key` is in the table.
    pub fn contains(&self, key: &PageKey) -> bool {
        self.index.contains_key(key)
    }

    /// Forget everything (the GPU's regions were made again, zeroed).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Take the records of `chunk` at `level` whose brick index `gone`
    /// picks out of the table, using `scratch`.
    pub fn remove_chunk(
        &mut self,
        level: u8,
        chunk: IVec3,
        gone: impl Fn(u16) -> bool,
        scratch: &mut Vec<PageKey>,
        out: &mut Vec<SlotWrite>,
    ) {
        scratch.clear();
        scratch.extend(
            self.index
                .range(PageKey::new(level, chunk, 0)..=PageKey::new(level, chunk, u16::MAX))
                .map(|(k, _)| *k)
                .filter(|k| gone(k.brick)),
        );
        for k in scratch.iter() {
            self.remove(k, out);
        }
    }

    /// Take `key` out of the table.
    pub fn remove(&mut self, key: &PageKey, out: &mut Vec<SlotWrite>) {
        if let Some(s) = self.index.remove(key) {
            self.slots[s as usize] = [KEY_TOMB, 0, 0, 0, 0, 0, 0, 0];
            out.push((s, self.slots[s as usize]));
        }
    }

    /// Put `p` into the table for `key` with restore `flags` and light
    /// sample `cap`: the arena vec4 where its masks then entries go (the
    /// caller writes them), or `None` when no slot within
    /// [`RESTORE_PROBE`] is free.
    pub fn insert(
        &mut self,
        key: PageKey,
        p: &Parked,
        flags: u32,
        cap: u32,
        out: &mut Vec<SlotWrite>,
    ) -> Option<u32> {
        self.remove(&key, out);
        let len = RECORD_HEAD_VEC4 - 1 + p.entries.len() as u32;
        if len > ARENA_VEC4 {
            return None;
        }
        // Keep the table at most three quarters full.
        while self.index.len() as u32 >= RESTORE_SLOTS / 4 * 3 {
            self.pop_oldest(out);
        }
        let slot = (0..RESTORE_PROBE)
            .map(|k| (key.slot() + k) & (RESTORE_SLOTS - 1))
            .find(|&s| self.slots[s as usize][0] & KEY_VALID == 0)?;
        if self.head + len > ARENA_VEC4 {
            // Wrap: whatever lies past the head goes first.
            while self.ring.front().is_some_and(|r| r.1 >= self.head) {
                self.pop_oldest(out);
            }
            self.head = 0;
        }
        while self
            .ring
            .front()
            .is_some_and(|r| r.1 < self.head + len && r.1 + r.2 > self.head)
        {
            self.pop_oldest(out);
        }
        let at = self.head;
        self.head += len;
        self.ring.push_back((key, at, len));
        let c = key.chunk();
        self.slots[slot as usize] = [
            key.key_word(),
            c.x as u32,
            c.y as u32,
            c.z as u32,
            at,
            p.entries.len() as u32,
            flags | (cap << 8),
            0,
        ];
        self.index.insert(key, slot);
        out.push((slot, self.slots[slot as usize]));
        Some(at)
    }

    fn pop_oldest(&mut self, out: &mut Vec<SlotWrite>) {
        if let Some((key, at, _)) = self.ring.pop_front() {
            // Only if the slot still points at this record.
            if let Some(&s) = self.index.get(&key)
                && self.slots[s as usize][4] == at
            {
                self.remove(&key, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(n: usize, samples: u32) -> Vec<[u32; 4]> {
        (0..n).map(|i| [i as u32, 0, samples << 24, 0]).collect()
    }

    fn masks() -> Vec<u32> {
        (0..MASK_WORDS).collect()
    }

    #[test]
    fn keys_split_global_bricks_into_chunks() {
        let k = PageKey::of_brick(2, IVec3::new(-1, 8, 17));
        assert_eq!(k.chunk(), IVec3::new(-1, 1, 2));
        assert_eq!(k.brick, 7 + 64);
        assert_eq!(k.level, 2);
        assert!(k.slot() < RESTORE_SLOTS);
    }

    #[test]
    fn the_store_never_passes_its_budget() {
        // Fly far: a million pages through a 1 MiB store.
        let mut park = LightPark::new(1 << 20);
        let m = masks();
        let e = entries(60, 255);
        for i in 0..1_000_000i32 {
            park.insert(
                PageKey::new(0, IVec3::new(i, 0, 0), 0),
                &m,
                &e,
                Stamp::default(),
            );
            assert!(park.bytes() <= 1 << 20);
        }
        let per = (MASK_WORDS as u64 * 4) + 60 * 16 + RECORD_OVERHEAD;
        assert_eq!(park.len() as u64, (1 << 20) / per);
        // The newest are kept.
        assert!(
            park.get(&PageKey::new(0, IVec3::new(999_999, 0, 0), 0))
                .is_some()
        );
        assert!(park.get(&PageKey::new(0, IVec3::new(0, 0, 0), 0)).is_none());
        // And back: replacing pages keeps the count and the bytes.
        let (n, b) = (park.len(), park.bytes());
        for i in (999_000..1_000_000i32).rev() {
            park.insert(
                PageKey::new(0, IVec3::new(i, 0, 0), 0),
                &m,
                &e,
                Stamp::default(),
            );
        }
        assert_eq!((park.len(), park.bytes()), (n, b));
        park.set_budget(0);
        assert!(park.is_empty() && park.bytes() == 0);
    }

    #[test]
    fn young_pages_are_not_kept_and_edits_drop_neighbours() {
        let mut park = LightPark::new(1 << 30);
        park.insert(
            PageKey::new(0, IVec3::ZERO, 0),
            &masks(),
            &entries(4, 3),
            Stamp::default(),
        );
        assert!(park.is_empty());
        for b in [
            IVec3::new(7, 0, 0),
            IVec3::new(8, 0, 0),
            IVec3::new(10, 0, 0),
        ] {
            park.insert(
                PageKey::of_brick(0, b),
                &masks(),
                &entries(4, 9),
                Stamp::default(),
            );
        }
        let mut removed = Vec::new();
        park.invalidate(0, IVec3::new(9, 1, -1), &mut removed);
        assert_eq!(
            removed,
            vec![
                PageKey::of_brick(0, IVec3::new(8, 0, 0)),
                PageKey::of_brick(0, IVec3::new(10, 0, 0))
            ]
        );
        assert_eq!(park.len(), 1);
    }

    #[test]
    fn a_chunk_is_one_range() {
        let mut park = LightPark::new(1 << 30);
        for (c, b) in [(0, 0), (0, 511), (1, 0), (-1, 5)] {
            park.insert(
                PageKey::new(1, IVec3::new(c, 0, 0), b),
                &masks(),
                &entries(1, 9),
                Stamp::default(),
            );
        }
        let got: Vec<u16> = park
            .chunk_pages(1, IVec3::ZERO)
            .map(|(k, _)| k.brick)
            .collect();
        assert_eq!(got, vec![0, 511]);
        assert_eq!(park.chunk_pages(0, IVec3::ZERO).count(), 0);
    }

    #[test]
    fn slot_records_parse_in_order() {
        let mut words = vec![0u32; 4];
        let mut used = 0;
        for (i, n) in [(3u32, 2u32), (4, 0), (5, 1)] {
            words.extend([1 | (i << 4) | (n << 16), (-2i32) as u32, 3, 4]);
            words.extend(masks());
            for k in 0..n {
                words.extend([k, 1, 9 << 24, 0]);
            }
            used += RECORD_HEAD_VEC4 + n;
        }
        words[0] = used;
        words[1] = 3;
        let r: Vec<_> = records(&words).collect();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].key, PageKey::new(1, IVec3::new(-2, 3, 4), 3));
        assert_eq!(r[0].entries.len(), 2);
        assert_eq!(r[2].entries, &[[0, 1, 9 << 24, 0]]);
        // A short readback stops cleanly.
        assert_eq!(records(&words[..40]).count(), 0);
        let mut park = LightPark::new(1 << 30);
        assert_eq!(park.put_slot(slot_pages(&words, Stamp::default())), 3);
        assert_eq!(park.len(), 2, "the record without entries is not kept");
    }

    #[test]
    fn the_restore_ring_evicts_what_it_overwrites() {
        let mut t = RestoreTable::default();
        let p = Parked {
            masks: masks().into(),
            entries: entries((ARENA_VEC4 / 4 - (RECORD_HEAD_VEC4 - 1)) as usize, 255).into(),
            stamp: Stamp::default(),
            age: 0,
        };
        let mut out = Vec::new();
        // Each record is a quarter of the arena: the fifth wraps and
        // evicts the first.
        for i in 0..5 {
            let at = t.insert(
                PageKey::new(0, IVec3::new(i, 0, 0), 0),
                &p,
                0,
                255,
                &mut out,
            );
            assert_eq!(at, Some(ARENA_VEC4 / 4 * (i as u32 % 4)));
        }
        assert_eq!(t.len(), 4);
        assert!(!t.contains(&PageKey::new(0, IVec3::ZERO, 0)));
        assert!(t.contains(&PageKey::new(0, IVec3::new(4, 0, 0), 0)));
        // Every slot write is valid or a tombstone.
        for (s, v) in &out {
            assert!(*s < RESTORE_SLOTS);
            assert!(v[0] == KEY_TOMB || v[0] & KEY_VALID != 0);
        }
        out.clear();
        t.remove(&PageKey::new(0, IVec3::new(4, 0, 0), 0), &mut out);
        assert_eq!(t.len(), 3);
        assert!(matches!(out[..], [(_, [KEY_TOMB, ..])]));
    }

    #[test]
    fn stale_records_reopen() {
        let p = Parked {
            masks: masks().into(),
            entries: entries(1, 255).into(),
            stamp: Stamp { edits: 1, emits: 0 },
            age: 0,
        };
        let same = p.stamp;
        assert_eq!(p.restore_flags(same), (0, 255));
        assert_eq!(p.restore_flags(Stamp { edits: 2, ..same }), (0, 8));
        assert_eq!(p.restore_flags(Stamp { emits: 1, ..same }), (0, 8));
    }
}
