//! Per-event lookup tables of the force fill (`destruction-math.md`
//! §1-§7): everything that depends only on the material registry and the
//! command, built once before the fill so the inner loop is table
//! lookups, a few integer multiplies and a compare.

use glam::{DVec3, IVec3};

use super::DestroyCommand;
use super::fixed::{Q16, isqrt, pow, q10, q16};
use super::fracture;
use super::grain::AXES;
use super::material::{Grain, MaterialPhysics, VOXEL_M};
use super::tool::TOOL_ONE;
use crate::hash::hash3;
use crate::materials::MaterialRegistry;

/// The 26 neighbour offsets in their fixed order (z, then y, then x from
/// -1 to 1, the centre skipped).
pub(super) const DIRS: [IVec3; 26] = {
    let mut out = [IVec3::ZERO; 26];
    let mut i = 0;
    let mut z = -1;
    while z <= 1 {
        let mut y = -1;
        while y <= 1 {
            let mut x = -1;
            while x <= 1 {
                if x != 0 || y != 0 || z != 0 {
                    out[i] = IVec3::new(x, y, z);
                    i += 1;
                }
                x += 1;
            }
            y += 1;
        }
        z += 1;
    }
    out
};

/// Step length class of each direction: 0 face (1 voxel), 1 edge (√2),
/// 2 corner (√3).
pub(super) const DIR_CLASS: [u8; 26] = {
    let mut out = [0u8; 26];
    let mut i = 0;
    while i < 26 {
        let d = DIRS[i];
        out[i] = (d.x.abs() + d.y.abs() + d.z.abs() - 1) as u8;
        i += 1;
    }
    out
};

/// Step lengths in Q16: 1, √2, √3 (`destruction-math.md` §2).
pub(super) const ELL_Q16: [u64; 3] = [65536, 92682, 113512];

/// Force does not enter (air, or a material that does not transmit).
pub(super) const KIND_BLOCK: u8 = 0;
/// Force passes, the voxel is never written (water).
pub(super) const KIND_TRANSMIT: u8 = 1;
/// Force passes and may break or damage the voxel.
pub(super) const KIND_BREAK: u8 = 2;

/// Confinement amplitude `α_c` (`destruction-math.md` §3).
pub(super) const CONFINEMENT: f64 = 0.4;
/// Most grained materials an event distinguishes (more are isotropic).
const MAX_GRAINED: usize = 8;
/// Cost noise amplitude of a hits tool in every material:
/// the swing's edge is ragged alike everywhere, so a material's own
/// noise does not make its crater larger (`destruction-math.md` §7a).
const HITS_NOISE: f32 = 0.3;

