//! The scene harness of `tests/water_scenes.rs`: a scene's world, its
//! events as commands, the mass, the checks and one run of a scene on the
//! water core.

use glam::{IVec3, UVec3, Vec3};
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::object::{ObjectState, pack_dense};
use lithium_core::{BrickRefKind, CommandKind, Edit, FixedEdit, ObjectId, Session, World};
use lithium_core::{
    consts::brick_index_v,
    materials::AIR,
    testutil::mat::{STONE, WATER},
};
use lithium_gen::ChunkBuilder;
use lithium_sim::water::core::StageMs;
use lithium_sim::water::scenes::{Area, Expect, SceneEvent, SceneMat, WaterScene};
use lithium_sim::water::{FILL, WaterConfig, WaterSim};
use lithium_sim::{SimConfig, Simulation};

use crate::common::*;

/// Clock steps per tick at 20 ticks a second.
const SPT: u32 = 6;
/// Ticks per world second.
const TPS: u64 = lithium_sim::water::scenes::TICKS_PER_SECOND;

/// The simulated chunks of the window: x and z -128..192, y -64..128.
const SIM: Area = (IVec3::new(-128, -64, -128), IVec3::new(192, 128, 192));

fn mat(m: SceneMat) -> u8 {
    match m {
        SceneMat::Air => AIR,
        SceneMat::Solid => STONE,
        SceneMat::Water => WATER,
    }
}

/// The scene painted at the origin of a 7x5x7 window, on stone ground
/// (top y 0) everywhere outside its bounds, so water thrown out of the
/// scene lands and is counted. Chunks the bounds miss are uniform.
fn world(scene: &WaterScene) -> World {
    // `SCENE_WINDOW`: chunks a side in x and z (7; wider for the far
    // scene).
    let n = std::env::var("SCENE_WINDOW")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7);
    let mut w = empty_world(UVec3::new(n, 5, n));
    let (blo, bhi) = scene.bounds;
    let mut b = ChunkBuilder::new();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let (clo, chi) = (c * 64, c * 64 + 64);
        b.fill(if clo.y < 0 { STONE } else { AIR });
        if clo.cmplt(bhi).all() && chi.cmpgt(blo).all() {
            let mut put = |lo: IVec3, hi: IVec3, m: u8| {
                let (lo, hi) = (lo.max(clo) - clo, hi.min(chi) - clo);
                for z in lo.z..hi.z {
                    for y in lo.y..hi.y {
                        for x in lo.x..hi.x {
                            b.set(x as u32, y as u32, z as u32, m);
                        }
                    }
                }
            };
            put(blo, bhi, AIR);
            for &(lo, hi, m) in &scene.build {
                put(lo, hi, mat(m));
            }
        }
        w.insert_packed(0, c, &b.pack()).expect("insert");
    }
    w
}

fn sim_of(s: &Session) -> &Simulation {
    s.ticks_as::<Simulation>().expect("the simulation")
}

/// Issue one scene event; a block's object id is returned.
fn issue(w: &mut World, e: SceneEvent) -> Option<ObjectId> {
    let m = |v: IVec3| v.as_dvec3() / 16.0;
    let edit = match e {
        SceneEvent::Box { lo, hi, mat: k } => Edit::Box {
            min: m(lo),
            max: m(hi),
            material: mat(k),
        },
        SceneEvent::Ball { centre, radius } => Edit::Sphere {
            center: (centre.as_dvec3() + 0.5) / 16.0,
            radius: radius as f32 / 16.0,
            material: WATER,
        },
        SceneEvent::Block {
            centre2,
            size,
            velocity_cm_s,
            ..
        } => {
            let packed = pack_dense(|v| if v.cmplt(size).all() { STONE } else { AIR });
            let mut state = ObjectState::at(centre2.as_dvec3() / 32.0, IVec3::ZERO);
            state.velocity = velocity_cm_s.as_vec3() / 100.0;
            return Some(w.add_object(&packed, state).expect("room for the object"));
        }
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&edit)))
        .expect("scene command");
    None
}

/// The level 0 bricks overlapping `area`.
fn bricks(area: Area) -> impl Iterator<Item = IVec3> {
    let (lo, hi): (IVec3, IVec3) = (area.0 >> 3, (area.1 - 1) >> 3);
    (lo.z..=hi.z).flat_map(move |z| {
        (lo.y..=hi.y).flat_map(move |y| (lo.x..=hi.x).map(move |x| IVec3::new(x, y, z)))
    })
}

