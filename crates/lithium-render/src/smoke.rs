//! Fire's smoke volume on the CPU side (`look.toml` `[smoke]`;
//! `docs/systems/lighting.md` "Smoke"): where the two windows of cells
//! sit round the camera, when the GPU steps them (`passes::smoke`, about
//! [`STEP_HZ`] a second on the presentation clock) and what the burning
//! cells add at each step.
//!
//! Each level is a window of [`DIMS`] cubic cells, level 0's `cell_m`
//! metres a side and level 1's [`FAR_SCALE`] times that, stored
//! toroidally by absolute cell (a window that moves keeps its cells; the
//! bricks it uncovers are cleared, [`Smoke::clears`]) in bricks of
//! [`BRICK`] cells: a cell's index is its brick's (`x + y*16 + z*128`)
//! times 512 plus its place in the brick (`x + y*8 + z*64`), and a cell's
//! density is one f16 of a word (cells `2i` and `2i + 1`, neighbours
//! along x, share word `i`). Presentation only: nothing enters the world
//! or the simulation.
//!
//! The drift (rise and wind, the same per metre on both levels) moves
//! the cells by whole cells ([`Smoke::shift`], avoiding advection smear);
//! the fraction of a cell it has not moved them yet is carried here and
//! the cells are drawn and fed that far along ([`Smoke::offset`]). Level
//! 1's drift is level 0's in its bigger cells, so its cells stay whole
//! groups of 4^3 level 0 cells ([`Smoke::nest_offset`]).

use bytemuck::{Pod, Zeroable};
use glam::{DVec2, DVec3, IVec3, UVec3};
use lithium_core::look::SmokeLook;

use crate::flames::SmokeSource;

/// Cells per window edge of each level (powers of two: the toroidal
/// slots). WGSL twin: `SMOKE_DIMS` in `smoke_frame.wgsl`.
pub const DIMS: UVec3 = UVec3::new(128, 64, 128);
/// Cells per brick edge (the step's and the walks' unit).
pub const BRICK: u32 = 8;
/// Bricks per window edge.
pub const BRICKS: UVec3 = UVec3::new(DIMS.x / BRICK, DIMS.y / BRICK, DIMS.z / BRICK);
/// Bricks of a level.
pub const BRICKS_PER_LEVEL: u32 = BRICKS.x * BRICKS.y * BRICKS.z;
/// Cells of a level.
pub const CELLS_PER_LEVEL: u32 = DIMS.x * DIMS.y * DIMS.z;
/// Most levels (level 1 with `[smoke] far`).
pub const MAX_LEVELS: usize = 2;
/// Level 1's cells per level 0 cell edge.
pub const FAR_SCALE: f64 = 4.0;
/// Level 1 bricks per axis that level 0's window can overlap (it spans
/// `DIMS / FAR_SCALE` level 1 cells from a multiple of 2): `smoke_nest`'s
/// workgroups. WGSL twin: `SMOKE_NEST_BRICKS`.
pub const NEST_BRICKS: UVec3 = UVec3::new(
    DIMS.x / 4 / BRICK + 1,
    DIMS.y / 4 / BRICK + 1,
    DIMS.z / 4 / BRICK + 1,
);
/// Steps a second (fewer when frames are slower: a step covers the time
/// since the last one, up to [`MAX_STEP_S`]).
pub const STEP_HZ: f64 = 30.0;
/// The longest step, seconds (a hitch or a pause does not throw the
/// smoke across the window).
pub const MAX_STEP_S: f64 = 0.1;
/// Most emission entries a step (16 bytes each).
pub const MAX_ENTRIES: usize = 16384;
/// Seconds of smoke the volume may still hold after the last source went
/// out, per second of `lifetime_s` (density falls by e^-7 in that time,
/// below the step's floor).
const LIFETIMES_KEPT: f64 = 7.0;
/// Level 0 voxels per metre.
const VPM: f64 = lithium_core::consts::VOXELS_PER_METER as f64;
/// Edge of a smoke source (a coarsest flame cell), level 0 voxels.
const SOURCE_VOXELS: i32 = 1 << (crate::flames::FLAME_LEVELS - 1);

