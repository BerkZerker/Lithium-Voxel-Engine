//! The sway's per-frame integer inputs ([`SwayParams`]): built once per
//! frame from the wind and the pack's settings, uploaded as the WGSL
//! `SwayUniform`, and the displacement every tracer computes from them
//! (`docs/systems/wind-math.md` §8).

use bytemuck::{Pod, Zeroable};
use glam::IVec2;

use super::gusts::{MAX_SWAY_EMITTERS, SwayEmitter, pick};
use super::noise::{ONE, Q, lattice12, octave12, smooth12};
use super::{
    MAX_DISPLACEMENT, SwayClass, SwayColumn, SwayCurve, SwaySettings, amplitude_byte,
    pack_amplitudes,
};
use crate::consts::VOXELS_PER_METER;
use crate::hash::hash_u32;
use crate::wind::WindField;

/// Salt of the swing phase noise's seed.
const PHASE_SALT: u32 = 0x5EED_5A7E;

/// Salt of the per brick column phase jitter's seed.
const JITTER_SALT: u32 = 0x7A5E_B1AD;

/// The per-frame inputs of the sway, all integers, so the CPU raycast and
/// the GPU compute the same displacements bit for bit. Built once per
/// frame by [`SwayParams::new`]; the renderer uploads the same value.
///
/// WGSL twin: `SwayUniform` in `common.wgsl` (352 bytes; the
/// world group's `u_sway`, binding 16, and the rewrite's binding 6).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct SwayParams {
    /// Unit direction the wind pushes towards this frame (x, z), Q14:
    /// the settings' turned by the slow cycle's veer.
    pub dir_x: i32,
    /// See `dir_x`.
    pub dir_z: i32,
    /// Gust lattice edge, level 0 voxels.
    pub gust_scale: u32,
    /// Gust noise seed (`WindSettings::noise_seeds`).
    pub gust_seed: u32,
    /// Gust scroll offset: whole cells.
    pub gust_cell_x: i32,
    /// See `gust_cell_x`.
    pub gust_cell_z: i32,
    /// Gust scroll offset: fraction of a cell, Q12.
    pub gust_frac_x: i32,
    /// See `gust_frac_x`.
    pub gust_frac_z: i32,
    /// Turbulence lattice edge, level 0 voxels (even).
    pub turb_scale: u32,
    /// Seed of the turbulence's x noise.
    pub turb_seed: u32,
    /// Seed of the turbulence's z noise (sampled half a cell over).
    pub turb_seed2: u32,
    /// Seed of the swings' phase noise.
    pub phase_seed: u32,
    /// Turbulence scroll offset: whole cells.
    pub turb_cell_x: i32,
    /// See `turb_cell_x`.
    pub turb_cell_z: i32,
    /// Turbulence scroll offset: fraction of a cell, Q12.
    pub turb_frac_x: i32,
    /// See `turb_frac_x`.
    pub turb_frac_z: i32,
    /// The trees' phase noise lattice edge, level 0 voxels.
    pub tree_phase_scale: u32,
    /// The trees' swing phase this frame, Q16 turns.
    pub tree_phase: u32,
    /// Blade amplitude at a full gust noise, Q4 level 0 voxels.
    pub blade_gust: i32,
    /// Blade amplitude at a full turbulence noise, Q4 voxels.
    pub blade_turb: i32,
    /// `floor(2^28 / (H * 64))` for the blade profile height `H` (level 0
    /// voxels).
    pub blade_height_r: i32,
    /// Largest blade displacement per axis, level 0 voxels.
    pub blade_max: i32,
    /// Tree amplitude at a full gust noise, Q4 voxels.
    pub tree_gust: i32,
    /// Tree amplitude at a full turbulence noise, Q4 voxels.
    pub tree_turb: i32,
    /// Tree swing amplitude, Q4 voxels.
    pub tree_swing: i32,
    /// `floor(2^28 / (H * 64))` for the tree profile height.
    pub tree_height_r: i32,
    /// Largest tree displacement per axis, level 0 voxels.
    pub tree_max: i32,
    /// [`SwayParams::FLAG_ON`]: some amplitude is not zero.
    pub flags: u32,
    /// The blade profile height `H * 64` (level 0 voxels, Q6): heights
    /// above it bend fully.
    pub blade_height_q6: i32,
    /// The tree profile height, Q6 level 0 voxels.
    pub tree_height_q6: i32,
    /// The blade profile's curve: 0 linear, 1 quadratic ([`SwayCurve`]).
    pub blade_curve: u32,
    /// The tree profile's curve.
    pub tree_curve: u32,
    /// Leaf flutter amplitude at a full swing of its phase, Q4 level 0
    /// voxels.
    pub flutter_amp: i32,
    /// The flutter's phase this frame, Q16 turns.
    pub flutter_phase: u32,
    /// Seed of the flutter's phase per brick column.
    pub flutter_seed: u32,
    /// Blade swing amplitude (the base sway every blade has), Q4 voxels.
    pub blade_swing: i32,
    /// The blades' swing phase this frame, Q16 turns.
    pub blade_phase: u32,
    /// The blades' phase noise lattice edge, level 0 voxels.
    pub blade_phase_scale: u32,
    /// Phase jitter per brick column, Q12 turns: blades in the low 16
    /// bits, trees in the high 16.
    pub jitter: u32,
    /// Seed of the per brick column phase jitter.
    pub jitter_seed: u32,
    /// Grass shimmer: albedo swing of blades and shimmer ground, Q12
    /// (shading only, never a displacement; 0 in calm air).
    pub shimmer: i32,
    /// Distance at which the shimmer starts, centimetres.
    pub shimmer_from_cm: u32,
    /// Distance from which the shimmer is full, centimetres.
    pub shimmer_full_cm: u32,
    /// Each class's amplitude gain at level 1, Q4 (16 = 1): blades in the
    /// low 16 bits, trees in the high 16.
    pub level1_gain: u32,
    /// Phase jitter per level 1 brick column, Q12 turns: blades in the
    /// low 16 bits, trees in the high 16.
    pub jitter1: u32,
    /// The shimmer's phase this frame, Q16 turns.
    pub shimmer_phase: u32,
    /// The shimmer's patch edge (one phase per patch), level 0 voxels.
    pub shimmer_cell: u32,
    /// The blade profile height at level 1, Q6 level 0 voxels
    /// (`blade_height_q6` at level 0).
    pub blade_height1_q6: i32,
    /// `floor(2^28 / blade_height1_q6)`.
    pub blade_height1_r: i32,
    /// The tree profile height at level 1, Q6 level 0 voxels.
    pub tree_height1_q6: i32,
    /// `floor(2^28 / tree_height1_q6)`.
    pub tree_height1_r: i32,
    /// The axis leaves flutter along ([`SwayParams::flutter_axis`]): the
    /// settings' direction rounded per axis to -1, 0 or 1, without the
    /// cycle's veer (a turning axis would rewrite every leaf brick).
    pub flutter_axis_x: i32,
    /// See `flutter_axis_x`.
    pub flutter_axis_z: i32,
    /// How many of `emitters` are live.
    pub emitter_count: u32,
    /// Last frame's `flutter_phase` (the motion vectors move a leaf by
    /// its flutter's change). Set by the renderer as it uploads; 0 here.
    pub flutter_phase_prev: u32,
    /// Last frame's `flutter_amp` (see `flutter_phase_prev`).
    pub flutter_amp_prev: i32,
    /// The strongest local emitters this frame (`gusts.rs`).
    pub emitters: [SwayEmitter; MAX_SWAY_EMITTERS],
}