/// Fill of the still water voxels in `area` (each full; a body's level
/// is in the core's fill): bricks without water are skipped whole.
fn still_fill(w: &World, area: Area) -> i64 {
    let (lo, hi) = area;
    let mut q = 0;
    for gb in bricks(area) {
        let r = w.brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()));
        let voxels = match r.kind() {
            BrickRefKind::Empty => continue,
            BrickRefKind::Uniform(m) if m != WATER => continue,
            BrickRefKind::Uniform(_) => None,
            BrickRefKind::Pool(i) => Some(&w.bricks.get(i).voxels),
        };
        for i in 0..512 {
            let v = gb * 8 + IVec3::new(i as i32 & 7, (i as i32 >> 3) & 7, i as i32 >> 6);
            let wet = voxels.is_none_or(|vx| vx[i] == WATER);
            // The flow snapshot is presentation state from the previous
            // completion. A voxel just snapped into a body may still
            // appear in it until the next tick. The core's body balance
            // already accounts for every written voxel; subtracting a
            // snapshot overlap reports a false one-tick mass loss.
            if wet && v.cmpge(lo).all() && v.cmplt(hi).all() {
                q += FILL as i64;
            }
        }
    }
    q
}

/// The world's loaded window (still water a body spreads may leave the
/// simulated chunks: its balance counts it wherever it is).
fn window(w: &World) -> Area {
    let (lo, hi) = w.levels[0]
        .window_coords()
        .fold((IVec3::MAX, IVec3::MIN), |(lo, hi), c| {
            (lo.min(c), hi.max(c))
        });
    (lo * 64, hi * 64 + 64)
}

/// The water the simulation stands for in the world's window: still
/// voxels, the core's bodies, columns and streams, plus
/// what the ledger counts as gone (so it changes only when a ball or a
/// box of water is placed).
fn mass(w: &World, sim: &Simulation) -> i64 {
    let water = sim.water();
    water.core().fill() + water.ledger().total() + still_fill(w, window(w))
}

/// The parts of [`mass`], for `SCENE_DRIFT`.
fn parts(w: &World, sim: &Simulation) -> String {
    let water = sim.water();
    format!(
        "core {} (columns {}, {} bodies) still {} ledger {:?}",
        water.core().fill(),
        water.core().column_fill(),
        water.core().bodies().count(),
        still_fill(w, window(w)),
        water.ledger()
    )
}

/// `SCENE_SECTION=z,x0,x1,y0,y1`: a side view of the slice `z` at the
/// end, every second voxel ('#' solid, '~' still water, 'o' moving water,
/// '.' air), top row first.
fn section(w: &World, water: &WaterSim, spec: &str) {
    let v: Vec<i32> = spec.split(',').filter_map(|s| s.parse().ok()).collect();
    let [z, x0, x1, y0, y1] = v[..] else {
        panic!("SCENE_SECTION=z,x0,x1,y0,y1");
    };
    for y in (y0..y1).rev().step_by(2) {
        let row: String = (x0..x1)
            .step_by(2)
            .map(|x| {
                let p = IVec3::new(x, y, z);
                match w.get_voxel(0, p) {
                    _ if water.is_owned(p) => 'o',
                    WATER => '~',
                    AIR => '.',
                    _ => '#',
                }
            })
            .collect();
        println!("    {y:>4} {row}");
    }
}

/// Whether voxel `v` holds water: still, or moving in the core.
fn wet(w: &World, water: &WaterSim, v: IVec3) -> bool {
    w.get_voxel(0, v) == WATER || water.is_owned(v)
}

/// Water voxels in `area`.
fn wet_count(w: &World, water: &WaterSim, (lo, hi): Area) -> u32 {
    let mut n = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                n += wet(w, water, IVec3::new(x, y, z)) as u32;
            }
        }
    }
    n
}

/// The top water voxel's y of each wet column of `area`.
fn surfaces(w: &World, water: &WaterSim, (lo, hi): Area) -> Vec<i32> {
    let mut out = Vec::new();
    for z in lo.z..hi.z {
        for x in lo.x..hi.x {
            if let Some(y) = (lo.y..hi.y)
                .rev()
                .find(|&y| wet(w, water, IVec3::new(x, y, z)))
            {
                out.push(y);
            }
        }
    }
    out
}

