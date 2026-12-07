//! Wear (`destruction.md` "Hits to break"): the damage points a hits
//! tool has worn into each level 0 voxel that has not broken yet (with
//! break count governed by tool power over a consistent area), and when
//! each fades.
//!
//! A hit adds its tool's power times the strength on the voxel's tool
//! class (a force tool's overshoot adds whole stages, `fill.rs`); the
//! voxel breaks once its wear reaches its material's `toughness`. Wear
//! never changes the voxel's material: the renderer draws it as cracks
//! from a GPU copy (`wear_gpu.rs`). Its stage is `ceil(w S / T)` of
//! [`WEAR_STAGES`], so the first hit already shows. A voxel not hit
//! again for its tool's fade time loses a stage (its wear drops to the
//! top of the stage below) and, while any is left, fades again after the
//! same interval, one stage at a time.
//!
//! World state like the voxels: only a destroy command's apply adds wear,
//! only [`World::step_wear`] (a tick of the simulation) takes it away,
//! both in key order, and it is in the state hash. Any change of a
//! voxel's material (fire, a brush, air) drops the voxel's wear, as a
//! structure byte follows its voxel; an undo's restore writes back the
//! wear its bricks had. It lives seconds but is state like the voxels
//! (amended: a join that lost it would desync): saves and join snapshots
//! keep every worn voxel with its next fade (`save/wear.rs`), and wear
//! loaded for a chunk not yet in the world waits, parked, until the chunk
//! streams. An evicted chunk loses it.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

use crate::attr::{AttributeLayer, BrickKey, OrdKey, brick_key, chunk_range, ord_key};
use crate::brick::Brick;
use crate::consts::{BRICK_VOXELS, brick_coord, brick_index_v};
use crate::hash::{StableHasher, hash3};
use crate::world::World;

/// Wear stages of every material: what one fade takes and what the
/// renderer draws, a crack per stage (`material.wgsl`
/// `WEAR_STAGES`).
pub const WEAR_STAGES: u8 = 3;

/// Salt of a fade's jitter hash (with the step it was scheduled at).
const FADE_SALT: u32 = 0x3EA2_F4DE;

/// When a worn voxel fades next, and how long each stage lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Due {
    step: u64,
    fade: u16,
}

/// One worn voxel as saves and undo patches hold it: its voxel (global
/// level 0, or the voxel index in its brick for a patch), its wear, the
/// step of its next fade and the steps each stage lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WearEntry {
    /// Global level 0 voxel (a patch: `x` holds the voxel index).
    pub voxel: IVec3,
    /// Wear points, at least 1.
    pub wear: u8,
    /// Clock step of the next fade.
    pub due: u64,
    /// Clock steps a stage lasts.
    pub fade: u16,
}

/// The wear of the world's level 0 voxels ([`World::wear`]).
#[derive(Debug, Clone)]
pub struct WearLayer {
    /// Wear points per voxel, a page per storage brick with any.
    points: AttributeLayer<u8>,
    /// Per worn voxel (brick, voxel index): its next fade.
    due: BTreeMap<(OrdKey, u16), Due>,
    /// Every worn voxel by its next fade: (step, brick, voxel index).
    queue: BTreeSet<(u64, OrdKey, u16)>,
    /// Loaded wear of chunks not in the world yet, by chunk (key order),
    /// voxels in key order.
    parked: BTreeMap<OrdKey, Vec<WearEntry>>,
    /// Bricks whose GPU copy is out of date (`wear_gpu.rs`; not state).
    pub(super) gpu_dirty: BTreeSet<OrdKey>,
    /// The GPU attribute layer the wear is mirrored to, once registered.
    pub(super) gpu: Option<crate::attr::AttrLayerId>,
}

impl Default for WearLayer {
    fn default() -> Self {
        Self {
            points: AttributeLayer::new("wear"),
            due: BTreeMap::new(),
            queue: BTreeSet::new(),
            parked: BTreeMap::new(),
            gpu_dirty: BTreeSet::new(),
            gpu: None,
        }
    }
}