/// One word's additions at a step (the density of its two cells),
/// merged by word so the GPU adds without atomics.
///
/// WGSL twin: `SmokeEntry` in `smoke_step.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SmokeEntry {
    /// `level * CELLS_PER_LEVEL / 2` plus the word's index in its level
    /// (its cells' indices halved).
    pub word: u32,
    /// Density added to the word's even cell.
    pub lo: f32,
    /// Density added to its odd cell.
    pub hi: f32,
    /// Unused (16-byte entries).
    pub pad: u32,
}

const _: () = assert!(size_of::<SmokeEntry>() == 16);

/// Edge of level `level`'s cells, metres.
pub fn cell_m(look: &SmokeLook, level: usize) -> f64 {
    look.cell_m as f64 * if level == 0 { 1.0 } else { FAR_SCALE }
}

/// The window origin (absolute cell of its lowest corner, a multiple of
/// [`BRICK`]) of cells `cell_m` metres a side round `camera` (world
/// metres): the camera in the middle brick.
pub fn window_origin(camera: DVec3, cell_m: f64) -> IVec3 {
    let c = (camera / cell_m).floor().as_ivec3();
    let half = (DIMS / 2).as_ivec3();
    let b = BRICK as i32;
    (c - half).div_euclid(IVec3::splat(b)) * b
}

/// A cell's index in its level (absolute cell `cell`; toroidal).
pub fn cell_index(cell: IVec3) -> u32 {
    let s = cell.as_uvec3() & (DIMS - 1);
    let b = s / BRICK;
    let l = s % BRICK;
    let brick = b.x + b.y * BRICKS.x + b.z * BRICKS.x * BRICKS.y;
    brick * BRICK.pow(3) + l.x + l.y * BRICK + l.z * BRICK * BRICK
}

/// The absolute brick stored in brick slot `slot` (window-local brick
/// coordinates modulo [`BRICKS`]) of a window at `origin`.
fn brick_at(slot: UVec3, origin: IVec3) -> IVec3 {
    let ob = origin.div_euclid(IVec3::splat(BRICK as i32));
    let mask = (BRICKS - 1).as_ivec3();
    ob + ((slot.as_ivec3() - ob) & mask)
}

/// Push the bricks (`level * BRICKS_PER_LEVEL` plus the brick's index)
/// whose absolute brick changes when a window moves from `old` to `new`
/// (all of them without `old`).
fn moved_bricks(level: u32, old: Option<IVec3>, new: IVec3, out: &mut Vec<u32>) {
    for z in 0..BRICKS.z {
        for y in 0..BRICKS.y {
            for x in 0..BRICKS.x {
                let s = UVec3::new(x, y, z);
                if old.is_none_or(|o| brick_at(s, o) != brick_at(s, new)) {
                    let i = x + y * BRICKS.x + z * BRICKS.x * BRICKS.y;
                    out.push(level * BRICKS_PER_LEVEL + i);
                }
            }
        }
    }
}

/// Whether absolute cell `cell` lies in the window at `origin`.
fn in_window(origin: IVec3, cell: IVec3) -> bool {
    let w = cell - origin;
    w.cmpge(IVec3::ZERO).all() && w.cmplt(DIMS.as_ivec3()).all()
}

/// Whether level 1 cell `cell` covers level 0 cells all in level 0's
/// window at `origin0` (level 1 takes its smoke there from level 0:
/// `smoke_nest`): `cell * 4 + nest` is its first level 0 cell
/// ([`Smoke::nest_offset`]).
fn nested(origin0: IVec3, nest: IVec3, cell: IVec3) -> bool {
    let scale = FAR_SCALE as i32;
    let w = cell * scale + nest - origin0;
    w.cmpge(IVec3::ZERO).all() && w.cmple(DIMS.as_ivec3() - scale).all()
}