const _: () = assert!(size_of::<SwayParams>() == 352);

/// Salt of the flutter's phase seed.
const FLUTTER_SALT: u32 = 0xF1A7_7E25;

/// A level 1 gain in Q4 (16 = 1), clamped to 0..=4.
fn gain_q4(g: f32) -> u32 {
    (g.clamp(0.0, 4.0) as f64 * 16.0).round() as u32
}

/// Q4 of `v`, clamped to an `i8` amplitude.
fn q4(v: f64) -> i32 {
    (v * 16.0).round().clamp(0.0, 127.0) as i32
}

/// The profile height of a class with height `height_m`, Q6 level 0
/// voxels, and its constant `floor(2^28 / height)`.
fn height_q6(height_m: f32) -> (i32, i32) {
    let h = (height_m as f64 * VOXELS_PER_METER as f64)
        .round()
        .clamp(1.0, 512.0) as i32;
    (h * 64, (1 << 28) / (h * 64))
}

/// A Q12 octave offset fraction from the wind's `f32` one.
fn frac_q12(f: f32) -> i32 {
    ((f as f64 * ONE as f64) as i32).clamp(0, ONE - 1)
}

impl SwayParams {
    /// Flag: the sway is drawn (some amplitude is not zero).
    pub const FLAG_ON: u32 = 1;

