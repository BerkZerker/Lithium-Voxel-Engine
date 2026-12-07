//! Connectivity after the fill (`destruction-math.md` §10; D2): which
//! solid pieces the event cut loose.
//!
//! Seeds are the supporting voxels face-adjacent to the removed set. From
//! each unlabelled seed a 6-connected search over supporting voxels (face
//! contact carries load; liquids and foliage hold nothing) grows one
//! component brick by brick: inside a brick it floods the 512-bit support
//! mask with shifts and ANDs ([`super::mask::flood`]; a uniform supporting
//! brick is one node, filled at once), across a face it hands the touching
//! plane to the neighbour as its seed. A component is **anchored** as soon
//! as it touches a missing slot (an unloaded chunk) or the edge of the
//! search box, spans [`OBJECT_GRID`] voxels on an axis, holds more than
//! [`MAX_COMPONENT_VOXELS`], or reaches a voxel an earlier search
//! anchored. Whether a component is anchored does not depend on the order
//! of the search (each test is a property of the whole component), so
//! stopping early is safe; the voxels seen so far are remembered as
//! anchored, so later seeds in the same component stop at once. A search
//! that runs out of voxels found a **floating** component.
//!
//! **Grown wood.** A component anchored only by the search box's edge,
//! its span or its size while every voxel it reached is tree wood (a
//! supporting voxel of a `tree` material or with a stored grain axis, and
//! no piece colour: generated and grown trees) is remembered as
//! *unresolved* ([`ConnectScratch::tall`], its seed voxel): a felled tree
//! taller than the box. The region cannot say more; the main thread
//! follows it in the world ([`crate::World::fell_tall`]) before the plan
//! is applied.

use glam::IVec3;

use super::mask::{self, FACES, Mask};
use super::props::PostTables;
use super::region::Region;
use super::work::Work;
use crate::object::OBJECT_GRID;

/// Most voxels a floating component may hold (`V_max = 64^3 / 4`); a
/// bigger one counts as anchored.
pub const MAX_COMPONENT_VOXELS: u32 = 64 * 64 * 64 / 4;

const NO_PAGE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, Default)]
struct Page {
    support: Mask,
    /// Supporting tree wood: a `tree` material or stored grain, colour 0
    /// (not a placed piece).
    fell: Mask,
    anchored: Mask,
    floating: Mask,
    cur: Mask,
    pending: Mask,
    queued: bool,
    touched: bool,
}

/// A set of voxels found by a search: per brick slot, a mask.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Component {
    /// `(slot, voxels)` in ascending slot order.
    pub bricks: Vec<(usize, Mask)>,
    /// Voxel count.
    pub count: u32,
    /// The voxel id (`slot << 9 | index`) of the seed that found it: a
    /// deterministic tie-break.
    pub key: u32,
}

/// Reusable memory of the search.
#[derive(Debug, Default)]
pub(crate) struct ConnectScratch {
    page_of: Vec<u32>,
    pages: Vec<Page>,
    queue: Vec<usize>,
    touched: Vec<usize>,
    /// Floating components found, in discovery order.
    pub floating: Vec<Component>,
    /// Seeds (global voxels) of grown-wood components the box could not
    /// resolve, in discovery order.
    pub tall: Vec<IVec3>,
}

/// Why a search stopped.
enum Stop {
    Floating,
    Anchored,
    /// Anchored by the box, its span or its size while all grown wood.
    Unresolved,
}

impl ConnectScratch {
    fn reset(&mut self, region: &Region) {
        self.page_of.clear();
        self.page_of.resize(region.slot_count(), NO_PAGE);
        self.pages.clear();
        self.queue.clear();
        self.touched.clear();
        self.floating.clear();
        self.tall.clear();
    }

    fn page(&mut self, region: &Region, work: &Work, t: &PostTables, slot: usize) -> usize {
        match self.page_of[slot] {
            NO_PAGE => {
                let support = if region.is_missing(slot) {
                    mask::NONE
                } else {
                    work.mask_of(region, slot, &t.supports)
                };
                let mut fell = if region.is_missing(slot) {
                    mask::NONE
                } else {
                    mask::and(&support, &work.mask_of(region, slot, &t.tree_wood))
                };
                if region.structure_page(slot).is_some() {
                    for vi in mask::indices(&support) {
                        let b = region.structure_at(slot, vi);
                        if b.colour() != 0 {
                            mask::clear(&mut fell, vi);
                        } else if (1..=13).contains(&b.grain()) {
                            mask::set(&mut fell, vi);
                        }
                    }
                }
                self.pages.push(Page {
                    support,
                    fell,
                    ..Page::default()
                });
                let p = self.pages.len() - 1;
                self.page_of[slot] = p as u32;
                p
            }
            p => p as usize,
        }
    }

    /// Find every floating component touching the voxels of `removed`
    /// (per slot, the voxels the event made air), against `work` (the
    /// world after those removals).
    pub(super) fn run(
        &mut self,
        region: &Region,
        work: &Work,
        t: &PostTables,
        removed: &[(usize, Mask)],
    ) {
        self.reset(region);
        // Seeds: voxels face-adjacent to a removed voxel, per slot.
        let mut seeds: Vec<(usize, Mask)> = Vec::new();
        for &(slot, r) in removed {
            seeds.push((slot, mask::and_not(&mask::grow(&r), &r)));
            let b = region.slot_coord(slot);
            for (f, d) in FACES.iter().enumerate() {
                let n = b + *d;
                if n.cmpge(IVec3::ZERO).all() && n.cmplt(region.dims).all() && mask::on_face(&r, f)
                {
                    seeds.push((region.slot_of(n), mask::across(&r, f)));
                }
            }
        }
        self.search_from(region, work, t, seeds);
    }