/// What one event's fill looks up.
#[derive(Debug, Clone)]
pub struct FillTables {
    /// Origin voxel, region-local.
    pub origin: IVec3,
    /// Tool force in Q10 (the origin's label).
    pub force: u32,
    /// Reach `R` in voxels, Q8 (`R = min(1.5 F, 8 m)`).
    pub reach_q8: u64,
    /// Event seed (noise).
    pub seed: u32,
    /// Global voxel of region-local `(0, 0, 0)` (noise is keyed by
    /// global coordinates).
    pub region_min: IVec3,
    /// `KIND_*` per material.
    pub kind: [u8; 256],
    /// Whether a damaged (not broken) voxel keeps propagating: halo wider
    /// than one voxel.
    pub halo: [bool; 256],
    /// Whether force continues out of the material into conducting ones.
    pub conducts: [bool; 256],
    /// Whether the material counts as a confining neighbour (it
    /// transmits and conducts: solids and water, not air or foliage).
    pub confines: [bool; 256],
    /// Break threshold `T` in Q10, at least 1.
    pub thresh: [u32; 256],
    /// Brittleness in Q16.
    pub brittle: [u64; 256],
    /// Noise amplitude `η` in Q16.
    pub noise: [u64; 256],
    /// Force kept per step out of each material, per step class, Q16.
    pub decay: [[u64; 3]; 256],
    /// Entry cost per material and direction before the per-voxel factors
    /// (`ℓ/16 · H' · D · β`), Q26 force units.
    pub dir_cost: Vec<[u64; 26]>,
    /// Grain table index per material (`u8::MAX` isotropic).
    pub grain: [u8; 256],
    /// Whether the material counts for grain inference.
    pub grained: [bool; 256],
    /// Anisotropy `a(d, g)` per grained material, grain axis and
    /// direction, Q16.
    pub aniso: Vec<[[u64; 26]; 13]>,
    /// Confinement `κ(n)` for `n` solid neighbours, Q16.
    pub kappa: [u64; 27],
    /// Fracture cell edge in voxels per material (0: no fracture;
    /// `destruction-math.md` §3a).
    pub fracture_cell: [u16; 256],
    /// Entry-cost factor on a fracture cell wall per material, Q16.
    pub fracture_weak: [u64; 256],
    /// Seed of the fracture cells ([`crate::WorldConfig::fracture_seed`]).
    pub fracture_seed: u32,
    /// Whether any material weakens its cell walls (otherwise the fill
    /// never looks at cells).
    pub any_fracture: bool,
    /// A hits tool (`ToolParams::power`): every breakable material's
    /// entry cost is `1 / strength` per metre, so the swing reaches as
    /// far into rock as into dirt, and wear decides what breaks.
    pub hits: bool,
    /// A hits tool: the wear points a full hit adds to each material.
    pub wear_hit: [u8; 256],
    /// Each id's toughness.
    pub tough: [u8; 256],
}