    /// No sway: every displacement is zero.
    pub const OFF: Self = Self {
        dir_x: 1 << 14,
        dir_z: 0,
        gust_scale: 1,
        gust_seed: 0,
        gust_cell_x: 0,
        gust_cell_z: 0,
        gust_frac_x: 0,
        gust_frac_z: 0,
        turb_scale: 2,
        turb_seed: 0,
        turb_seed2: 0,
        phase_seed: 0,
        turb_cell_x: 0,
        turb_cell_z: 0,
        turb_frac_x: 0,
        turb_frac_z: 0,
        tree_phase_scale: 1,
        tree_phase: 0,
        blade_gust: 0,
        blade_turb: 0,
        blade_height_r: 1,
        blade_max: 1,
        tree_gust: 0,
        tree_turb: 0,
        tree_swing: 0,
        tree_height_r: 1,
        tree_max: 1,
        flags: 0,
        blade_height_q6: 64,
        tree_height_q6: 64,
        blade_curve: 0,
        tree_curve: 0,
        flutter_amp: 0,
        flutter_phase: 0,
        flutter_seed: 0,
        blade_swing: 0,
        blade_phase: 0,
        blade_phase_scale: 1,
        jitter: 0,
        jitter_seed: 0,
        shimmer: 0,
        shimmer_from_cm: 0,
        shimmer_full_cm: 1,
        level1_gain: 16 | (16 << 16),
        jitter1: 0,
        shimmer_phase: 0,
        shimmer_cell: 8,
        blade_height1_q6: 64,
        blade_height1_r: 1,
        tree_height1_q6: 64,
        tree_height1_r: 1,
        flutter_axis_x: 1,
        flutter_axis_z: 0,
        emitter_count: 0,
        flutter_phase_prev: 0,
        flutter_amp_prev: 0,
        emitters: [SwayEmitter {
            cx: 0,
            cz: 0,
            radius: 1,
            kind: 0,
            blade: 0,
            tree: 0,
            dir_x: 0,
            dir_z: 0,
        }; MAX_SWAY_EMITTERS],
    };

