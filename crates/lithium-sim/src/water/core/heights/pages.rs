//! A span's surface onto its bricks' height pages (the surface's rule 6): a
//! page in every brick of its column the surface can be seen in, a brick's
//! cells sharing a page while their corners agree.

use glam::IVec3;
use lithium_core::water::{HEIGHT_FIX, HEIGHT_FOAM_MAX, HeightPage};

use super::{F, round_div};
use crate::keymap::KeyMap;
use crate::state::{BrickKey, brick_key};

/// Most brick rows a span has pages in (the top ones are kept).
const MAX_ROWS: i32 = 32;
/// No page (the end of a brick's chain).
const END: u32 = u32::MAX;

/// One span's surface as its pages take it (fill units; corners as
/// `surface.rs`'s).
#[derive(Debug, Clone, Copy)]
pub(super) struct Patch {
    /// Its cell's first voxel column.
    pub(super) x: i32,
    pub(super) z: i32,
    /// Its lowest layer.
    pub(super) floor: i32,
    /// Its corners' heights now and a tick before.
    pub(super) now: [i64; 4],
    pub(super) before: [i64; 4],
    /// Its corners' slopes ([`lithium_core::water::SLOPE_FIX`] steps).
    pub(super) slope: [(i32, i32); 4],
    /// Its corners' foam, 0..=255.
    pub(super) foam: [u8; 4],
    /// The lowest level across its sides: a connected neighbour's level,
    /// its floor at a side without one.
    pub(super) sides_lo: i64,
}

/// The pages of one group of whole tiles, kept between builds.
#[derive(Debug, Default)]
pub(super) struct Paged {
    /// The bricks in the order they were first met.
    pub(super) keys: Vec<BrickKey>,
    /// Per brick of `keys`: its first page.
    pub(super) first: Vec<u32>,
    /// Each brick's index in `keys` (lookups only).
    slots: KeyMap<BrickKey, u32>,
    pub(super) pages: Vec<HeightPage>,
    /// Per page: the brick's next page ([`END`]: none).
    pub(super) next: Vec<u32>,
    /// Per page: the corners written (bit `k`).
    written: Vec<u16>,
}

impl Paged {
    pub(super) fn clear(&mut self) {
        self.keys.clear();
        self.first.clear();
        self.slots.clear();
        self.pages.clear();
        self.next.clear();
        self.written.clear();
    }

    /// Brick `k`'s first page, a new empty one when it has none.
    fn brick(&mut self, k: BrickKey) -> usize {
        let n = self.keys.len() as u32;
        let b = *self.slots.entry(k).or_insert(n);
        if b == n {
            self.keys.push(k);
            let first = self.page();
            self.first.push(first);
        }
        self.first[b as usize] as usize
    }

    /// A new empty page.
    fn page(&mut self) -> u32 {
        self.pages.push(HeightPage::default());
        self.next.push(END);
        self.written.push(0);
        self.pages.len() as u32 - 1
    }

    /// Put `p`'s surface on the pages of its bricks (see the module docs).
    pub(super) fn place(&mut self, p: &Patch) {
        let base = i64::from(p.floor) * F;
        let hi = p.now.iter().chain(&p.before).copied().max().unwrap_or(base);
        let lo = p.now.iter().chain(&p.before).copied().min().unwrap_or(base);
        let lo = lo.min(p.sides_lo).max(base).min(hi);
        let row = |h: i64| h.div_euclid(8 * F) as i32;
        let top = row(hi);
        let q = (((p.x >> 2) & 1) + 2 * ((p.z >> 2) & 1)) as usize;
        let (qx, qz) = (q & 1, q >> 1);
        let ks = [0, 1, 2, 3].map(|c| (qx + (c & 1)) + 3 * (qz + (c >> 1)));
        let foam = p
            .foam
            .map(|f| ((u32::from(f) * u32::from(HEIGHT_FOAM_MAX) + 127) / 255) as u8);
        for by in row(lo).max(top - (MAX_ROWS - 1))..=top {
            // Heights from the brick's lowest layer, clamped as a page
            // holds them (so equal corners compare equal before they are
            // set).
            let from = i64::from(by) * 8 * F;
            let fix = |h: i64| {
                round_div((h - from) * i64::from(HEIGHT_FIX), F)
                    .clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i32
            };
            let corners =
                [0, 1, 2, 3].map(|c| ((fix(p.now[c]), fix(p.before[c])), p.slope[c], foam[c]));
            let fits = |page: &HeightPage, written: u16| {
                page.cell(q).is_none()
                    && ks.iter().zip(&corners).all(|(&k, &(h, s, f))| {
                        written & (1 << k) == 0
                            || (page.corner(k), page.slope(k), page.foam(k)) == (h, s, f)
                    })
            };
            let mut at = self.brick(brick_key(IVec3::new(p.x >> 3, by, p.z >> 3)));
            while !fits(&self.pages[at], self.written[at]) {
                at = match self.next[at] {
                    END => {
                        let n = self.page();
                        self.next[at] = n;
                        n as usize
                    }
                    n => n as usize,
                };
            }
            let page = &mut self.pages[at];
            for (&k, &((now, before), (sx, sz), f)) in ks.iter().zip(&corners) {
                page.set_corner(k, now, before);
                page.set_slope(k, sx, sz);
                page.set_foam(k, f);
                self.written[at] |= 1 << k;
            }
            page.set_cell(q, p.floor - 8 * by);
        }
    }
}