/// The stage wear `w` shows of a material with toughness `t`:
/// `ceil(w S / t)` of [`WEAR_STAGES`] `S`, at most `S`, 0 for no wear.
pub fn wear_stage(w: u8, t: u8) -> u8 {
    if w == 0 {
        return 0;
    }
    let (s, t) = (WEAR_STAGES as u32, t.max(1) as u32);
    ((w as u32 * s).div_ceil(t)).min(s) as u8
}

/// The wear left after a fade: the top of the stage below the one `w`
/// shows (0 from the first stage).
pub fn faded(w: u8, t: u8) -> u8 {
    let s = wear_stage(w, t);
    if s <= 1 {
        return 0;
    }
    let top = (s as u32 - 1) * t.max(1) as u32 / WEAR_STAGES as u32;
    (top as u8).min(w - 1)
}

/// The step at which a voxel `v` worn (or faded) at `step` fades next:
/// `fade` steps later, jittered by up to a tenth either way by a hash so
/// a patch does not fade in one visible pop.
pub fn fade_due(step: u64, v: IVec3, fade: u16) -> u64 {
    let fade = fade.max(1) as u64;
    let j = fade / 10;
    let r = hash3(FADE_SALT ^ step as u32, v.x, v.y, v.z) as u64;
    step + fade + r % (2 * j + 1) - j
}

impl WearLayer {
    /// Wear points of global level 0 voxel `v` (0 where it has none).
    pub fn get(&self, v: IVec3) -> u8 {
        let i = brick_index_v((v & 7).as_uvec3());
        self.points.get(v >> 3i32, i).copied().unwrap_or(0)
    }

    /// The page of storage brick `key`, if any voxel in it is worn.
    pub fn page(&self, key: BrickKey) -> Option<&[u8; BRICK_VOXELS]> {
        self.points.page(key)
    }

    /// Whether no voxel is worn (none parked either).
    pub fn is_empty(&self) -> bool {
        self.due.is_empty() && self.parked.is_empty()
    }

    /// Worn voxels.
    pub fn len(&self) -> usize {
        self.due.len()
    }

    /// The step of the next fade, if any voxel is worn.
    pub fn next_due(&self) -> Option<u64> {
        self.queue.first().map(|&(s, _, _)| s)
    }

    /// Set voxel `v`'s wear to `w` at `step`: 0 drops it, more schedules
    /// its next fade `fade` steps on ([`fade_due`]).
    pub(crate) fn set(&mut self, v: IVec3, w: u8, step: u64, fade: u16) {
        let key = v >> 3i32;
        let vi = brick_index_v((v & 7).as_uvec3());
        let k = (ord_key(key), vi as u16);
        if let Some(d) = self.due.remove(&k) {
            self.queue.remove(&(d.step, k.0, k.1));
        }
        self.gpu_dirty.insert(k.0);
        if w == 0 {
            if self.points.contains(key) {
                self.points.set(key, vi, 0);
                self.free_if_zero(key);
            }
            return;
        }
        self.points.set(key, vi, w);
        let d = Due {
            step: fade_due(step, v, fade),
            fade,
        };
        self.due.insert(k, d);
        self.queue.insert((d.step, k.0, k.1));
    }

    fn free_if_zero(&mut self, key: BrickKey) {
        if self
            .points
            .page(key)
            .is_some_and(|p| p.iter().all(|&b| b == 0))
        {
            self.points.remove(key);
        }
    }

    /// Drop the wear of voxel `vi` of brick `key` (its fade too).
    fn drop_voxel(&mut self, key: BrickKey, vi: usize) {
        let k = (ord_key(key), vi as u16);
        if let Some(d) = self.due.remove(&k) {
            self.queue.remove(&(d.step, k.0, k.1));
        }
    }