    /// The sway of `wind` at presentation time `time_s` (the world clock
    /// plus the frame's fraction of a step) with the pack's `settings`:
    /// the wind's global terms with its slow cycle
    /// ([`WindField::now`]) and its strongest emitters.
    pub fn new(wind: &WindField, settings: &SwaySettings, time_s: f64) -> Self {
        let s = &wind.settings;
        let now = wind.now(time_s);
        let d = now.direction;
        let [g, t] = wind.octave_offsets(time_s);
        let seeds = s.noise_seeds();
        let (sg, st, s0) = (now.gust as f64, now.turbulence as f64, now.speed as f64);
        let base = s.direction();
        let axis = |v: f32| (((v as f64 * 16384.0).round() as i32 + 8192) >> 14).clamp(-1, 1);
        let b = &settings.blade;
        let tr = &settings.tree;
        let turns = |period_s: f32| {
            ((time_s / period_s.max(0.1) as f64).rem_euclid(1.0) * 65536.0) as u32 & 0xFFFF
        };
        let cell = |m: f32| ((m as f64 * VOXELS_PER_METER as f64).round() as u32).clamp(1, 65535);
        let jitter_q12 =
            |j: f32| ((j.clamp(0.0, 1.0) as f64 * ONE as f64).round() as u32).min(ONE as u32);
        let flutter_period = settings.flutter_period_s.max(0.1) as f64;
        let flutter_phase = ((time_s / flutter_period).rem_euclid(1.0) * 65536.0) as u32 & 0xFFFF;
        let (bh, br) = height_q6(b.height_m);
        let (th, trr) = height_q6(tr.height_m);
        let (bh1, br1) = height_q6(b.level1_height_m);
        let (th1, tr1) = height_q6(tr.level1_height_m);
        let mut p = Self {
            dir_x: (d.x as f64 * 16384.0).round() as i32,
            dir_z: (d.y as f64 * 16384.0).round() as i32,
            gust_scale: s.gust_cell_voxels().clamp(1, 65535),
            gust_seed: seeds[0],
            gust_cell_x: g.cell[0],
            gust_cell_z: g.cell[1],
            gust_frac_x: frac_q12(g.frac[0]),
            gust_frac_z: frac_q12(g.frac[1]),
            turb_scale: s.turbulence_cell_voxels().clamp(2, 65534),
            turb_seed: seeds[1],
            turb_seed2: seeds[2],
            phase_seed: hash_u32(s.seed ^ PHASE_SALT),
            turb_cell_x: t.cell[0],
            turb_cell_z: t.cell[1],
            turb_frac_x: frac_q12(t.frac[0]),
            turb_frac_z: frac_q12(t.frac[1]),
            tree_phase_scale: cell(tr.swing_cell_m),
            tree_phase: turns(tr.swing_period_s),
            blade_gust: q4(b.gust_voxels_per_ms as f64 * sg),
            blade_turb: q4(b.turbulence_voxels_per_ms as f64 * st),
            blade_height_r: br,
            blade_max: (b.max_voxels as i32).clamp(1, MAX_DISPLACEMENT),
            tree_gust: q4(tr.gust_voxels_per_ms as f64 * sg),
            tree_turb: q4(tr.turbulence_voxels_per_ms as f64 * st),
            tree_swing: q4(tr.swing_voxels_per_ms as f64 * s0),
            tree_height_r: trr,
            tree_max: (tr.max_voxels as i32).clamp(1, MAX_DISPLACEMENT),
            flags: 0,
            blade_height_q6: bh,
            tree_height_q6: th,
            blade_curve: (b.curve == SwayCurve::Quadratic) as u32,
            tree_curve: (tr.curve == SwayCurve::Quadratic) as u32,
            flutter_amp: q4(settings.flutter_voxels_per_ms as f64 * (st + 0.25 * s0)),
            flutter_phase,
            flutter_seed: hash_u32(s.seed ^ FLUTTER_SALT),
            blade_swing: q4(b.swing_voxels_per_ms as f64 * s0),
            blade_phase: turns(b.swing_period_s),
            blade_phase_scale: cell(b.swing_cell_m),
            jitter: jitter_q12(b.phase_jitter) | (jitter_q12(tr.phase_jitter) << 16),
            jitter_seed: hash_u32(s.seed ^ JITTER_SALT),
            shimmer: 0,
            shimmer_from_cm: (settings.shimmer_from_m.max(0.0) * 100.0).round() as u32,
            shimmer_full_cm:
                ((settings.shimmer_full_m.max(settings.shimmer_from_m) * 100.0).round() as u32)
                    .max((settings.shimmer_from_m.max(0.0) * 100.0).round() as u32 + 1),
            level1_gain: gain_q4(b.level1_gain) | (gain_q4(tr.level1_gain) << 16),
            jitter1: jitter_q12(b.level1_phase_jitter) | (jitter_q12(tr.level1_phase_jitter) << 16),
            shimmer_phase: turns(settings.shimmer_period_s),
            shimmer_cell: cell(settings.shimmer_cell_m),
            blade_height1_q6: bh1,
            blade_height1_r: br1,
            tree_height1_q6: th1,
            tree_height1_r: tr1,
            flutter_axis_x: axis(base.x),
            flutter_axis_z: axis(base.y),
            emitter_count: 0,
            flutter_phase_prev: 0,
            flutter_amp_prev: 0,
            emitters: Self::OFF.emitters,
        };
        p.emitter_count = pick(
            &wind.emitters,
            time_s * crate::clock::STEPS_PER_SECOND as f64,
            b.gust_voxels_per_ms,
            tr.gust_voxels_per_ms,
            &mut p.emitters,
        );
        if p.blade_swing != 0 {
            p.shimmer = (settings.shimmer.clamp(0.0, 1.0) as f64 * ONE as f64).round() as i32;
        }
        let any = [
            p.blade_gust,
            p.blade_turb,
            p.tree_gust,
            p.tree_turb,
            p.tree_swing,
            p.flutter_amp,
            p.blade_swing,
        ]
        .iter()
        .any(|&a| a != 0);
        if any || p.emitter_count > 0 {
            p.flags = Self::FLAG_ON;
        }
        p
    }

    /// Whether any displacement can be non-zero.
    #[inline]
    pub fn is_on(&self) -> bool {
        self.flags & Self::FLAG_ON != 0
    }