impl FillTables {
    /// Build the tables for `cmd` against `materials`; `region_min` is the
    /// global voxel of the region's local origin.
    pub fn new(materials: &MaterialRegistry, cmd: &DestroyCommand, region_min: IVec3) -> Self {
        let t_dir = cmd.dir.as_dvec3();
        let t_len = t_dir.length();
        let bias = cmd.tool.bias as f64 / TOOL_ONE as f64;
        let mut beta = [Q16; 26];
        if t_len > 0.0 {
            for (b, d) in beta.iter_mut().zip(DIRS) {
                let d = d.as_dvec3();
                let cos = d.dot(t_dir) / (d.length() * t_len);
                *b = q16(1.0 + bias * (1.0 - cos) * 0.5);
            }
        }
        let mut t = FillTables {
            origin: cmd.origin - region_min,
            force: cmd.force,
            // R = min(1.5 F, 8 m) in voxels, Q8: F_q10 * 1.5 * 16 * 256 / 1024.
            reach_q8: (cmd.force as u64 * 6).min(8 * 16 * 256),
            seed: cmd.seed,
            region_min,
            kind: [KIND_BLOCK; 256],
            halo: [false; 256],
            conducts: [false; 256],
            confines: [false; 256],
            thresh: [u32::MAX; 256],
            brittle: [0; 256],
            noise: [0; 256],
            decay: [[0; 3]; 256],
            dir_cost: vec![[0; 26]; 256],
            grain: [u8::MAX; 256],
            grained: [false; 256],
            aniso: Vec::new(),
            kappa: [0; 27],
            fracture_cell: [0; 256],
            fracture_weak: [Q16; 256],
            fracture_seed: 0,
            any_fracture: false,
            hits: cmd.tool.hits(),
            wear_hit: [0; 256],
            tough: [1; 256],
        };
        for (n, k) in t.kappa.iter_mut().enumerate() {
            *k = q16(1.0 + CONFINEMENT * (n as f64 / 26.0 - 0.5));
        }
        for id in 0..=255u8 {
            let i = id as usize;
            let p: &MaterialPhysics = materials.physics(id);
            if id == 0 || !p.transmits {
                continue;
            }
            let strength =
                cmd.tool.strength[p.tool_class().index()].max(1) as f64 / TOOL_ONE as f64;
            // A hits tool reaches roughly as far into every breakable
            // material; hardness is expressed by toughness instead, and
            // wear does not soften a voxel.
            let wears = t.hits && p.breakable();
            let drain = if wears { 1.0 } else { p.drain.max(0.0) as f64 } / strength;
            t.kind[i] = if p.breakable() {
                KIND_BREAK
            } else {
                KIND_TRANSMIT
            };
            t.tough[i] = p.toughness.max(1);
            if wears {
                t.wear_hit[i] = cmd.tool.wear_per_hit(p.tool_class());
            }
            // A hits tool's halo is one voxel in every material, so the
            // swing's edge is the same everywhere too.
            let halo_m = if wears { VOXEL_M } else { p.halo_m() };
            t.halo[i] = !wears && p.halo > VOXEL_M;
            t.conducts[i] = p.conducts;
            t.confines[i] = p.conducts;
            t.thresh[i] = q10(drain * halo_m as f64).max(1);
            t.brittle[i] = q16(p.brittleness.clamp(0.0, 1.0) as f64);
            let noise = if wears { HITS_NOISE } else { p.noise };
            t.noise[i] = q16(noise.clamp(0.0, 0.999) as f64);
            // Nor does it fade faster in one material than another.
            let lambda = if wears {
                1.0
            } else {
                (p.decay_per_m as f64).clamp(0.0, 1.0)
            };
            for (c, &ell) in ELL_Q16.iter().enumerate() {
                t.decay[i][c] = q16(pow(lambda, ell as f64 / Q16 as f64 / 16.0)).min(Q16);
            }
            let base_q26 = drain / 16.0 * (1u64 << 26) as f64;
            for (d, cost) in t.dir_cost[i].iter_mut().enumerate() {
                let ell = ELL_Q16[DIR_CLASS[d] as usize];
                *cost = ((((base_q26 as u64) * ell) >> 16) * beta[d]) >> 16;
            }
            t.fracture_cell[i] = fracture::cell_voxels(p.fracture_cell_m);
            if t.fracture_cell[i] > 0 {
                t.fracture_weak[i] = q16(p.fracture_weak.clamp(0.0, 1.0) as f64).min(Q16);
                t.any_fracture |= t.fracture_weak[i] < Q16;
            }
            if let Grain::Inferred { along, across } = p.grain {
                t.grained[i] = true;
                if t.aniso.len() < MAX_GRAINED {
                    t.grain[i] = t.aniso.len() as u8;
                    t.aniso.push(aniso_table(along as f64, across as f64));
                }
            }
        }
        t
    }

    /// The same tables with fracture cells seeded by `seed`.
    pub fn with_fracture_seed(mut self, seed: u32) -> Self {
        self.fracture_seed = seed;
        self
    }

    /// Whether natural voxels of `material` weaken their cell walls.
    #[inline]
    pub fn weakens(&self, material: u8) -> bool {
        self.fracture_weak[material as usize] < Q16
    }

    /// The fracture factor of local voxel `v` of `material` with piece
    /// colour `colour`, Q16, from scratch (`fracture_weak` on a cell
    /// wall of a natural voxel, else 1): the reference the fill's
    /// per-brick cache must match.
    pub fn fracture_factor(&self, v: IVec3, material: u8, colour: u8) -> u64 {
        if colour != 0 || !self.weakens(material) {
            return Q16;
        }
        let s = self.fracture_cell[material as usize];
        if fracture::cell_at(self.fracture_seed, s, self.region_min + v).on_wall(s) {
            self.fracture_weak[material as usize]
        } else {
            Q16
        }
    }

