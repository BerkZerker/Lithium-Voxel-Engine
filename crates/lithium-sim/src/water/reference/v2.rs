//! The reference dam break of the water core: the dam scene's 12 m stone
//! box with its 1.5 m by 2 m reservoir, the dam removed by a command, run
//! through the whole simulation tick (bodies, columns, fall streams; no
//! rules). Its 600-tick core digest is pinned in a test and printed by
//! `lithium --water-report`, verifying bit-identical determinism across
//! 1, 2, 4 and 8 threads and across x86_64 and ARM64.

use std::time::Instant;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::materials::{AIR, MaterialRegistry};
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit, World};
use lithium_gen::ChunkBuilder;

use crate::rule::RuleRegistry;
use crate::water::config::WaterConfig;
use crate::water::core::FluidParams;
use crate::water::{FILL, WaterSim};
use crate::{SimConfig, SimError, Simulation};

/// The reference's materials: air, stone, water (ids 0, 1, 2).
const MATERIALS: &str = r#"
[[material]]
name = "air"

[[material]]
name = "stone"
albedo = [0.42, 0.43, 0.46]

[[material]]
name = "water"
albedo = [0.08, 0.22, 0.4]
flags = ["liquid", "translucent"]
[material.physics]
density = 1000.0
flows = true
"#;
const STONE: u8 = 1;
const WATER: u8 = 2;

/// The box's open inside, voxels: 12 m by 4 m tall by 2 m.
const INSIDE: (IVec3, IVec3) = (IVec3::new(-96, 0, -16), IVec3::new(96, 64, 16));
/// The reservoir: 1.5 m long, 2 m deep, the box's width.
const RESERVOIR: (IVec3, IVec3) = (IVec3::new(-96, 0, -16), IVec3::new(-72, 32, 16));
/// The dam, four voxels thick at the reservoir's face.
const DAM: (IVec3, IVec3) = (IVec3::new(-72, 0, -16), IVec3::new(-68, 64, 16));
/// The stone shell around the inside, voxels (open at the top).
const SHELL: i32 = 4;
/// Ticks before the dam opens: the chunks come into reach and the
/// reservoir becomes a body.
const WARM_TICKS: u64 = 20;

/// What [`dam_break`] measured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoreDamBreak {
    /// The core's digest (bodies, columns, streams) after the last tick.
    pub hash: u64,
    /// Bodies at the end.
    pub bodies: u32,
    /// Water steps and substeps the columns ran.
    pub steps: u64,
    /// Substeps (the CFL count per step, summed).
    pub substeps: u64,
    /// The first tick after the dam opened from which nothing moved, if
    /// the water came to rest.
    pub rest_tick: Option<u64>,
    /// The fill the core, the still voxels and the ledger hold, before
    /// and after (equal: the core conserved the water).
    pub mass: (i64, i64),
    /// Wall milliseconds of the ticks after the dam opened, and the
    /// slowest one.
    pub ms: f64,
    /// The slowest tick, wall milliseconds.
    pub max_ms: f64,
}

/// The reference world: stone below `y = 0` and the shell, the box's
/// inside open, the reservoir's water behind the dam.
fn world() -> World {
    let mut w = World::new(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(4, 3, 2),
        max_trace_distance: f32::INFINITY,
    }]));
    w.materials =
        MaterialRegistry::from_toml(MATERIALS).expect("the reference's material table parses");
    let (lo, hi) = INSIDE;
    let shell = (lo - SHELL, IVec3::new(hi.x + SHELL, hi.y, hi.z + SHELL));
    let boxes = [
        (shell.0, shell.1, STONE),
        (lo, hi, AIR),
        (RESERVOIR.0, RESERVOIR.1, WATER),
        (DAM.0, DAM.1, STONE),
    ];
    let mut b = ChunkBuilder::new();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let (clo, chi) = (c * 64, c * 64 + 64);
        b.fill(if clo.y < 0 { STONE } else { AIR });
        for &(lo, hi, m) in &boxes {
            let (lo, hi) = (lo.max(clo) - clo, hi.min(chi) - clo);
            for z in lo.z..hi.z {
                for y in lo.y..hi.y {
                    for x in lo.x..hi.x {
                        b.set(x as u32, y as u32, z as u32, m);
                    }
                }
            }
        }
        w.insert_packed(0, c, &b.pack())
            .expect("the reference window holds its own chunks");
    }
    w
}