    /// The amplitudes at level 0 voxel column `(x, z)` for a brick column
    /// of level `lod`: blade x, blade z, tree x, tree z, Q4 level 0
    /// voxels, packed one signed byte each ([`unpack_amplitude`](super::unpack_amplitude)). Level
    /// 1 takes its own phase jitter and gains. What `sway_field.wgsl`
    /// writes per brick column (at its centre column).
    pub fn amplitudes(&self, x: i32, z: i32, lod: u8) -> u32 {
        let g = octave12(
            self.gust_seed,
            x,
            z,
            self.gust_scale as i32,
            [self.gust_cell_x, self.gust_cell_z],
            [self.gust_frac_x, self.gust_frac_z],
        );
        let tcell = [self.turb_cell_x, self.turb_cell_z];
        let tfrac = [self.turb_frac_x, self.turb_frac_z];
        let ts = self.turb_scale as i32;
        let t1 = octave12(self.turb_seed, x, z, ts, tcell, tfrac);
        let half = ts >> 1;
        let t2 = octave12(self.turb_seed2, x + half, z + half, ts, tcell, tfrac);
        let jit = self.jitter_blend(x, z, lod);
        let jq = if lod == 1 { self.jitter1 } else { self.jitter };
        let osc_b = self.swing_osc(
            x,
            z,
            self.blade_phase,
            self.blade_phase_scale,
            (jit * (jq & 0xFFFF)) >> 8,
        );
        let osc_t = self.swing_osc(
            x,
            z,
            self.tree_phase,
            self.tree_phase_scale,
            (jit * (jq >> 16)) >> 8,
        );
        let along_b = ((self.blade_gust * g) >> Q) + ((self.blade_swing * osc_b) >> Q);
        let along_t = ((self.tree_gust * g) >> Q) + ((self.tree_swing * osc_t) >> Q);
        let mut bx = ((along_b * self.dir_x) >> 14) + ((self.blade_turb * t1) >> Q);
        let mut bz = ((along_b * self.dir_z) >> 14) + ((self.blade_turb * t2) >> Q);
        let mut tx = ((along_t * self.dir_x) >> 14) + ((self.tree_turb * t1) >> Q);
        let mut tz = ((along_t * self.dir_z) >> 14) + ((self.tree_turb * t2) >> Q);
        for e in &self.emitters[..(self.emitter_count as usize).min(MAX_SWAY_EMITTERS)] {
            let [pbx, pbz, ptx, ptz] = e.push(x, z);
            (bx, bz, tx, tz) = (bx + pbx, bz + pbz, tx + ptx, tz + ptz);
        }
        if lod == 1 {
            // Level 1's gains (Q4; 16 leaves the amplitude as it is).
            let (gb, gt) = (
                (self.level1_gain & 0xFFFF) as i32,
                (self.level1_gain >> 16) as i32,
            );
            return pack_amplitudes([
                (bx * gb) >> 4,
                (bz * gb) >> 4,
                (tx * gt) >> 4,
                (tz * gt) >> 4,
            ]);
        }
        pack_amplitudes([bx, bz, tx, tz])
    }