/// Push the additions of `input`'s sources at a step of `dt` seconds
/// into the cells of level `level` that `takes` (absolute cells), whose
/// cells lag `offset` metres behind their place, unmerged: each source
/// feeds `emit` times its burning share a second into the metre of air
/// over its flames' tips, spread over the cells its footprint overlaps
/// (mass kept on either level).
fn emit(
    look: &SmokeLook,
    level: usize,
    takes: impl Fn(IVec3) -> bool,
    offset: DVec3,
    input: &SmokeInputs<'_>,
    dt: f64,
    out: &mut Vec<SmokeEntry>,
) {
    let c = cell_m(look, level);
    let per_cell = look.emit as f64 * dt / (c * c * c);
    let side = SOURCE_VOXELS as f64 / VPM;
    for s in input.sources {
        let share = (s.burning as f64 / (SOURCE_VOXELS * SOURCE_VOXELS) as f64).min(1.0);
        let x0 = s.voxel[0] as f64 / VPM - offset.x;
        let z0 = s.voxel[2] as f64 / VPM - offset.z;
        let y = (s.voxel[1] as f64 + 1.0 + input.flame_voxels as f64) / VPM - offset.y;
        let cy = (y / c).floor() as i32;
        let cells = |a: f64| ((a / c).floor() as i32, ((a + side) / c).ceil() as i32);
        let (xa, xb) = cells(x0);
        let (za, zb) = cells(z0);
        let overlap = |i: i32, a: f64| ((i + 1) as f64 * c).min(a + side) - (i as f64 * c).max(a);
        for cz in za..zb {
            for cx in xa..xb {
                let cell = IVec3::new(cx, cy, cz);
                if !takes(cell) {
                    continue;
                }
                let add = (per_cell * share * overlap(cx, x0) * overlap(cz, z0)) as f32;
                let i = cell_index(cell);
                let odd = i & 1 == 1;
                out.push(SmokeEntry {
                    word: (level as u32 * CELLS_PER_LEVEL + i) / 2,
                    lo: if odd { 0.0 } else { add },
                    hi: if odd { add } else { 0.0 },
                    pad: 0,
                });
            }
        }
    }
}

/// Sum the entries of each word (sorted by word), keeping at most
/// [`MAX_ENTRIES`].
fn merge(entries: &mut Vec<SmokeEntry>) {
    entries.sort_unstable_by_key(|e| e.word);
    let mut n = 0;
    for i in 0..entries.len() {
        let e = entries[i];
        if n > 0 && entries[n - 1].word == e.word {
            entries[n - 1].lo += e.lo;
            entries[n - 1].hi += e.hi;
        } else {
            entries[n] = e;
            n += 1;
        }
    }
    entries.truncate(n.min(MAX_ENTRIES));
}

/// This frame's inputs.
#[derive(Debug, Clone, Copy)]
pub struct SmokeInputs<'a> {
    /// The burning cells ([`crate::flames::Flames::sources`]).
    pub sources: &'a [SmokeSource],
    /// Tallest flame, level 0 voxels (`[fire] height_voxels`).
    pub flame_voxels: u32,
    /// The camera, world metres.
    pub camera: DVec3,
    /// The prevailing wind, m/s (x, z).
    pub wind: DVec2,
    /// Presentation time, seconds.
    pub time_s: f64,
}

/// The drift carried between steps: level 0's fraction of a cell not yet
/// moved and its whole moves modulo 4, and this step's whole moves per
/// level.
#[derive(Debug, Default, Clone, Copy)]
struct Drift {
    frac: DVec3,
    sub: IVec3,
    shift: [IVec3; MAX_LEVELS],
}