/// The surface most of `area`'s wet columns share (the highest of the
/// most common): a body's level, which a stray drop on a wall does not
/// move. `None` when dry.
fn surface(w: &World, water: &WaterSim, area: Area) -> Option<i32> {
    let mut s = surfaces(w, water, area);
    s.sort_unstable();
    s.chunk_by(|a, b| a == b)
        .max_by_key(|run| (run.len(), run[0]))
        .map(|run| run[0])
}

/// Highest minus lowest surface over `area` (0 when dry).
fn spread(w: &World, water: &WaterSim, area: Area) -> i32 {
    let s = surfaces(w, water, area);
    match (s.iter().max(), s.iter().min()) {
        (Some(a), Some(b)) => a - b,
        _ => 0,
    }
}

/// `SCENE_FLUID=name=value,...`: overrides the water core's fluid settings
/// over the defaults.
fn fluid_params(s: &mut Simulation) {
    let Ok(spec) = std::env::var("SCENE_FLUID") else {
        return;
    };
    let Some(fl) = s.water_core_mut().fluids_mut().of_mut(WATER) else {
        return;
    };
    for kv in spec.split(',').filter(|kv| !kv.is_empty()) {
        let (k, v) = kv.split_once('=').expect("SCENE_FLUID: NAME=VALUE");
        fl.params
            .set(k, v)
            .unwrap_or_else(|e| panic!("SCENE_FLUID: {e}"));
    }
}

/// When a scene came to rest.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Rest {
    /// Nothing ever moved.
    #[default]
    Never,
    /// World seconds after the last disturbance.
    After(f32),
    /// Still moving at the end.
    Moving,
}

impl std::fmt::Display for Rest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Rest::Never => write!(f, "never moved"),
            Rest::After(s) => write!(f, "{s:.2}"),
            Rest::Moving => write!(f, "-"),
        }
    }
}

/// One run of a scene.
#[derive(Debug, Clone, Default)]
pub struct Run {
    /// Water ms per tick (tick and steps) from the first event on.
    pub ms: Vec<f32>,
    pub peak_tiles: u32,
    pub peak_bodies: u32,
    pub peak_streams: u32,
    pub rest: Rest,
    /// The lake's highest minus lowest surface at the end (voxels).
    pub level_spread: i32,
    /// Water voxels in the lake's box at the end.
    pub lake_water: u32,
    /// Fill units the scene gained or lost other than by its events.
    pub drift: i64,
    /// The world's state hash at the end.
    pub hash: u64,
    /// The water's digest at the end.
    pub digest: u64,
    /// Each check of the scene: `None` passed, `Some(why)` failed.
    pub checks: Vec<(Expect, Option<String>)>,
    /// The water core's bodies at the end, a line each (the first eight).
    pub bodies: Vec<String>,
    /// The water core's stage milliseconds summed over the measured ticks,
    /// and its body refreshes, snaps and wakes over them.
    pub stages: StageMs,
    /// The stages of each measured tick (as `ms`).
    pub tick_stages: Vec<StageMs>,
    pub refreshes: u64,
    pub snaps: u64,
    pub wakes: u64,
    pub traced: u64,
    /// The columns' water steps and substeps over the measured ticks.
    pub steps: u64,
    pub substeps: u64,
}

impl Run {
    /// The stage breakdown of the slowest 1 % of the measured ticks (the
    /// p99 tail), one line: ms per tick in each stage, and `other` the
    /// tick's time outside them (stream traces and landings).
    pub fn slow_line(&self) -> String {
        let n = self.ms.len().min(self.tick_stages.len());
        let mut idx: Vec<usize> = (0..n).collect();
        idx.sort_by(|&a, &b| self.ms[b].total_cmp(&self.ms[a]).then(a.cmp(&b)));
        let k = n.div_ceil(100).max(1).min(n.max(1));
        let mut s = [0f32; 11];
        for &i in idx.iter().take(k) {
            let t = &self.tick_stages[i];
            let v = [
                t.bodies, t.intake, t.rebuild, t.links, t.layout, t.copy, t.solve, t.upkeep, t.snap,
            ];
            for (j, x) in v.iter().enumerate() {
                s[j] += x;
            }
            s[9] += self.ms[i] - v.iter().sum::<f32>();
            s[10] += self.ms[i];
        }
        let k = k as f32;
        format!(
            "slowest {} ticks, ms/tick: total {:.2}: bodies {:.2} intake {:.2} rebuild {:.2} links {:.2} layout {:.2} copy {:.2} solve {:.2} upkeep {:.2} snap {:.2} other {:.2}",
            k,
            s[10] / k,
            s[0] / k,
            s[1] / k,
            s[2] / k,
            s[3] / k,
            s[4] / k,
            s[5] / k,
            s[6] / k,
            s[7] / k,
            s[8] / k,
            s[9] / k
        )
    }