    /// Find every floating component holding a voxel of `seeds` (per
    /// slot, any order; merged here), against `work`. The burn-out settle
    /// passes the burnt voxels and their neighbours.
    pub(super) fn run_from(
        &mut self,
        region: &Region,
        work: &Work,
        t: &PostTables,
        seeds: Vec<(usize, Mask)>,
    ) {
        self.reset(region);
        self.search_from(region, work, t, seeds);
    }

    fn search_from(
        &mut self,
        region: &Region,
        work: &Work,
        t: &PostTables,
        mut seeds: Vec<(usize, Mask)>,
    ) {
        seeds.sort_unstable_by_key(|s| s.0);
        let mut merged: Vec<(usize, Mask)> = Vec::with_capacity(seeds.len());
        for (slot, m) in seeds {
            match merged.last_mut() {
                Some(last) if last.0 == slot => last.1 = mask::or(&last.1, &m),
                _ => merged.push((slot, m)),
            }
        }
        for (slot, m) in merged {
            if region.is_missing(slot) {
                continue;
            }
            let p = self.page(region, work, t, slot);
            let cand = mask::and(&m, &self.pages[p].support);
            for vi in mask::indices(&cand) {
                let page = &self.pages[self.page_of[slot] as usize];
                if mask::has(&page.anchored, vi) || mask::has(&page.floating, vi) {
                    continue;
                }
                let key = ((slot as u32) << 9) | vi as u32;
                let mut seed = mask::NONE;
                mask::set(&mut seed, vi);
                self.search(region, work, t, slot, seed, key);
            }
        }
    }

    /// One component search from `seed` in `slot`.
    fn search(
        &mut self,
        region: &Region,
        work: &Work,
        t: &PostTables,
        slot: usize,
        seed: Mask,
        key: u32,
    ) {
        let p = self.page(region, work, t, slot);
        self.pages[p].pending = seed;
        self.pages[p].queued = true;
        self.queue.clear();
        self.queue.push(slot);
        self.touched.clear();
        let mut head = 0;
        let mut count = 0u32;
        let (mut lo, mut hi) = (IVec3::splat(i32::MAX), IVec3::splat(i32::MIN));
        // Every voxel so far is grown wood.
        let mut grown = true;
        let stop = 'search: loop {
            let Some(&slot) = self.queue.get(head) else {
                break Stop::Floating;
            };
            head += 1;
            let p = self.page_of[slot] as usize;
            let page = &mut self.pages[p];
            page.queued = false;
            let seeds = mask::and_not(&mask::and(&page.pending, &page.support), &page.cur);
            page.pending = mask::NONE;
            if mask::is_none(&seeds) {
                continue;
            }
            let grown_mask = mask::flood(&seeds, &page.support);
            if !mask::is_none(&mask::and(&grown_mask, &page.anchored)) {
                break Stop::Anchored;
            }
            let new = mask::and_not(&grown_mask, &page.cur);
            if mask::is_none(&new) {
                continue;
            }
            grown &= mask::is_none(&mask::and_not(&new, &page.fell));
            let past = if grown {
                Stop::Unresolved
            } else {
                Stop::Anchored
            };
            page.cur = mask::or(&page.cur, &new);
            if !page.touched {
                page.touched = true;
                self.touched.push(slot);
            }
            let n = mask::count(&new);
            count += n;
            let base = region.slot_coord(slot) * 8;
            let (a, b) = mask::bounds(&new);
            lo = lo.min(base + a);
            hi = hi.max(base + b);
            if count > MAX_COMPONENT_VOXELS || (hi - lo).cmpge(IVec3::splat(OBJECT_GRID)).any() {
                break past;
            }
            let bc = region.slot_coord(slot);
            for (f, d) in FACES.iter().enumerate() {
                if !mask::on_face(&new, f) {
                    continue;
                }
                let nb = bc + *d;
                if nb.cmplt(IVec3::ZERO).any() || nb.cmpge(region.dims).any() {
                    // The edge of the search box.
                    break 'search past;
                }
                let ns = region.slot_of(nb);
                if region.is_missing(ns) {
                    break 'search past;
                }
                let handed = mask::across(&new, f);
                let np = self.page(region, work, t, ns);
                let page = &mut self.pages[np];
                if mask::is_none(&mask::and(&handed, &page.support)) {
                    continue;
                }
                page.pending = mask::or(&page.pending, &handed);
                if !page.queued {
                    page.queued = true;
                    self.queue.push(ns);
                }
            }
        };
        // Clear what is still queued.
        for &s in &self.queue[head..] {
            let p = self.page_of[s] as usize;
            self.pages[p].pending = mask::NONE;
            self.pages[p].queued = false;
        }
        let mut comp = Component {
            key,
            count,
            ..Component::default()
        };
        self.touched.sort_unstable();
        for &s in &self.touched {
            let page = &mut self.pages[self.page_of[s] as usize];
            let cur = std::mem::replace(&mut page.cur, mask::NONE);
            page.touched = false;
            match stop {
                Stop::Anchored | Stop::Unresolved => page.anchored = mask::or(&page.anchored, &cur),
                Stop::Floating => {
                    page.floating = mask::or(&page.floating, &cur);
                    comp.bricks.push((s, cur));
                }
            }
        }
        match stop {
            Stop::Floating => self.floating.push(comp),
            Stop::Unresolved => {
                let (s, vi) = ((key >> 9) as usize, (key & 511) as usize);
                let v = region.voxel_min()
                    + region.slot_coord(s) * 8
                    + crate::consts::brick_coord(vi).as_ivec3();
                self.tall.push(v);
            }
            Stop::Anchored => {}
        }
    }
}