    /// The phase jitter of the level `lod` brick column centred on level 0
    /// voxel column `(x, z)`, Q12 in `[0, 4096)`: the jitter lattice at
    /// its centre blended with its eight neighbours' (weights 1 2 1 per
    /// axis), the blend's spread around the middle scaled by 8/3 back to
    /// one lattice value's. Neighbouring patches then swing nearly in step
    /// for smoother continuity across adjacent patches, while the patches
    /// keep the spread `phase_jitter` asks for.
    fn jitter_blend(&self, x: i32, z: i32, lod: u8) -> u32 {
        let s = 8 << lod;
        let mut sum = 0;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let w = (2 - dx * dx) * (2 - dz * dz);
                sum += w * lattice12(self.jitter_seed, x + dx * s, z + dz * s);
            }
        }
        // (sum / 16 - 2048) * 8 / 3, as (sum - 16 * 2048) / 6.
        let dev = sum - 16 * 2048;
        (2048 + ((dev * 683) >> 12)).clamp(0, ONE - 1) as u32
    }

    /// A class's swing at level 0 voxel column `(x, z)`, Q12 in
    /// `[-1, 1]`: a smoothed triangle wave of the frame's phase `phase`
    /// plus a phase from the low-frequency noise of edge `scale` (one turn
    /// over its range) plus `jitter` (Q16 turns, the brick column's own).
    fn swing_osc(&self, x: i32, z: i32, phase: u32, scale: u32, jitter: u32) -> i32 {
        let ph = octave12(self.phase_seed, x, z, scale as i32, [0, 0], [0, 0]);
        let phase = phase
            .wrapping_add(((ph + ONE) as u32) << 3)
            .wrapping_add(jitter)
            & 0xFFFF;
        let tri = (phase as i32 - 32768).abs();
        2 * smooth12((tri >> 3).min(ONE - 1)) - ONE
    }

    /// The leaf flutter of level 0 brick column `(bx, bz)` (absolute
    /// level brick coordinates) this frame: -1, 0 or 1 voxel along the
    /// flutter axis ([`SwayParams::flutter_axis`]); the brick column's
    /// phase is a hash of it, so neighbouring columns flutter out of
    /// step. WGSL twin: `sway_flutter` in `common.wgsl`.
    pub fn flutter(&self, bx: i32, bz: i32) -> i32 {
        if self.flutter_amp == 0 {
            return 0;
        }
        let psi = (lattice12(self.flutter_seed, bx, bz) as u32) << 4;
        let phase = self.flutter_phase.wrapping_add(psi) & 0xFFFF;
        let tri = (phase as i32 - 32768).abs();
        let osc = 2 * smooth12((tri >> 3).min(ONE - 1)) - ONE;
        ((self.flutter_amp * osc + (1 << 15)) >> 16).clamp(-1, 1)
    }

    /// The axis a leaf flutters along: the settings' direction rounded to
    /// whole voxels per axis (each -1, 0 or 1).
    pub fn flutter_axis(&self) -> IVec2 {
        IVec2::new(self.flutter_axis_x, self.flutter_axis_z)
    }

    /// The displacement (level `lod` voxels, x and z) of class `class` at
    /// level voxel height `y` (the same space as `col.ground`) in the
    /// brick column whose field is `col`: at most the class's largest and
    /// at most the height above the ground per axis.
    pub fn displacement(&self, class: SwayClass, lod: u8, col: &SwayColumn, y: i32) -> IVec2 {
        let l1 = lod == 1;
        let (shift, r, top, max, curve) = match class {
            SwayClass::Blade => (
                0,
                if l1 {
                    self.blade_height1_r
                } else {
                    self.blade_height_r
                },
                if l1 {
                    self.blade_height1_q6
                } else {
                    self.blade_height_q6
                },
                self.blade_max,
                self.blade_curve,
            ),
            SwayClass::Tree | SwayClass::Flutter | SwayClass::FlutterB => (
                16,
                if l1 {
                    self.tree_height1_r
                } else {
                    self.tree_height_r
                },
                if l1 {
                    self.tree_height1_q6
                } else {
                    self.tree_height_q6
                },
                self.tree_max,
                self.tree_curve,
            ),
        };
        let a = col.amps >> shift;
        let (ax, az) = (amplitude_byte(a, 0) * 64, amplitude_byte(a, 8) * 64);
        let h0 = (y - col.ground).clamp(0, 1 << 14) << (6 + lod);
        let hn = (h0.min(top) * r) >> 16;
        let wq = if curve == 0 { hn } else { (hn * hn) >> Q };
        let l = lod as i32;
        let half = 1 << (21 + l);
        // No further than the height above the ground, so every voxel stays
        // within a voxel of the one below (a steep profile, as level 1's
        // blades, would otherwise lift a blade off its foot).
        let m = ((max + (1 << l) - 1) >> l).min((y - col.ground).max(0));
        let u = IVec2::new(
            ((ax * wq + half) >> (22 + l)).clamp(-m, m),
            ((az * wq + half) >> (22 + l)).clamp(-m, m),
        );
        // Leaves flutter a level 0 voxel on top (nothing at coarser
        // levels, where it rounds away).
        let f = match class {
            SwayClass::Flutter => col.flutter,
            SwayClass::FlutterB => -col.flutter,
            _ => 0,
        };
        if f == 0 || lod != 0 {
            return u;
        }
        (u + self.flutter_axis() * f).clamp(
            IVec2::splat(-MAX_DISPLACEMENT),
            IVec2::splat(MAX_DISPLACEMENT),
        )
    }
}