    /// The cost of entering a voxel of `to` with multiplier `mult` along
    /// `d` from a voxel of `from` (grain axis `axis` of the entered
    /// brick): its own cost, or across a seam (two different non-zero
    /// piece colours) the weaker of the two materials' costs.
    #[inline]
    #[allow(clippy::too_many_arguments)] // the fill's inner loop: plain values, no struct
    pub fn edge_cost(
        &self,
        from: u8,
        from_colour: u8,
        to: u8,
        to_colour: u8,
        d: usize,
        axis: u8,
        mult: u64,
    ) -> u32 {
        let c = self.cost(to, d, axis, mult);
        if from_colour != 0 && to_colour != 0 && from_colour != to_colour {
            c.min(self.cost(from, d, axis, mult))
        } else {
            c
        }
    }

    /// Per-voxel cost multiplier `κ(n) ν(v)` in Q16 for local voxel `v`
    /// with `n` solid neighbours (`destruction-math.md` §3).
    #[inline]
    pub fn mult(&self, v: IVec3, material: u8, n_solid: u8) -> u64 {
        let g = self.region_min + v;
        let xi = hash3(self.seed, g.x, g.y, g.z) as u64;
        let eta = self.noise[material as usize];
        let nu = (Q16 - eta) + ((2 * eta * xi) >> 32);
        (self.kappa[n_solid as usize] * nu) >> 16
    }

    /// Cost in Q10 of entering a voxel of `material` (grain axis `axis`,
    /// multiplier `mult`) along direction `d` (at least 1).
    #[inline]
    pub fn cost(&self, material: u8, d: usize, axis: u8, mult: u64) -> u32 {
        let mut c = self.dir_cost[material as usize][d];
        let g = self.grain[material as usize];
        if g != u8::MAX {
            c = (c * self.aniso[g as usize][axis as usize][d]) >> 16;
        }
        (((c * mult) >> 32) as u32).max(1)
    }

    /// The label a voxel of `from_material` with label `f` gives its
    /// neighbour along direction `d` at entry cost `cost`.
    #[inline]
    pub fn transfer(&self, f: u32, cost: u32, from_material: u8, d: usize) -> u32 {
        let left = f.saturating_sub(cost) as u64;
        ((left * self.decay[from_material as usize][DIR_CLASS[d] as usize]) >> 16) as u32
    }

    /// Whether force goes from a propagating voxel `from` (material
    /// `from_m`) into a neighbour of material `to_m`: a non-conducting
    /// material (foliage) passes force only to other non-conducting
    /// voxels, so a blast clears the grass and leaves around it but
    /// the meadow does not carry force into the ground. The origin (the
    /// charge itself) passes force everywhere.
    #[inline]
    pub fn passes(&self, from_m: u8, to_m: u8, from: IVec3) -> bool {
        self.conducts[from_m as usize] || !self.conducts[to_m as usize] || from == self.origin
    }

    /// The falloff factor at local voxel `v` in Q16:
    /// `max(0, 1 - |v - o| / R)` with an exact integer distance.
    #[inline]
    pub fn falloff(&self, v: IVec3) -> u64 {
        let d = (v - self.origin).as_i64vec3();
        let d2 = (d.x * d.x + d.y * d.y + d.z * d.z) as u64;
        let dist_q8 = isqrt(d2 << 16);
        if self.reach_q8 == 0 || dist_q8 >= self.reach_q8 {
            0
        } else {
            Q16 - (dist_q8 << 16) / self.reach_q8
        }
    }
}

/// `a(d, g) = k_par (d·g)^2 + k_perp (1 - (d·g)^2)` for every axis and
/// direction, Q16.
fn aniso_table(along: f64, across: f64) -> [[u64; 26]; 13] {
    let mut out = [[0; 26]; 13];
    for (k, a) in AXES.iter().enumerate() {
        let g = a.as_dvec3().normalize();
        for (j, d) in DIRS.iter().enumerate() {
            let d: DVec3 = d.as_dvec3().normalize();
            let c = d.dot(g);
            let c2 = c * c;
            out[k][j] = q16(along * c2 + across * (1.0 - c2));
        }
    }
    out
}