    /// The stage breakdown per measured tick, one line.
    pub fn stages_line(&self) -> String {
        let n = self.ms.len().max(1) as f32;
        let s = &self.stages;
        format!(
            "ms/tick: bodies {:.2} intake {:.2} rebuild {:.2} links {:.2} layout {:.2} copy {:.2} solve {:.2} upkeep {:.2} snap {:.2} flow {:.2}; {} substeps in {} steps; per tick {:.2} refreshes; {} snaps, {} wakes, {} arcs traced",
            s.bodies / n,
            s.intake / n,
            s.rebuild / n,
            s.links / n,
            s.layout / n,
            s.copy / n,
            s.solve / n,
            s.upkeep / n,
            s.snap / n,
            s.flow / n,
            self.substeps,
            self.steps,
            self.refreshes as f32 / n,
            self.snaps,
            self.wakes,
            self.traced
        )
    }
}

impl Run {
    /// Mean, p99 and max of `v`.
    pub fn stat(v: &[f32]) -> (f32, f32, f32) {
        if v.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        let mut s = v.to_vec();
        s.sort_by(f32::total_cmp);
        let mean = s.iter().sum::<f32>() / s.len() as f32;
        let p99 = s[((s.len() * 99) / 100).min(s.len() - 1)];
        (mean, p99, s[s.len() - 1])
    }

    /// "passed/all" and the failed checks' labels.
    pub fn checks_cell(&self) -> String {
        let failed: Vec<&str> = self
            .checks
            .iter()
            .filter(|c| c.1.is_some())
            .map(|c| c.0.label())
            .collect();
        let n = self.checks.len();
        if failed.is_empty() {
            format!("{n}/{n}")
        } else {
            format!("{}/{n} ({})", n - failed.len(), failed.join(", "))
        }
    }
}

/// The checks that need every tick: dry areas and arrivals.
struct Watch {
    /// Per check: the first tick it saw water (dry areas and arrivals).
    first: Vec<Option<u64>>,
}

impl Watch {
    fn sample(&mut self, scene: &WaterScene, w: &World, water: &WaterSim, t: u64) {
        for (x, first) in scene.expect.iter().zip(&mut self.first) {
            if first.is_some() {
                continue;
            }
            if let Expect::Dry { area } | Expect::Arrives { area, .. } = *x
                && wet_count(w, water, area) > 0
            {
                *first = Some(t);
            }
        }
    }
}

/// The end-of-run verdict on `x` (`first`: when it first saw water).
fn verdict(x: &Expect, first: Option<u64>, w: &World, water: &WaterSim) -> Option<String> {
    let top = |a: Area| surface(w, water, a);
    match *x {
        Expect::Level { area, tol } => match (top(area), spread(w, water, area)) {
            (None, _) => Some("dry".to_owned()),
            (Some(_), s) => (s > tol).then(|| format!("spread {s}")),
        },
        Expect::Dry { .. } => first.map(|t| format!("water at tick {t}")),
        Expect::Wet { area, min } => {
            let n = wet_count(w, water, area);
            (n < min).then(|| format!("{n} voxels"))
        }
        Expect::SameLevel { a, b, tol } => match (top(a), top(b)) {
            (Some(p), Some(q)) if (p - q).abs() <= tol => None,
            (p, q) => Some(format!("surfaces {p:?} and {q:?}")),
        },
        Expect::Surface { area, y, tol } => match top(area) {
            Some(s) if (s - y).abs() <= tol => None,
            s => Some(format!("surface {s:?}")),
        },
        Expect::Arrives {
            earliest, latest, ..
        } => match first {
            Some(t) if (earliest..=latest).contains(&t) => None,
            t => Some(format!("arrived at tick {t:?}")),
        },
    }
}