    /// Follow a level 0 store of brick `key` from `old` to `new`: a voxel
    /// whose material changed loses its wear.
    pub(crate) fn follow_rewrite(&mut self, key: BrickKey, old: &Brick, new: &Brick) {
        let Some(page) = self.points.page(key) else {
            return;
        };
        // Any store may collapse the brick and with it its GPU page.
        self.gpu_dirty.insert(ord_key(key));
        let mut gone: Vec<usize> = Vec::new();
        for (i, &w) in page.iter().enumerate() {
            if w == 0 {
                continue;
            }
            if old.voxels[i] != new.voxels[i] {
                gone.push(i);
            }
        }
        if gone.is_empty() {
            return;
        }
        let page = self.points.page_mut(key);
        for &i in &gone {
            page[i] = 0;
        }
        for i in gone {
            self.drop_voxel(key, i);
        }
        self.free_if_zero(key);
    }

    /// Drop the wear of storage brick `key` (an undo's restore wrote it).
    pub(crate) fn clear_brick(&mut self, key: BrickKey) {
        if !self.points.remove(key) {
            return;
        }
        let k = ord_key(key);
        self.gpu_dirty.insert(k);
        let gone: Vec<(OrdKey, u16)> = self
            .due
            .range((k, 0)..=(k, u16::MAX))
            .map(|(k, _)| *k)
            .collect();
        for k in gone {
            if let Some(d) = self.due.remove(&k) {
                self.queue.remove(&(d.step, k.0, k.1));
            }
        }
    }

    /// Drop the wear of level 0 chunk `chunk` (evicted, left the window
    /// or replaced whole).
    pub(crate) fn drop_chunk(&mut self, chunk: IVec3) {
        if self.is_empty() {
            return;
        }
        self.points.remove_chunk(chunk);
        let r = chunk_range(chunk);
        // Its GPU pages went with the chunk.
        let left: Vec<OrdKey> = self.gpu_dirty.range(r.clone()).copied().collect();
        for k in left {
            self.gpu_dirty.remove(&k);
        }
        let gone: Vec<(OrdKey, u16)> = self
            .due
            .range((*r.start(), 0)..=(*r.end(), u16::MAX))
            .map(|(k, _)| *k)
            .collect();
        for k in gone {
            if let Some(d) = self.due.remove(&k) {
                self.queue.remove(&(d.step, k.0, k.1));
            }
        }
    }

    /// Drop all wear (the world was reset or loaded).
    pub(crate) fn clear(&mut self) {
        self.points.clear();
        self.due.clear();
        self.queue.clear();
        self.parked.clear();
        self.gpu_dirty.clear();
        self.gpu = None;
    }

    /// Take the voxels due to fade by `step`, in (brick, voxel) order,
    /// with their wear and fade steps; their entries go (the caller sets
    /// what is left).
    fn take_due(&mut self, step: u64) -> Vec<(IVec3, u8, u16)> {
        let mut out = Vec::new();
        while let Some(&(s, k, vi)) = self.queue.first() {
            if s > step {
                break;
            }
            self.queue.pop_first();
            let fade = self.due.remove(&(k, vi)).map_or(1, |d| d.fade);
            let gb = brick_key(&k);
            let v = gb * 8 + brick_coord(vi as usize).as_ivec3();
            out.push((v, self.get(v), fade));
        }
        out.sort_unstable_by_key(|&(v, _, _)| {
            let gb = v >> 3i32;
            (ord_key(gb), brick_index_v((v & 7).as_uvec3()))
        });
        out
    }