impl Drift {
    /// Move by `cells` of level 0 (level 1 by a quarter of that).
    fn advance(&mut self, cells: DVec3) {
        let d = self.frac + cells;
        let whole = d.floor();
        self.frac = d - whole;
        let s0 = whole.as_ivec3();
        let scale = IVec3::splat(FAR_SCALE as i32);
        let t = self.sub + s0;
        self.shift = [s0, t.div_euclid(scale)];
        self.sub = t.rem_euclid(scale);
    }
}

/// The volume's windows, step clock and this frame's step.
#[derive(Debug, Default)]
pub struct Smoke {
    /// The look the volume was stepped under: a new cell size or far
    /// level starts it over.
    look: Option<SmokeLook>,
    /// Per level, the window's origin (absolute cell; `None`: empty, to
    /// clear whole at the next step).
    windows: [Option<IVec3>; MAX_LEVELS],
    /// Presentation time of the last step.
    last_step_s: Option<f64>,
    /// Presentation time of the last frame with a source.
    last_source_s: Option<f64>,
    /// This frame's step, seconds (`None`: no step).
    step: Option<f32>,
    /// The copy this frame's step reads (it writes the other).
    parity: u32,
    /// This frame's step's emission, merged by word.
    entries: Vec<SmokeEntry>,
    /// This frame's step's bricks to clear before it.
    clears: Vec<u32>,
    drift: Drift,
}

impl Smoke {
    /// Plan this frame under `look`: whether the volume is drawn (it may
    /// hold smoke), and if a step is due, its length, emission and
    /// clears. Off (no density or no emission) or long after the last
    /// fire it forgets everything: the next fire starts from clear
    /// windows.
    pub fn update(&mut self, look: &SmokeLook, input: &SmokeInputs<'_>) -> bool {
        self.step = None;
        self.entries.clear();
        self.clears.clear();
        let now = input.time_s;
        if !input.sources.is_empty() {
            self.last_source_s = Some(now);
        }
        let kept = look.lifetime_s as f64 * LIFETIMES_KEPT + 1.0;
        let alive = self
            .last_source_s
            .is_some_and(|t| now >= t && now - t <= kept);
        if look.density <= 0.0 || look.emit <= 0.0 || !alive {
            self.reset();
            return false;
        }
        if self
            .look
            .is_none_or(|l| l.cell_m != look.cell_m || l.far != look.far)
        {
            self.windows = [None; MAX_LEVELS];
        }
        if self.windows[0].is_none() {
            self.drift = Drift::default();
        }
        self.look = Some(*look);
        let fresh = self.windows[0].is_none();
        let dt = match self.last_step_s {
            Some(t) if !fresh => now - t,
            _ => 1.0 / STEP_HZ,
        };
        if !fresh && dt < 1.0 / STEP_HZ {
            return true;
        }
        let dt = dt.clamp(0.0, MAX_STEP_S);
        self.last_step_s = Some(now);
        self.step = Some(dt as f32);
        self.parity ^= 1;
        let w = input.wind * look.wind as f64;
        let v = DVec3::new(w.x, look.rise_m_s as f64, w.y);
        self.drift.advance(v * dt / cell_m(look, 0));
        let nest = self.drift.sub;
        for k in 0..self.levels() as usize {
            let origin = window_origin(input.camera, cell_m(look, k));
            let old = self.windows[k];
            if old != Some(origin) {
                moved_bricks(k as u32, old, origin, &mut self.clears);
            }
            self.windows[k] = Some(origin);
            let inner = self.windows[0].filter(|_| k == 1);
            let offset = self.offset(k) * cell_m(look, k);
            emit(
                look,
                k,
                |c| in_window(origin, c) && !inner.is_some_and(|o| nested(o, nest, c)),
                offset,
                input,
                dt,
                &mut self.entries,
            );
        }
        merge(&mut self.entries);
        true
    }

    /// Forget the volume (the renderer's restart, a new world).
    pub fn reset(&mut self) {
        let parity = self.parity;
        *self = Self {
            parity,
            ..Self::default()
        };
    }