/// Run `scene` with `water` on `threads` until it rests or `max_s` world
/// seconds after its last disturbance.
pub fn run_scene(scene: &WaterScene, water: WaterConfig, threads: usize, max_s: u64) -> Run {
    let mut w = world(scene);
    let mut s = sim(
        &mut w,
        SimConfig {
            seed: 3,
            water,
            ..Default::default()
        },
        threads,
    );
    // The test reads the water between steps: its step runs inline.
    s.set_water_off_frame(false);
    fluid_params(&mut s);
    let mut session = Session::new(PhysicsSettings::default());
    session.ticks = Some(Box::new(s));
    // A second for the chunks around the anchor to thaw; still water
    // painted at rest does not move.
    session.advance(&mut w, 20 * SPT);
    let trace = std::env::var("SCENE_TRACE").is_ok();
    let tick_trace = std::env::var("SCENE_TRACE").is_ok_and(|v| v == "tick");
    let drift_every = std::env::var("SCENE_DRIFT").is_ok();
    let bodies_every = std::env::var("SCENE_BODIES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0);
    let last = scene.settle_from;
    let start = scene.events.first().map_or(0, |e| e.0);
    let mut run = Run::default();
    let mut watch = Watch {
        first: vec![None; scene.expect.len()],
    };
    let mut base = mass(&w, sim_of(&session));
    let (mut last_drift, mut prev_parts) = (0, String::new());
    let (mut rest_at, mut moved) = (0, false);
    let mut pushed: Vec<(ObjectId, Vec3, u64)> = Vec::new();
    let mut sec = (0f32, 0f32, 0u32, 0u32, 0u32, (0u32, 0u32, 0u32));
    for t in 0..=(last + max_s * TPS) {
        let due: Vec<SceneEvent> = scene
            .events
            .iter()
            .filter(|e| e.0 == t)
            .map(|e| e.1)
            .collect();
        let adds = due.iter().any(|e| {
            !matches!(
                e,
                SceneEvent::Box {
                    mat: SceneMat::Air,
                    ..
                } | SceneEvent::Block { .. }
            )
        });
        if adds {
            run.drift += mass(&w, sim_of(&session)) - base;
        }
        for e in due {
            if let (
                Some(id),
                SceneEvent::Block {
                    velocity_cm_s,
                    push_ticks,
                    ..
                },
            ) = (issue(&mut w, e), e)
                && push_ticks > 0
            {
                pushed.push((id, velocity_cm_s.as_vec3() / 100.0, t + push_ticks));
            }
        }
        for &(id, v, until) in &pushed {
            if t < until
                && let Some(o) = w.objects.get_mut(id)
            {
                o.state.velocity = Vec3::new(v.x, o.state.velocity.y, v.z);
            }
        }
        session.advance(&mut w, SPT);
        let sim = sim_of(&session);
        let water = sim.water();
        if adds {
            base = mass(&w, sim);
        } else if drift_every {
            let d = mass(&w, sim) - base;
            let now = parts(&w, sim);
            if std::env::var("SCENE_PARTS").is_ok() && t % 20 == 0 {
                println!("    PARTS tick {t}: {now}");
            }
            if d != last_drift {
                println!("    {} tick {t}: drift {d}", scene.name);
                println!("      before: {prev_parts}");
                println!("      after:  {now}");
                // Still water the columns also hold (counted once only).
                let mut both = Vec::new();
                for gb in bricks(SIM) {
                    let r = w.brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()));
                    if matches!(r.kind(), BrickRefKind::Empty) {
                        continue;
                    }
                    for i in 0..512 {
                        let v = gb * 8 + IVec3::new(i & 7, (i >> 3) & 7, i >> 6);
                        if both.len() < 6 && w.get_voxel(0, v) == WATER && water.is_owned(v) {
                            both.push(v);
                        }
                    }
                }
                println!("      still and moving: {both:?}");
                last_drift = d;
            }
            assert_eq!(d, 0, "{}: mass drift at tick {t}", scene.name);
            prev_parts = now;
        }
        let core = water.core();
        let cs = *core.stats();
        let n = (cs.awake_tiles + cs.streams) as usize;
        run.peak_tiles = run.peak_tiles.max(cs.awake_tiles);
        run.peak_bodies = run.peak_bodies.max(cs.bodies);
        run.peak_streams = run.peak_streams.max(cs.streams);
        let ms = cs.tick_ms;
        if t >= start {
            run.ms.push(ms);
            run.tick_stages.push(cs.stages);
            let (a, b) = (&mut run.stages, cs.stages);
            a.bodies += b.bodies;
            a.intake += b.intake;
            a.rebuild += b.rebuild;
            a.links += b.links;
            a.layout += b.layout;
            a.copy += b.copy;
            a.solve += b.solve;
            a.upkeep += b.upkeep;
            a.snap += b.snap;
            a.flow += b.flow;
            run.steps += cs.columns.steps as u64;
            run.substeps += cs.columns.substeps as u64;
            run.refreshes += cs.refreshed as u64;
            run.snaps += cs.columns.snapped as u64;
            run.wakes += cs.columns.woken as u64;
            run.traced += cs.traced as u64;
        }
        watch.sample(scene, &w, water, t);
        if let Some(every) = bodies_every
            && t % every == 0
        {
            // `SCENE_BODIES=N`: every N ticks, each body's level and
            // outlets, the columns' fill and what evaporated.
            let list: Vec<String> = core
                .bodies()
                .filter(|b| !b.is_infinite())
                .map(|b| {
                    let head = b.outlets().iter().map(|o| o.head).max().unwrap_or(0);
                    format!(
                        "{}: {} vox lvl {} vol {} out {} max head {}",
                        b.id(),
                        b.voxels(),
                        b.level(),
                        b.volume(),
                        b.outlet_count(),
                        head
                    )
                })
                .collect();
            println!(
                "    BODIES tick {t}: columns {} streams {} evaporated {} tiles {} | {}",
                core.column_fill(),
                core.stream_fill(),
                core.ledger().evaporated,
                cs.awake_tiles,
                list.join(" | ")
            );
        }
        if tick_trace {
            let vox: u64 = core.bodies().map(|b| b.voxels()).sum();
            let vol: i64 = core.bodies().map(|b| b.volume()).sum();
            println!(
                "    {} tick {t}: {:.2} ms, {} tiles, {} wet spans ({} ready), columns {} fill, {} bodies ({} voxels, volume {}), {} woken, {} snapped, {} refreshed ({} bounded, {} voxels read)",
                scene.name,
                ms,
                cs.awake_tiles,
                cs.columns.wet_spans,
                cs.columns.ready,
                core.column_fill(),
                cs.bodies,
                vox,
                vol,
                cs.columns.woken,
                cs.columns.snapped,
                cs.refreshed,
                cs.patched,
                cs.body_voxels
            );
            let s = cs.stages;
            println!(
                "      stages: bodies {:.2} intake {:.2} rebuild {:.2} links {:.2} layout {:.2} copy {:.2} solve {:.2} ({} steps, {} substeps) upkeep {:.2} snap {:.2}",
                s.bodies,
                s.intake,
                s.rebuild,
                s.links,
                s.layout,
                s.copy,
                s.solve,
                cs.columns.steps,
                cs.columns.substeps,
                s.upkeep,
                s.snap
            );
        }
        if trace {
            sec.0 += ms;
            sec.1 = sec.1.max(ms);
            sec.2 = sec.2.max(cs.awake_tiles);
            sec.3 = sec.3.max(cs.streams);
            sec.5.0 += cs.columns.snapped;
            sec.5.1 += cs.columns.woken;
            sec.5.2 += cs.refreshed;
            if (t + 1) % TPS == 0 {
                println!(
                    "    {} {:>3} s: {:>5} tiles, {:>4} streams, {:.2} ms mean, {:.2} max; snapped {} woken {} refreshed {}",
                    scene.name,
                    (t + 1) / TPS,
                    sec.2,
                    sec.3,
                    sec.0 / TPS as f32,
                    sec.1,
                    sec.5.0,
                    sec.5.1,
                    sec.5.2
                );
                // The lake's water and the surfaces the checks expect.
                let surfs: Vec<Option<i32>> = scene
                    .expect
                    .iter()
                    .filter_map(|x| match *x {
                        Expect::Surface { area, .. } => Some(surface(&w, water, area)),
                        _ => None,
                    })
                    .collect();
                println!(
                    "      lake {} voxels, surface {:?}; expected surfaces now {surfs:?}",
                    wet_count(&w, water, scene.lake),
                    surface(&w, water, scene.lake)
                );
                sec = Default::default();
            }
        }
        moved |= n > 0;
        if t > last {
            if !moved {
                // Nothing moved a second after the last disturbance.
                if t > last + TPS {
                    break;
                }
            } else if n > 0 {
                run.rest = Rest::Moving;
            } else if run.rest == Rest::Moving || run.rest == Rest::Never {
                run.rest = Rest::After((t - last) as f32 / TPS as f32);
                rest_at = t;
            } else if t >= rest_at + TPS {
                break;
            }
        } else if n > 0 {
            run.rest = Rest::Moving;
        }
    }
    let sim = sim_of(&session);
    let water = sim.water();
    run.drift += mass(&w, sim) - base;
    run.level_spread = spread(&w, water, scene.lake);
    run.lake_water = wet_count(&w, water, scene.lake);
    run.checks = scene
        .expect
        .iter()
        .zip(&watch.first)
        .map(|(x, f)| (*x, verdict(x, *f, &w, water)))
        .collect();
    for (x, f) in scene.expect.iter().zip(&watch.first) {
        if let (Expect::Arrives { .. }, Some(t)) = (x, f) {
            println!("    {}: first water at tick {}", scene.name, t);
        }
    }
    if let Ok(spec) = std::env::var("SCENE_SECTION") {
        section(&w, water, &spec);
    }
    let core = water.core();
    if let Ok(n) = std::env::var("SCENE_LOUD") {
        // The column spans still keeping the columns awake at the end.
        let (count, lines) = core.loud_spans(n.parse().unwrap_or(12));
        println!("    {} v2: {count} spans not quiet", scene.name);
        for l in lines {
            println!("      {l}");
        }
    }
    if std::env::var("SCENE_STREAMS").is_ok() {
        // The fall streams still in flight at the end, per lip layer and
        // direction: count, fill in flight, the lowest and highest x.
        let mut by: std::collections::BTreeMap<(i32, u8), (u32, i64, i32, i32)> =
            Default::default();
        for (lip, dir, fill, _, _) in core.streams() {
            let e = by.entry((lip.y, dir)).or_insert((0, 0, i32::MAX, i32::MIN));
            *e = (e.0 + 1, e.1 + fill, e.2.min(lip.x), e.3.max(lip.x));
        }
        for ((y, dir), (n, fill, x0, x1)) in by {
            println!("    stream y {y} dir {dir}: {n} streams, {fill} fill, x {x0}..{x1}");
        }
    }
    if std::env::var("SCENE_BODIES").is_ok() {
        // Where the moving water is at the end: per layer, its voxels and
        // their extent.
        let (lo, hi) = (
            scene.bounds.0 - IVec3::new(64, 0, 64),
            scene.bounds.1 + IVec3::new(64, 0, 64),
        );
        for y in lo.y..hi.y {
            let (mut n, mut a, mut b) = (0u32, IVec3::MAX, IVec3::MIN);
            for z in lo.z..hi.z {
                for x in lo.x..hi.x {
                    let v = IVec3::new(x, y, z);
                    if core.column_level(v).is_some_and(|l| l > y as i64 * 1024) {
                        n += 1;
                        a = a.min(v);
                        b = b.max(v);
                    }
                }
            }
            if n > 0 {
                println!("    moving y {y}: {n} voxels from {a} to {b}");
            }
        }
    }
    if let Ok(spec) = std::env::var("SCENE_LEVELS") {
        // `y,z,x0,x1`: the column level (fill units over the layer `y`) of
        // every cell along x.
        let v: Vec<i32> = spec.split(',').filter_map(|s| s.parse().ok()).collect();
        // `z,x0,x1`: along x, the top column span's water depth over the
        // voxel it was found at (`-`: none), scanning down from y 127.
        if let [z, x0, x1] = v[..] {
            let row: Vec<String> = (x0..x1)
                .step_by(4)
                .map(|x| {
                    (-64..128)
                        .rev()
                        .find_map(|y| {
                            let at = IVec3::new(x, y, z);
                            core.column_level(at)
                                .map(|l| format!("{}@{y}", l - y as i64 * 1024))
                        })
                        .unwrap_or_else(|| "-".into())
                })
                .collect();
            println!("    tops z {z} from x {x0}: {}", row.join(" "));
        }
        if let [y, z, x0, x1] = v[..] {
            let row: Vec<String> = (x0..x1)
                .step_by(4)
                .map(|x| {
                    core.column_level(IVec3::new(x, y, z))
                        .map_or("-".into(), |l| (l - y as i64 * 1024).to_string())
                })
                .collect();
            println!("    levels y {y} z {z} from x {x0}: {}", row.join(" "));
        }
        // `y,z0,z1,x0,x1`: a map of the layer `y` by cells, the column
        // level over the layer, `B` a body's voxel, `.` neither.
        if let [y, z0, z1, x0, x1] = v[..] {
            for z in (z0..z1).step_by(4) {
                let row: Vec<String> = (x0..x1)
                    .step_by(4)
                    .map(|x| {
                        let at = IVec3::new(x, y, z);
                        match core.column_level(at) {
                            Some(l) => format!("{:>4}", l - y as i64 * 1024),
                            None if core.bodies().any(|b| b.owns(at)) => "   B".into(),
                            None => "   .".into(),
                        }
                    })
                    .collect();
                println!("    map y {y} z {z:>4}: {}", row.join(""));
            }
        }
    }
    if std::env::var("SCENE_STAGES").is_ok() {
        let (n, lines) = core.loud_spans(16);
        println!("    {} v2: {n} spans not yet quiet", scene.name);
        for l in lines {
            println!("      {l}");
        }
        for (at, dir, fill, steps, land) in core.streams().iter().filter(|s| s.2 > 0) {
            println!(
                "    {} v2: stream at {at} dir {dir}: {fill} in flight, {steps} steps, lands {land:?}",
                scene.name
            );
        }
    }
    run.hash = w.state_hash();
    run.digest = water.digest();
    {
        if std::env::var("SCENE_STAGES").is_ok() {
            run.bodies.push(format!(
                "columns {} fill, ledger {:?}",
                core.column_fill(),
                core.ledger()
            ));
        }
        for b in core
            .bodies()
            .take(if std::env::var("SCENE_BODIES").is_ok() {
                64
            } else {
                8
            })
        {
            let first = b.outlets().first().map_or(String::new(), |o| {
                format!(
                    " (first at {} head {} voxels, {} fill/step)",
                    o.open,
                    o.head / FILL as i64,
                    lithium_sim::water::core::body::orifice_flow(o.head, 30)
                )
            });
            run.bodies.push(format!(
                "body {}: {} voxels, surface y {}, volume {} (balance {}), {} held, cap {:?}, excess {}, {} outlets{first}",
                b.id(),
                b.voxels(),
                b.surface_y(),
                b.volume(),
                b.balance(),
                b.held_voxels(),
                b.cap(),
                b.excess(),
                b.outlet_count()
            ));
            if std::env::var("SCENE_BODIES").is_ok() {
                // Its outlets by kind (side or below) and layer, and their
                // span of x and z.
                let mut rows: std::collections::BTreeMap<(i32, i32), (u32, IVec3, IVec3)> =
                    Default::default();
                for o in b.outlets() {
                    let e = rows.entry((o.cell.y - o.open.y, o.open.y)).or_insert((
                        0,
                        IVec3::MAX,
                        IVec3::MIN,
                    ));
                    e.0 += 1;
                    e.1 = e.1.min(o.open);
                    e.2 = e.2.max(o.open);
                }
                for ((below, y), (n, lo, hi)) in rows {
                    run.bodies.push(format!(
                        "  {} outlets {} at y {y}: {n}, from {lo} to {hi}",
                        if below == 0 { "side" } else { "below" },
                        b.id()
                    ));
                }
            }
            if std::env::var("SCENE_DRIFT").is_ok() {
                // Where its voxels are: inside the simulated chunks, and
                // the extent of those outside.
                let (mut inside, mut lo, mut hi) = (0u64, IVec3::MAX, IVec3::MIN);
                let wide = (IVec3::new(-224, -160, -224), IVec3::new(224, 160, 224));
                for gb in bricks(wide) {
                    for i in 0..512 {
                        let v = gb * 8 + IVec3::new(i & 7, (i >> 3) & 7, i >> 6);
                        if b.owns(v) {
                            if v.cmpge(SIM.0).all() && v.cmplt(SIM.1).all() {
                                inside += 1;
                            } else {
                                lo = lo.min(v);
                                hi = hi.max(v);
                            }
                        }
                    }
                }
                run.bodies.push(format!(
                    "  body {}: {inside} voxels in the simulated chunks; outside from {lo} to {hi}",
                    b.id()
                ));
            }
        }
    }
    run
}