    /// Feed the state into a hash: every worn voxel, its wear and its
    /// next fade, in key order, then the parked ones.
    pub fn hash_into(&self, h: &mut StableHasher) {
        let n = self.due.len() + self.parked.values().map(Vec::len).sum::<usize>();
        h.write_u64(n as u64);
        let mut eat = |e: &WearEntry| {
            for c in e.voxel.to_array() {
                h.write_i64(c as i64);
            }
            h.write_u32(e.wear as u32 | (e.fade as u32) << 8);
            h.write_u64(e.due);
        };
        // In the live entries' order (brick key, voxel index), wherever
        // an entry is: a loaded save's parked wear hashes as it was saved.
        if self.parked.is_empty() {
            self.entries().for_each(|e| eat(&e));
        } else {
            let mut all: Vec<WearEntry> = self.entries().chain(self.parked().copied()).collect();
            all.sort_by_key(|e| {
                (
                    ord_key(e.voxel >> 3i32),
                    brick_index_v((e.voxel & 7).as_uvec3()),
                )
            });
            all.iter().for_each(eat);
        }
    }

    /// Every worn voxel in the world, in key order.
    pub fn entries(&self) -> impl Iterator<Item = WearEntry> + '_ {
        self.due.iter().map(|(&(k, vi), d)| {
            let voxel = brick_key(&k) * 8 + brick_coord(vi as usize).as_ivec3();
            WearEntry {
                voxel,
                wear: self.get(voxel),
                due: d.step,
                fade: d.fade,
            }
        })
    }

    /// The parked wear (chunks not in the world yet), in key order.
    pub fn parked(&self) -> impl Iterator<Item = &WearEntry> + '_ {
        self.parked.values().flatten()
    }

    /// The worn voxels of storage brick `key`, `voxel.x` holding the
    /// voxel index (an undo patch's).
    pub(crate) fn brick_entries(&self, key: BrickKey) -> Vec<WearEntry> {
        let k = ord_key(key);
        let Some(page) = self.points.page(key) else {
            return Vec::new();
        };
        self.due
            .range((k, 0)..=(k, u16::MAX))
            .map(|(&(_, vi), d)| WearEntry {
                voxel: IVec3::new(vi as i32, 0, 0),
                wear: page[vi as usize],
                due: d.step,
                fade: d.fade,
            })
            .collect()
    }

    /// Put one worn voxel back exactly (a load or a restore).
    fn insert(&mut self, e: WearEntry) {
        if e.wear == 0 {
            return;
        }
        let key = e.voxel >> 3i32;
        let vi = brick_index_v((e.voxel & 7).as_uvec3());
        let k = (ord_key(key), vi as u16);
        if let Some(d) = self.due.remove(&k) {
            self.queue.remove(&(d.step, k.0, k.1));
        }
        self.points.set(key, vi, e.wear);
        self.due.insert(
            k,
            Due {
                step: e.due,
                fade: e.fade,
            },
        );
        self.queue.insert((e.due, k.0, k.1));
        self.gpu_dirty.insert(k.0);
    }

    /// Set storage brick `key`'s wear to `entries` (an undo patch's,
    /// voxel indices in `voxel.x`).
    pub(crate) fn set_brick(&mut self, key: BrickKey, entries: &[WearEntry]) {
        self.clear_brick(key);
        for &e in entries {
            let voxel = key * 8 + brick_coord(e.voxel.x as usize & 511).as_ivec3();
            self.insert(WearEntry { voxel, ..e });
        }
    }

    /// Park loaded `entries` (key order) until their chunks are in.
    pub(crate) fn park(&mut self, entries: Vec<WearEntry>) {
        for e in entries {
            self.parked
                .entry(ord_key(e.voxel >> 6i32))
                .or_default()
                .push(e);
        }
    }

    /// Take the parked wear of level 0 chunk `chunk`.
    fn unpark(&mut self, chunk: IVec3) -> Vec<WearEntry> {
        if self.parked.is_empty() {
            return Vec::new();
        }
        self.parked.remove(&ord_key(chunk)).unwrap_or_default()
    }
}

/// What one [`World::step_wear`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WearStats {
    /// Voxels that faded a stage.
    pub faded: u32,
    /// Of them, the ones whose wear is gone.
    pub healed: u32,
}