    /// Levels drawn (1, or 2 with `[smoke] far`).
    pub fn levels(&self) -> u32 {
        if self.look.is_some_and(|l| l.far) {
            2
        } else {
            1
        }
    }

    /// Level `level`'s window origin (absolute cell), once stepped.
    pub fn window(&self, level: usize) -> Option<IVec3> {
        self.windows.get(level).copied().flatten()
    }

    /// This frame's step length, seconds (`None`: no step this frame).
    pub fn step(&self) -> Option<f32> {
        self.step
    }

    /// The copy this frame's step reads; it writes `1 - parity`, which
    /// the readers then read.
    pub fn parity(&self) -> u32 {
        self.parity
    }

    /// This frame's step's emission, merged by word.
    pub fn entries(&self) -> &[SmokeEntry] {
        &self.entries
    }

    /// This frame's step's bricks to clear first.
    pub fn clears(&self) -> &[u32] {
        &self.clears
    }

    /// The whole cells level `level`'s smoke drifts this step (the step
    /// reads each cell from this far behind).
    pub fn shift(&self, level: usize) -> IVec3 {
        self.drift.shift[level]
    }

    /// How far (in its cells, each axis in 0..1) level `level`'s smoke
    /// has drifted past its cells: they are drawn and fed that far along.
    pub fn offset(&self, level: usize) -> DVec3 {
        if level == 0 {
            self.drift.frac
        } else {
            (self.drift.sub.as_dvec3() + self.drift.frac) / FAR_SCALE
        }
    }

