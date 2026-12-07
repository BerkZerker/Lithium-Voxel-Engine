//! Interactive feel scenes: open stone boxes, their walls four voxels
//! thick, with dams that commands remove at tick 0.

use glam::IVec3;

use super::{Area, Expect, SceneEvent, SceneMat, Suite, TICKS_PER_SECOND as TPS, WaterScene, area};

pub(super) fn scenes() -> Vec<WaterScene> {
    vec![dam(), merge(), splash(), wade()]
}

/// Dams are four voxels thick from their x.
const DAM_W: i32 = 4;
/// A feel scene in the open box `inside` (its stone shell around it,
/// open at the top), with `water` boxes and dams at the given x.
#[allow(clippy::too_many_arguments)] // a scene's parts
fn scene(
    name: &'static str,
    about: &'static str,
    inside: Area,
    water: &[Area],
    dams: &[i32],
    mut events: Vec<(u64, SceneEvent)>,
    settle_from: u64,
    mut expect: Vec<Expect>,
) -> WaterScene {
    let (lo, hi) = inside;
    let shell = (lo - 4, IVec3::new(hi.x + 4, hi.y, hi.z + 4));
    let mut build = vec![(shell.0, shell.1, SceneMat::Solid), (lo, hi, SceneMat::Air)];
    build.extend(water.iter().map(|w| (w.0, w.1, SceneMat::Water)));
    let mut opened = Vec::new();
    for &d in dams {
        let (a, b) = (IVec3::new(d, lo.y, lo.z), IVec3::new(d + DAM_W, hi.y, hi.z));
        build.push((a, b, SceneMat::Solid));
        opened.push((
            0,
            SceneEvent::Box {
                lo: a,
                hi: b,
                mat: SceneMat::Air,
            },
        ));
    }
    opened.append(&mut events);
    expect.insert(
        0,
        Expect::Level {
            area: inside,
            tol: 1,
        },
    );
    WaterScene {
        name,
        suite: Suite::Feel,
        about,
        bounds: shell,
        build,
        events: opened,
        lake: inside,
        settle_from,
        expect,
    }
}

/// A dam break along a 12 m box: water over its first voxel must reach x 80
/// (9.5 m past the reservoir's face) within 15 % of the analytic time
/// ([`dam_arrival`]).
fn dam() -> WaterScene {
    let inside = area([-96, 0, -16], [96, 64, 16]);
    let (earliest, latest) = dam_arrival(152, 32, 24, 1, 150);
    scene(
        "dam",
        "a dam break along a 12 m box: the front's speed and the rest",
        inside,
        &[area([-96, 0, -16], [-72, 32, 16])],
        &[-72],
        vec![],
        0,
        vec![Expect::Arrives {
            area: area([80, 1, -16], [96, 64, 16]),
            earliest,
            latest,
        }],
    )
}

/// The ticks within `tol_per_mille` of when water `depth` voxels deep
/// reaches `dist` voxels past the face of a reservoir `h0` deep and `len`
/// long released on a dry flat bed: Ritter's solution puts depth `d` at
/// `(2 - 3 √(d/h0)) c0 t`, `c0 = √(g h0)`, until the rarefaction reflected
/// off the back wall reaches it at `(len/c0) (h0/d)^(3/4)` (the reflected
/// wave's head runs on the C+ characteristic
/// `x = 2 c0 t - 3 len (t c0/len)^(1/3)` through the fan). A scene's
/// fixture: floats are fine here.
fn dam_arrival(dist: i32, h0: i32, len: i32, depth: i32, tol_per_mille: u32) -> (u64, u64) {
    let m = |v: i32| v as f64 / 16.0;
    let c0 = (9.81 * m(h0)).sqrt();
    let speed = (2.0 - 3.0 * (depth as f64 / h0 as f64).sqrt()) * c0;
    let t = m(dist) / speed;
    let reflected = m(len) / c0 * (h0 as f64 / depth as f64).powf(0.75);
    assert!(t < reflected, "the arrival is past the reflection");
    let tol = tol_per_mille as f64 / 1000.0;
    let ticks = |t: f64| t * TPS as f64;
    (
        ticks(t * (1.0 - tol)).ceil() as u64,
        ticks(t * (1.0 + tol)).floor() as u64,
    )
}

/// Two bodies released side by side that must merge into one level body.
fn merge() -> WaterScene {
    scene(
        "merge",
        "two bodies released toward each other merge into one level",
        area([-96, 0, -16], [96, 64, 16]),
        &[
            area([-96, 0, -16], [-72, 48, 16]),
            area([72, 0, -16], [96, 48, 16]),
        ],
        &[-72, 68],
        vec![],
        0,
        vec![],
    )
}

/// A stone block thrown into a pool (it lands within half a second).
fn splash() -> WaterScene {
    scene(
        "splash",
        "a 1 m stone thrown into a pool",
        area([-64, 0, -64], [64, 64, 64]),
        &[area([-64, 0, -64], [64, 24, 64])],
        &[],
        vec![(
            0,
            SceneEvent::Block {
                centre2: IVec3::new(-48, 112, 0),
                size: IVec3::splat(16),
                velocity_cm_s: IVec3::new(300, -200, 0),
                push_ticks: 0,
            },
        )],
        TPS / 2,
        vec![],
    )
}

/// A body pushed through shallow water at 1.5 m/s for 2 s (wading).
fn wade() -> WaterScene {
    scene(
        "wade",
        "a body pushed through shallow water for 2 s",
        area([-64, 0, -64], [64, 64, 64]),
        &[area([-64, 0, -64], [64, 12, 64])],
        &[],
        vec![(
            0,
            SceneEvent::Block {
                centre2: IVec3::new(-96, 25, 0),
                size: IVec3::new(8, 24, 8),
                velocity_cm_s: IVec3::new(150, 0, 0),
                push_ticks: 2 * TPS,
            },
        )],
        2 * TPS,
        vec![],
    )
}
