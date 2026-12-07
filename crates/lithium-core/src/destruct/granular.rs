//! Granular settle (`destruction-math.md` §12):
//! loose material an event displaced drops down its column, then the
//! columns around the event relax until no slope is steeper than the
//! material's angle of repose plus its cohesion.
//!
//! Only voxels the event displaced and the columns around them take
//! part (out to where a 30° slope from the event's deepest point meets
//! the surface, at most [`MAX_SETTLE_MARGIN`]; up to the top of any
//! granular run that reaches the box's ceiling, within the event's
//! region), so generated slopes elsewhere are never touched. The whole settle is part of the event's
//! plan (its writes join the event's bricks, one undo step, one command),
//! computed with the rest of the job in place or on the worker: that is
//! the per-frame budget (D5). It does not animate over ticks.
//!
//! **Drop.** In each column, bottom up: a granular voxel is *loose* if
//! the voxel under it was made air by the event or is loose itself; a
//! deposited voxel (a small or granular piece the event cut loose) is
//! loose wherever it is. Loose voxels fall onto the first voxel below
//! that stays, in order; foliage standing on loose voxels goes.
//!
//! **Relax.** Column heights `h` (top supporting voxel); a granular top
//! voxel moves from `x` onto `x + j ê` (8 directions, `j <= J`) when
//! `h(x) - h(x + j ê) > A_j(ê) = max(1, floor(j |ê| tan θ) + C)`, the
//! steepest violation first. Columns the event touched (its air, its
//! deposits, the drop) and those within `J` of them start unstable; a
//! move makes its source, its target and the columns on the source's 8
//! rays within `J` unstable (nothing else can have become steeper). One sweep
//! visits the unstable columns in `(z, x)` order and moves each at most
//! once; sweeps repeat until nothing moves. Every move lowers `Σ h²` by
//! at least 2, so it ends.

use glam::IVec3;

use super::mask::{self, Mask};
use super::props::{PostTables, SETTLE_REACH};
use super::region::Region;
use super::work::Work;
use crate::consts::brick_coord;

/// Voxels below the event a dropped voxel looks for a floor (4 m); one
/// that finds none in that depth is deleted.
pub(super) const DROP_DEPTH: i32 = 64;
/// Most relax moves per event (deterministic cap).
pub const MAX_SETTLE_MOVES: u32 = 250_000;
/// Widest margin of columns around the event the settle relaxes (6 m).
pub(super) const MAX_SETTLE_MARGIN: i32 = 96;

const AIR_EVENT: u8 = 1;
const DEPOSIT: u8 = 2;
/// Event air that held a supporting voxel (not cleared foliage).
const AIR_SOLID: u8 = 4;
/// A column whose top reaches the box's ceiling: it neither gives nor
/// takes.
const CAPPED: i32 = i32::MAX;

/// The 8 horizontal directions `(dx, dz)` in their fixed order, and
/// whether each is diagonal.
const DIRS8: [(i32, i32, usize); 8] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (1, 1, 1),
    (1, -1, 1),
    (-1, 1, 1),
    (-1, -1, 1),
];

/// Reusable memory of the settle.
#[derive(Debug, Default)]
pub(crate) struct SettleScratch {
    grid: Vec<u8>,
    orig: Vec<u8>,
    flags: Vec<u8>,
    h: Vec<i32>,
    unstable: Vec<bool>,
    /// Per column (`x + n.x * z`): the flags of its voxels, or-ed.
    col_flags: Vec<u8>,
    /// Per column: dilation scratch of the relax's start set.
    near: Vec<bool>,
    /// Relax moves made.
    pub moves: u32,
    /// Voxels that fell in the drop.
    pub dropped: u32,
    /// Voxels written (changed by the settle).
    pub written: u32,
    /// The move cap was reached.
    pub capped: bool,
    /// Region-local voxels the settle emptied (a search from them finds
    /// what they held up).
    pub vacated: Vec<IVec3>,
    lo: IVec3,
    n: IVec3,
}

impl SettleScratch {
    #[inline]
    fn idx(&self, x: i32, y: i32, z: i32) -> usize {
        (y + self.n.y * (x + self.n.x * z)) as usize
    }