/// The water the reference stands for: still voxels in the box, the
/// core's fill and the ledger.
fn mass(w: &World, sim: &Simulation) -> i64 {
    let water = sim.water();
    let (lo, hi) = INSIDE;
    let mut q = water.core().fill() + water.ledger().total();
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                // The body's balance already counts every written voxel.
                // A prior flow snapshot may still cover a just-snapped
                // voxel; presentation ownership must not subtract it.
                if w.get_voxel(0, v) == WATER {
                    q += FILL as i64;
                }
            }
        }
    }
    q
}

/// Run the reference dam break with the water core's water settings
/// `params` for `ticks` ticks of 20 Hz after the dam opens, on a pool of
/// `threads` threads.
pub fn dam_break(
    params: &FluidParams,
    threads: usize,
    ticks: u64,
) -> Result<CoreDamBreak, SimError> {
    let mut w = world();
    let config = SimConfig {
        seed: 3,
        water: WaterConfig::default(),
        ..Default::default()
    };
    let mut sim = Simulation::new(config, RuleRegistry::new(), threads)?;
    sim.water = WaterSim::new(config.water, &w.materials);
    if let Some(f) = sim.water.core_mut().fluids_mut().of_mut(WATER) {
        f.params = *params;
    }
    sim.attach(&mut w);
    sim.set_anchors(&[Anchor::new(DVec3::new(0.0, 1.0, 0.0), 48.0)]);
    let spt = sim.state().config().steps_per_tick();
    let tick = |w: &mut World, sim: &mut Simulation| {
        sim.tick(w);
        w.clock.step += spt;
    };
    for _ in 0..WARM_TICKS {
        tick(&mut w, &mut sim);
    }
    let before = mass(&w, &sim);
    let m = |v: IVec3| v.as_dvec3() / 16.0;
    let open = Edit::Box {
        min: m(DAM.0),
        max: m(DAM.1),
        material: AIR,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&open)))
        .expect("the reference's dam is inside its world");
    let (mut steps, mut substeps, mut rest_tick) = (0u64, 0u64, None);
    let (mut ms, mut max_ms) = (0f64, 0f64);
    for t in 0..ticks {
        let start = Instant::now();
        tick(&mut w, &mut sim);
        let dt = start.elapsed().as_secs_f64() * 1000.0;
        ms += dt;
        max_ms = max_ms.max(dt);
        let core = sim.water().core();
        let st = core.stats();
        steps += st.columns.steps as u64;
        substeps += st.columns.substeps as u64;
        match (core.is_at_rest(), rest_tick) {
            (true, None) => rest_tick = Some(t),
            (false, Some(_)) => rest_tick = None,
            _ => {}
        }
    }
    let core = sim.water().core();
    Ok(CoreDamBreak {
        hash: core.digest(),
        bodies: core.stats().bodies,
        steps,
        substeps,
        rest_tick,
        mass: (before, mass(&w, &sim)),
        ms,
        max_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pinned 600-tick digest `lithium --water-report` prints for the
    /// water core (verified bit-identical across 1/2/4/8 workers and
    /// across x86_64 and ARM64, with exact mass conservation).
    const CORE_DAM_BREAK_600: u64 = 0x3dd8_a3d0_7ff2_cdec;

    #[test]
    fn the_v2_dam_break_is_pinned_and_does_not_depend_on_threads() {
        let p = FluidParams::default();
        let a = dam_break(&p, 1, 600).expect("pool");
        let b = dam_break(&p, 3, 600).expect("pool");
        assert_eq!(a.mass.0, a.mass.1, "the dam break keeps its water");
        assert!(a.rest_tick.is_some(), "the dam break comes to rest");
        assert_eq!(a.hash, b.hash, "1 and 3 threads");
        assert_eq!(
            a,
            CoreDamBreak {
                ms: a.ms,
                max_ms: a.max_ms,
                ..b
            }
        );
        assert_eq!(a.hash, CORE_DAM_BREAK_600, "{:#018x}", a.hash);
    }
}