    /// Level 0 cells between level 1 cell `c`'s first level 0 cell and
    /// `c * 4` (each axis 0..4): level 1's drift is level 0's.
    pub fn nest_offset(&self) -> IVec3 {
        self.drift.sub
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(x: i32, y: i32, z: i32, burning: u32) -> SmokeSource {
        SmokeSource {
            voxel: [x, y, z],
            burning,
        }
    }

    #[test]
    fn cells_are_stored_by_brick_and_wrap_round_the_window() {
        assert_eq!(cell_index(IVec3::ZERO), 0);
        assert_eq!(cell_index(IVec3::new(1, 0, 0)), 1);
        assert_eq!(cell_index(IVec3::new(0, 1, 0)), 8);
        assert_eq!(cell_index(IVec3::new(0, 0, 1)), 64);
        assert_eq!(cell_index(IVec3::new(8, 0, 0)), 512);
        assert_eq!(cell_index(IVec3::new(0, 8, 0)), 512 * 16);
        assert_eq!(cell_index(IVec3::new(0, 0, 8)), 512 * 128);
        let d = DIMS.as_ivec3();
        assert_eq!(
            cell_index(IVec3::new(-1, 3, 5)),
            cell_index(IVec3::new(d.x - 1, 3, 5))
        );
        assert_eq!(
            cell_index(d + IVec3::new(2, 3, 4)),
            cell_index(IVec3::new(2, 3, 4))
        );
        let mut seen = vec![false; CELLS_PER_LEVEL as usize];
        for z in 0..d.z {
            for y in 0..d.y {
                for x in 0..d.x {
                    let i = cell_index(IVec3::new(x, y, z) + IVec3::new(40, -9, 7)) as usize;
                    assert!(!seen[i]);
                    seen[i] = true;
                }
            }
        }
    }

    #[test]
    fn the_window_is_snapped_to_bricks_round_the_camera() {
        let o = window_origin(DVec3::new(10.2, -3.0, 0.0), 0.5);
        assert_eq!(o % BRICK as i32, IVec3::ZERO);
        let cam = IVec3::new(20, -6, 0);
        let w = cam - o;
        let half = (DIMS / 2).as_ivec3();
        assert!(w.cmpge(half - BRICK as i32).all() && w.cmplt(half + BRICK as i32).all());
    }

    #[test]
    fn a_move_clears_only_the_bricks_it_uncovers() {
        let mut out = Vec::new();
        let o = IVec3::new(-64, 0, 16);
        moved_bricks(1, None, o, &mut out);
        assert_eq!(out.len(), BRICKS_PER_LEVEL as usize);
        assert!(out.iter().all(|&b| b / BRICKS_PER_LEVEL == 1));
        out.clear();
        moved_bricks(0, Some(o), o + IVec3::new(8, 0, -16), &mut out);
        // One slab of x bricks and two of z, overlapping in a column.
        let (bx, by, bz) = (BRICKS.x as usize, BRICKS.y as usize, BRICKS.z as usize);
        assert_eq!(out.len(), by * bz + 2 * by * bx - 2 * by);
        // A cleared brick's slot now holds a brick outside the old window.
        for &b in &out {
            let s = UVec3::new(
                b % BRICKS.x,
                b / BRICKS.x % BRICKS.y,
                b / (BRICKS.x * BRICKS.y),
            );
            let abs = brick_at(s, o + IVec3::new(8, 0, -16)) * BRICK as i32;
            let w = abs - o;
            assert!(w.cmplt(IVec3::ZERO).any() || w.cmpge(DIMS.as_ivec3()).any());
        }
    }

    #[test]
    fn emission_keeps_its_mass_on_either_level_and_merges_by_cell() {
        let look = SmokeLook::default();
        let sources = [source(0, 31, 0, 256), source(16, 31, 0, 128)];
        let mut mass = [0.0f64; 2];
        let mut out = Vec::new();
        for (k, m) in mass.iter_mut().enumerate() {
            out.clear();
            let c = cell_m(&look, k);
            let origin = window_origin(DVec3::ZERO, c);
            let input = at(0.0, &sources);
            emit(
                &look,
                k,
                |c| in_window(origin, c),
                DVec3::ZERO,
                &input,
                0.1,
                &mut out,
            );
            merge(&mut out);
            assert!(out.windows(2).all(|w| w[0].word < w[1].word));
            *m = out.iter().map(|e| (e.lo + e.hi) as f64 * c * c * c).sum();
        }
        // 2 per second a full cell's square metre, one and a half cells,
        // for a tenth of a second.
        let want = look.emit as f64 * 1.5 * 0.1;
        assert!(
            (mass[0] - want).abs() < 1e-5 && (mass[1] - want).abs() < 1e-5,
            "{mass:?}"
        );
        // Level 0's 0.5 m cells: each source over 2 x 2 cells at the tip
        // (y 31 + 1 + 16 voxels = 3 m: cell 6), pairs along x in a word.
        out.clear();
        let origin = window_origin(DVec3::ZERO, 0.5);
        let input = at(0.0, &sources);
        emit(
            &look,
            0,
            |c| in_window(origin, c),
            DVec3::ZERO,
            &input,
            0.1,
            &mut out,
        );
        assert_eq!(out.len(), 8);
        merge(&mut out);
        let words: Vec<u32> = out.iter().map(|e| e.word).collect();
        let mut want: Vec<u32> = (0..2)
            .flat_map(|z| [0, 2].map(|x| cell_index(IVec3::new(x, 6, z)) / 2))
            .collect();
        want.sort_unstable();
        assert_eq!(words, want);
        assert!(out.iter().all(|e| e.lo > 0.0 && e.hi > 0.0));
    }

    fn at(time_s: f64, sources: &[SmokeSource]) -> SmokeInputs<'_> {
        SmokeInputs {
            sources,
            flame_voxels: 16,
            camera: DVec3::ZERO,
            wind: DVec2::ZERO,
            time_s,
        }
    }