impl World {
    /// Fade the worn voxels due by clock step `step`: each loses a stage
    /// of wear (no voxel is written; the GPU copy follows). Voxels in
    /// chunks that are not loaded lose their wear.
    pub fn step_wear(&mut self, step: u64) -> WearStats {
        let mut stats = WearStats::default();
        if self.wear.next_due().is_none_or(|s| s > step) {
            // Wear a load or a streamed-in chunk brought back still
            // shows.
            self.mirror_wear();
            return stats;
        }
        let due = self.wear.take_due(step);
        for group in due.chunk_by(|a, b| a.0 >> 3i32 == b.0 >> 3i32) {
            let gb = group[0].0 >> 3i32;
            let chunk = gb >> 3i32;
            if !self.level0_resident(chunk) {
                for &(v, _, _) in group {
                    self.wear.set(v, 0, step, 1);
                }
                continue;
            }
            let bi = brick_index_v((gb & 7).as_uvec3());
            let b: Brick = self.expand_brick(self.brick_ref(0, chunk, bi));
            for &(v, w, fade) in group {
                let m = b.get_index(brick_index_v((v & 7).as_uvec3()));
                let left = faded(w, self.materials.physics(m).toughness);
                stats.faded += 1;
                stats.healed += (left == 0) as u32;
                self.wear.set(v, left, step, fade);
            }
        }
        self.mirror_wear();
        stats
    }

    /// Wear points of global level 0 voxel `v` (0 for none).
    pub fn wear_of(&self, v: IVec3) -> u8 {
        self.wear.get(v)
    }

    /// Install loaded wear (key order): the voxels of resident chunks at
    /// once (a voxel that is air keeps none), the rest parked until
    /// their chunks stream in ([`World::unpark_wear`]).
    pub(crate) fn install_wear(&mut self, entries: Vec<WearEntry>) {
        let mut parked = Vec::new();
        for e in entries {
            if !self.level0_resident(e.voxel >> 6i32) {
                parked.push(e);
            } else if self.get_voxel(0, e.voxel) != 0 {
                self.wear.insert(e);
            }
        }
        self.wear.park(parked);
    }

    /// Put back the parked wear of level 0 chunk `chunk`, just installed.
    pub(crate) fn unpark_wear(&mut self, chunk: IVec3) {
        for e in self.wear.unpark(chunk) {
            if self.get_voxel(0, e.voxel) != 0 {
                self.wear.insert(e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_show_from_the_first_hit_and_fade_one_at_a_time() {
        // Stone: toughness 48, three stages; a pickaxe adds 12 a hit.
        assert_eq!(wear_stage(0, 48), 0);
        assert_eq!(wear_stage(12, 48), 1);
        assert_eq!(wear_stage(24, 48), 2);
        assert_eq!(wear_stage(36, 48), 3);
        assert_eq!(faded(36, 48), 32);
        assert_eq!(faded(24, 48), 16);
        assert_eq!(faded(12, 48), 0);
        // A fade always takes something.
        for t in 1..=255u8 {
            for w in 1..=255u8 {
                assert!(faded(w, t) < w, "w {w} t {t}");
            }
        }
    }

    #[test]
    fn fades_land_within_the_jitter() {
        let d: Vec<u64> = (0..200)
            .map(|i| fade_due(1000, IVec3::new(i, -3, 7), 240))
            .collect();
        assert!(d.iter().all(|&s| (1216..=1264).contains(&s)));
        assert!(d.iter().min() != d.iter().max(), "jitter spreads them");
    }

    #[test]
    fn a_new_hit_moves_the_fade_and_dropping_forgets_it() {
        let mut l = WearLayer::default();
        let v = IVec3::new(9, -2, 70);
        l.set(v, 12, 100, 240);
        let first = l.next_due().expect("due");
        l.set(v, 24, 200, 240);
        assert_eq!(l.len(), 1);
        assert_eq!(l.get(v), 24);
        assert!(l.next_due().expect("due") > first);
        l.set(v, 0, 300, 240);
        assert!(l.is_empty());
        assert!(l.page(v >> 3).is_none());
        assert_eq!(l.next_due(), None);
    }
}