    /// Settle what the event displaced: `air` holds, per slot, the
    /// voxels the event made air; `deposits` the voxels (region-local,
    /// material) of pieces to re-deposit (already air in `work`).
    /// Writes the result into `work`.
    pub(super) fn run(
        &mut self,
        region: &Region,
        work: &mut Work,
        t: &PostTables,
        air: &[(usize, Mask)],
        deposits: &[(IVec3, u8)],
    ) {
        self.moves = 0;
        self.dropped = 0;
        self.written = 0;
        self.capped = false;
        self.vacated.clear();
        // The box: the event's footprint and the deposits, plus the
        // settle reach around, plus the drop depth below.
        let (mut lo, mut hi) = (IVec3::splat(i32::MAX), IVec3::splat(i32::MIN));
        let mut any_granular = !deposits.is_empty();
        // Only solid air counts: foliage an explosion clears metres away
        // displaces nothing.
        for &(slot, m) in air {
            let base = region.slot_coord(slot) * 8;
            for vi in mask::indices(&m) {
                if t.supports[region.material_at(slot, vi) as usize] {
                    let v = base + brick_coord(vi).as_ivec3();
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
        }
        for (v, _) in deposits {
            lo = lo.min(*v);
            hi = hi.max(*v);
        }
        if lo.x > hi.x {
            return;
        }
        let r = SETTLE_REACH as i32;
        let size = region.size_vox();
        // Columns as far out as a slope of the shallowest repose (30°)
        // from the event's deepest point reaches, plus the look-ahead:
        // a crater's rim slumps back that far, and a narrower box leaves
        // a cliff at its edge.
        let reach = ((hi.y - lo.y + 1) * 7 / 4 + r).min(MAX_SETTLE_MARGIN);
        let blo = (lo - IVec3::new(reach, DROP_DEPTH, reach)).max(IVec3::ZERO);
        let mut bhi = (hi + IVec3::new(reach, r, reach)).min(size - 1);
        // Granular material standing above the ceiling would be left
        // hanging over what the drop takes from under it: raise the
        // ceiling over the top of every granular run that reaches it, up
        // to the region's top.
        let mut top = bhi.y;
        for z in blo.z..=bhi.z {
            for x in blo.x..=bhi.x {
                let mut y = bhi.y;
                while y + 1 < size.y
                    && t.granular(work.material(region, IVec3::new(x, y, z)))
                    && t.granular(work.material(region, IVec3::new(x, y + 1, z)))
                {
                    y += 1;
                }
                top = top.max(y);
            }
        }
        bhi.y = (top + 1).min(size.y - 1);
        self.lo = blo;
        self.n = bhi - blo + 1;
        let cells = (self.n.x * self.n.y * self.n.z) as usize;
        self.grid.clear();
        self.grid.resize(cells, 0);
        self.flags.clear();
        self.flags.resize(cells, 0);
        self.col_flags.clear();
        self.col_flags.resize((self.n.x * self.n.z) as usize, 0);
        // Copy the box, brick by brick, a column run of up to 8 voxels at
        // a time (y is the grid's fastest axis).
        let (b0, b1) = (blo >> 3i32, bhi >> 3i32);
        for bz in b0.z..=b1.z {
            for by in b0.y..=b1.y {
                for bx in b0.x..=b1.x {
                    let slot = region.slot_of(IVec3::new(bx, by, bz));
                    let brick = work.brick(region, slot);
                    if brick.is_empty() {
                        continue;
                    }
                    let base = IVec3::new(bx, by, bz) * 8 - blo;
                    let lo3 = (-base).max(IVec3::ZERO);
                    let hi3 = (self.n - base).min(IVec3::splat(8));
                    for lz in lo3.z..hi3.z {
                        for lx in lo3.x..hi3.x {
                            let i0 = self.idx(base.x + lx, base.y + lo3.y, base.z + lz);
                            for ly in lo3.y..hi3.y {
                                let m = brick.voxels[(lx + ly * 8 + lz * 64) as usize];
                                self.grid[i0 + (ly - lo3.y) as usize] = m;
                                any_granular |= t.granular(m);
                            }
                        }
                    }
                }
            }
        }
        if !any_granular {
            return;
        }
        for &(slot, m) in air {
            let base = region.slot_coord(slot) * 8 - blo;
            for vi in mask::indices(&m) {
                let p = base + brick_coord(vi).as_ivec3();
                if p.cmpge(IVec3::ZERO).all() && p.cmplt(self.n).all() {
                    let i = self.idx(p.x, p.y, p.z);
                    let mut f = AIR_EVENT;
                    if t.supports[region.material_at(slot, vi) as usize] {
                        f |= AIR_SOLID;
                    }
                    self.flags[i] |= f;
                    self.col_flags[(p.x + self.n.x * p.z) as usize] |= f;
                }
            }
        }
        self.orig.clear();
        self.orig.extend_from_slice(&self.grid);
        for &(v, m) in deposits {
            let p = v - blo;
            let i = self.idx(p.x, p.y, p.z);
            self.grid[i] = m;
            self.flags[i] |= DEPOSIT;
            self.col_flags[(p.x + self.n.x * p.z) as usize] |= DEPOSIT;
        }
        self.drop_columns(t);
        self.relax(t);
        // Write back what changed.
        let ny = self.n.y as usize;
        for z in 0..self.n.z {
            for x in 0..self.n.x {
                let c0 = self.idx(x, 0, z);
                if self.grid[c0..c0 + ny] == self.orig[c0..c0 + ny] {
                    continue;
                }
                for y in 0..self.n.y {
                    let i = self.idx(x, y, z);
                    if self.grid[i] != self.orig[i] {
                        let v = blo + IVec3::new(x, y, z);
                        work.set(region, v, self.grid[i]);
                        self.written += 1;
                        if self.grid[i] == 0 {
                            self.vacated.push(v);
                        }
                    }
                }
            }
        }
    }

    /// The drop: loose voxels fall down their column, in order.
    fn drop_columns(&mut self, t: &PostTables) {
        let ny = self.n.y as usize;
        for z in 0..self.n.z {
            for x in 0..self.n.x {
                // Nothing in a column without event air or deposits is
                // loose.
                if self.col_flags[(x + self.n.x * z) as usize] & (AIR_EVENT | DEPOSIT) == 0 {
                    continue;
                }
                let c0 = self.idx(x, 0, z);
                let col = c0..c0 + ny;
                // Loose voxels, bottom up, from the state before the drop.
                let mut disturbed_below = false;
                let mut floor: Option<usize> = None;
                for y in 0..ny {
                    let i = col.start + y;
                    let m = self.grid[i];
                    let f = self.flags[i];
                    let loose = m != 0
                        && (f & DEPOSIT != 0
                            || (disturbed_below && (t.granular(m) || t.foliage[m as usize])));
                    if m == 0 {
                        // Air the event made carries what stands on
                        // it; air that was there before does not.
                        disturbed_below = f & AIR_EVENT != 0;
                        continue;
                    }
                    if !loose {
                        disturbed_below = false;
                        // Only what holds things up is a floor: loose
                        // material sinks through water and foliage.
                        if t.supports[m as usize] {
                            floor = Some(y + 1);
                        }
                        continue;
                    }
                    disturbed_below = true;
                    self.grid[i] = 0;
                    if t.foliage[m as usize] {
                        continue;
                    }
                    match floor {
                        Some(fy) if fy < ny => {
                            self.grid[col.start + fy] = m;
                            if fy != y {
                                self.dropped += 1;
                            }
                            floor = Some(fy + 1);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Height of column `(x, z)`: one above its top supporting voxel, 0
    /// for none, [`CAPPED`] if it reaches the box's ceiling.
    fn height(&self, t: &PostTables, x: i32, z: i32) -> i32 {
        let c0 = self.idx(x, 0, z);
        let ny = self.n.y as usize;
        if t.supports[self.grid[c0 + ny - 1] as usize] {
            return CAPPED;
        }
        (0..ny)
            .rev()
            .find(|&y| t.supports[self.grid[c0 + y] as usize])
            .map_or(0, |y| y as i32 + 1)
    }

    /// The relax sweeps.
    fn relax(&mut self, t: &PostTables) {
        let (nx, nz) = (self.n.x, self.n.z);
        let col = |x: i32, z: i32| (x + nx * z) as usize;
        let r = SETTLE_REACH as i32;
        let ny = self.n.y as usize;
        self.h.clear();
        self.unstable.clear();
        self.unstable.resize((nx * nz) as usize, false);
        self.near.clear();
        self.near.resize((nx * nz) as usize, false);
        // Only columns the event touched (its solid air, deposits, the
        // drop) and those within reach of them start unstable; a slope
        // elsewhere in the box moves only if a slump reaches it. The
        // square of reach is a dilation along x, then along z.
        for z in 0..nz {
            for x in 0..nx {
                let h = self.height(t, x, z);
                self.h.push(h);
                let c0 = self.idx(x, 0, z);
                let touched = self.col_flags[col(x, z)] & (AIR_SOLID | DEPOSIT) != 0
                    || self.grid[c0..c0 + ny] != self.orig[c0..c0 + ny];
                if touched {
                    for xx in (x - r).max(0)..=(x + r).min(nx - 1) {
                        self.near[col(xx, z)] = true;
                    }
                }
            }
        }
        for z in 0..nz {
            for x in 0..nx {
                if self.near[col(x, z)] {
                    for zz in (z - r).max(0)..=(z + r).min(nz - 1) {
                        self.unstable[col(x, zz)] = true;
                    }
                }
            }
        }
        // Each sweep scans only the span of column indices (z, x order)
        // that can hold an unstable column: the marks of the last sweep,
        // extended while marks land ahead of the cursor.
        let (mut lo, mut hi) = match self.unstable.iter().position(|&u| u) {
            Some(first) => (
                first,
                self.unstable.iter().rposition(|&u| u).unwrap_or(first),
            ),
            None => return,
        };
        loop {
            let mut moved = false;
            let (mut next_lo, mut next_hi) = (usize::MAX, 0usize);
            let mut c = lo;
            while c <= hi {
                let (x, z) = (c as i32 % nx, c as i32 / nx);
                'col: {
                    if !self.unstable[c] {
                        break 'col;
                    }
                    self.unstable[c] = false;
                    let h = self.h[c];
                    if h == 0 || h == CAPPED {
                        break 'col;
                    }
                    let top = self.idx(x, h - 1, z);
                    let m = self.grid[top];
                    if !t.granular(m) {
                        break 'col;
                    }
                    // The steepest violation (ties: direction order, then
                    // the nearest column).
                    let mut best: Option<(i32, i32, i32)> = None;
                    for &(dx, dz, diag) in &DIRS8 {
                        for j in 1..=r {
                            let (x2, z2) = (x + dx * j, z + dz * j);
                            if x2 < 0 || z2 < 0 || x2 >= nx || z2 >= nz {
                                break;
                            }
                            let h2 = self.h[col(x2, z2)];
                            if h2 == 0 || h2 == CAPPED || h2 >= self.n.y {
                                continue;
                            }
                            let allowed = t.rise[m as usize][diag][j as usize - 1] as i32;
                            let excess = h - h2 - allowed;
                            if excess > 0 && best.is_none_or(|b| excess > b.0) {
                                best = Some((excess, x2, z2));
                            }
                        }
                    }
                    let Some((_, x2, z2)) = best else {
                        break 'col;
                    };
                    if self.moves >= MAX_SETTLE_MOVES {
                        self.capped = true;
                        return;
                    }
                    self.moves += 1;
                    moved = true;
                    // Move the top voxel; foliage standing on it goes.
                    self.grid[top] = 0;
                    let mut y = h;
                    while y < self.n.y {
                        let i = self.idx(x, y, z);
                        if self.grid[i] == 0 || !t.foliage[self.grid[i] as usize] {
                            break;
                        }
                        self.grid[i] = 0;
                        y += 1;
                    }
                    let c2 = col(x2, z2);
                    let dst = self.idx(x2, self.h[c2], z2);
                    self.grid[dst] = m;
                    self.h[c2] += 1;
                    self.h[c] = self.height(t, x, z);
                    // Lowering x can only make steeper than allowed x itself
                    // and the columns that look at x: those on its 8 rays
                    // within reach. Raising x2 can only make x2 itself so
                    // (its neighbours' drops towards it shrink).
                    let mut mark = |k: usize| {
                        self.unstable[k] = true;
                        next_lo = next_lo.min(k);
                        next_hi = next_hi.max(k);
                    };
                    mark(c);
                    mark(c2);
                    for &(dx, dz, _) in &DIRS8 {
                        for j in 1..=r {
                            let (xx, zz) = (x + dx * j, z + dz * j);
                            if xx < 0 || zz < 0 || xx >= nx || zz >= nz {
                                break;
                            }
                            mark(col(xx, zz));
                        }
                    }
                    hi = hi.max(next_hi);
                }
                c += 1;
            }
            if !moved {
                return;
            }
            (lo, hi) = (next_lo, next_hi);
        }
    }
}
