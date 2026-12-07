//! Core reference scenes: roof tank drainage, cliff-ledge splash, and
//! pool breach built as voxel boxes and timed events.

use glam::IVec3;

use super::{
    BOUNDS, Expect, SceneEvent, SceneMat, Suite, TICKS_PER_SECOND as TPS, WaterScene, ground,
};

pub(super) fn scenes() -> Vec<WaterScene> {
    vec![reservoir(), ledge(), breach()]
}

/// A reference scene: rest from the last event, a level lake at the end.
fn scene(
    name: &'static str,
    about: &'static str,
    build: Vec<(IVec3, IVec3, SceneMat)>,
    events: Vec<(u64, SceneEvent)>,
    lake: (IVec3, IVec3),
) -> WaterScene {
    WaterScene {
        name,
        suite: Suite::Reference,
        about,
        bounds: BOUNDS,
        build,
        settle_from: events.last().map_or(0, |e| e.0),
        events,
        lake,
        expect: vec![Expect::Level { area: lake, tol: 1 }],
    }
}

/// A brick tank on a 3 m building filled by eight dropped balls; at 12 s
/// a plug opens into a channel along the roof, which falls 3 m into a pit
/// dug in the ground that becomes a small lake.
fn reservoir() -> WaterScene {
    let mut build = ground(BOUNDS, 24);
    // The building and the tank on its roof (inside 64x64, 2 m deep).
    build.push((
        IVec3::new(-112, 0, -36),
        IVec3::new(-40, 80, 36),
        SceneMat::Solid,
    ));
    build.push((
        IVec3::new(-108, 48, -32),
        IVec3::new(-44, 80, 32),
        SceneMat::Air,
    ));
    // The channel's walls along the roof's edge, its 12-voxel bed at the
    // tank's floor, ending 8 voxels short of the pit (a narrower 3-voxel
    // weir would drain the tank in ~60 s instead of ~8 s).
    build.push((
        IVec3::new(-40, 0, -8),
        IVec3::new(-8, 64, 8),
        SceneMat::Solid,
    ));
    build.push((
        IVec3::new(-40, 48, -6),
        IVec3::new(-8, 64, 6),
        SceneMat::Air,
    ));
    // The pit, 2.5 m deep.
    build.push((
        IVec3::new(-4, -40, -40),
        IVec3::new(72, 0, 40),
        SceneMat::Air,
    ));
    let mut events = Vec::new();
    for i in 0..8 {
        let (x, z) = ([-92, -60][i % 2], [-16, 16][(i / 2) % 2]);
        events.push((
            i as u64 * TPS * 3 / 4,
            SceneEvent::Ball {
                centre: IVec3::new(x, 104, z),
                radius: 12,
            },
        ));
    }
    // The plug in the tank's wall.
    events.push((
        12 * TPS,
        SceneEvent::Box {
            lo: IVec3::new(-44, 48, -6),
            hi: IVec3::new(-40, 80, 6),
            mat: SceneMat::Air,
        },
    ));
    scene(
        "reservoir",
        "balls fill a roof tank, a plug opens into a 12-voxel channel, a fall into a dug pit lake",
        build,
        events,
        (IVec3::new(-4, -40, -40), IVec3::new(72, 0, 40)),
    )
}

/// A ball dropped on a ledge beside a cliff face; it splashes up the face
/// and runs off the ledge onto the ground.
fn ledge() -> WaterScene {
    let mut build = ground(BOUNDS, 24);
    build.push((
        IVec3::new(-120, 0, -64),
        IVec3::new(-64, 112, 64),
        SceneMat::Solid,
    ));
    build.push((
        IVec3::new(-64, 0, -32),
        IVec3::new(-16, 40, 32),
        SceneMat::Solid,
    ));
    let ball = |t: u64, z: i32| {
        (
            t,
            SceneEvent::Ball {
                centre: IVec3::new(-44, 84, z),
                radius: 20,
            },
        )
    };
    scene(
        "ledge",
        "balls dropped on a ledge beside a cliff, running off onto the ground",
        build,
        vec![ball(0, -16), ball(4 * TPS, 16)],
        (IVec3::new(-64, -48, -60), IVec3::new(116, 8, 60)),
    )
}

/// The wall between a pool and a dry pit dug out; the pool spreads into
/// the pit.
fn breach() -> WaterScene {
    let mut build = ground(BOUNDS, 24);
    build.push((
        IVec3::new(-112, -32, -40),
        IVec3::new(-40, 0, 40),
        SceneMat::Air,
    ));
    build.push((
        IVec3::new(-112, -32, -40),
        IVec3::new(-40, -2, 40),
        SceneMat::Water,
    ));
    build.push((
        IVec3::new(-32, -32, -40),
        IVec3::new(72, 0, 40),
        SceneMat::Air,
    ));
    scene(
        "breach",
        "the wall between a pool and a dry pit dug out",
        build,
        vec![(
            0,
            SceneEvent::Box {
                lo: IVec3::new(-40, -32, -8),
                hi: IVec3::new(-32, 0, 8),
                mat: SceneMat::Air,
            },
        )],
        (IVec3::new(-112, -32, -40), IVec3::new(72, 0, 40)),
    )
}