    #[test]
    fn the_drift_moves_whole_cells_and_carries_the_rest() {
        let mut d = Drift::default();
        let mut moved = [IVec3::ZERO; 2];
        for _ in 0..25 {
            d.advance(DVec3::new(0.3, 0.1, -0.7));
            for (m, s) in moved.iter_mut().zip(d.shift) {
                *m += s;
            }
        }
        // 7.5, 2.5 and -17.5 level 0 cells: whole moves and the rest.
        assert_eq!(moved[0], IVec3::new(7, 2, -18));
        assert!((d.frac - DVec3::new(0.5, 0.5, 0.5)).abs().max_element() < 1e-9);
        // Level 1 moved a quarter as far, its whole cells and the rest in
        // level 0 cells (sub) and the fraction.
        assert_eq!(moved[1], IVec3::new(1, 0, -5));
        assert_eq!(d.sub, IVec3::new(3, 2, 2));
        let total = (moved[1] * 4 + d.sub).as_dvec3() + d.frac;
        assert!((total - DVec3::new(7.5, 2.5, -17.5)).abs().max_element() < 1e-9);
    }

    #[test]
    fn steps_come_at_the_step_rate_and_stop_after_the_fire() {
        let look = SmokeLook::default();
        let fire = &[source(0, 0, 0, 256)][..];
        let mut s = Smoke::default();
        // Nothing before a fire.
        assert!(!s.update(&look, &at(0.0, &[])));
        assert!(s.update(&look, &at(1.0, fire)));
        assert_eq!(s.step(), Some((1.0 / STEP_HZ) as f32));
        assert_eq!(s.clears().len(), 2 * BRICKS_PER_LEVEL as usize);
        assert!(!s.entries().is_empty());
        let p = s.parity();
        // A frame later: too soon.
        assert!(s.update(&look, &at(1.01, fire)));
        assert_eq!(s.step(), None);
        assert!(s.entries().is_empty() && s.clears().is_empty());
        assert!(s.update(&look, &at(1.04, fire)));
        assert!((s.step().unwrap_or(0.0) - 0.04).abs() < 1e-6);
        assert!(s.clears().is_empty());
        assert_ne!(s.parity(), p);
        // A long hitch is one capped step.
        assert!(s.update(&look, &at(2.0, fire)));
        assert_eq!(s.step(), Some(MAX_STEP_S as f32));
        // The fire out: drawn while smoke may be left, then forgotten.
        assert!(s.update(&look, &at(2.0 + 8.0 * 6.0, &[])));
        assert!(!s.update(&look, &at(2.0 + 8.0 * 7.0 + 1.5, &[])));
        assert_eq!(s.window(0), None);
        // A new cell size starts over.
        assert!(s.update(&look, &at(100.0, fire)));
        let half = SmokeLook {
            cell_m: 0.25,
            ..look
        };
        assert!(s.update(&half, &at(100.001, fire)));
        assert_eq!(s.clears().len(), 2 * BRICKS_PER_LEVEL as usize);
    }

    #[test]
    fn level_1_takes_no_emission_inside_level_0s_window() {
        let look = SmokeLook::default();
        let level = |s: &Smoke, k: u32| {
            s.entries()
                .iter()
                .filter(|e| e.word / (CELLS_PER_LEVEL / 2) == k)
                .count()
        };
        // At the camera: level 0's alone (level 1 takes it from there).
        let near = &[source(0, 0, 0, 256)][..];
        let mut s = Smoke::default();
        assert!(s.update(&look, &at(1.0, near)));
        assert!(level(&s, 0) > 0);
        assert_eq!(level(&s, 1), 0);
        // 60 m out, past level 0's 32 m: level 1's alone.
        let far = &[source(60 * VPM as i32, 0, 0, 256)][..];
        let mut s = Smoke::default();
        assert!(s.update(&look, &at(1.0, far)));
        assert_eq!(level(&s, 0), 0);
        assert!(level(&s, 1) > 0);
        // Level 0's window spans whole pairs of level 1 cells (one word).
        let o = s.window(0).unwrap();
        assert!(o.x % 8 == 0 && (o.x / FAR_SCALE as i32) % 2 == 0);
        assert_eq!(NEST_BRICKS, (DIMS / FAR_SCALE as u32) / BRICK + 1);
    }
}
