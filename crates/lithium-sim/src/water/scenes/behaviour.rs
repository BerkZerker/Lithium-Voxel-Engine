//! Behaviour test scenes and scaled world scenes (the pit and the flood,
//! built to fit the harness's window). Each scene's doc says what correct
//! water does there; its [`Expect`] list encodes that as checks.

use glam::IVec3;

use super::SceneMat::{Air, Solid, Water};
use super::{
    Area, BOUNDS, Expect, SceneEvent, SceneMat, Suite, TICKS_PER_SECOND as TPS, WaterScene, area,
    bx, ground,
};

pub(super) fn scenes() -> Vec<WaterScene> {
    vec![
        pit(),
        flood(),
        channel(),
        utube(),
        siphon(),
        thin(),
        gap(),
        fallpit(),
        neck(),
    ]
}

/// A behaviour scene on [`BOUNDS`] with a 24-voxel rim, `build` painted
/// over the ground.
fn scene(
    name: &'static str,
    about: &'static str,
    build: &[(IVec3, IVec3, SceneMat)],
    events: Vec<(u64, SceneEvent)>,
    lake: Area,
    expect: Vec<Expect>,
) -> WaterScene {
    let mut b = ground(BOUNDS, 24);
    b.extend_from_slice(build);
    WaterScene {
        name,
        suite: Suite::Behaviour,
        about,
        bounds: BOUNDS,
        build: b,
        settle_from: events.last().map_or(0, |e| e.0),
        events,
        lake,
        expect,
    }
}

/// An `Air` box event at tick `t`.
fn open(t: u64, lo: [i32; 3], hi: [i32; 3]) -> (u64, SceneEvent) {
    (
        t,
        SceneEvent::Box {
            lo: IVec3::from_array(lo),
            hi: IVec3::from_array(hi),
            mat: Air,
        },
    )
}

/// The world pit scene: a pit dug beside a lake along its whole side, 8
/// voxels deeper than the lake's bed. Correct: the lake pours into the
/// pit (filling it to the lake's bed first) and both come to one level.
fn pit() -> WaterScene {
    let lake = area([-112, -40, -40], [72, 0, 40]);
    scene(
        "pit",
        "a pit dug beside a lake along its whole side",
        &[
            bx([-112, -32, -40], [-16, 0, 40], Air),
            bx([-112, -32, -40], [-16, -4, 40], Water),
        ],
        vec![open(0, [-16, -40, -40], [72, 0, 40])],
        lake,
        vec![
            Expect::Level { area: lake, tol: 1 },
            Expect::Wet {
                area: area([-16, -40, -40], [72, 0, 40]),
                min: 88 * 80 * 8,
            },
        ],
    )
}

/// The flood's bounds: 19.5 x 10.75 x 19.5 m, as much as the harness's
/// window simulates.
const FLOOD: Area = (IVec3::new(-124, -48, -124), IVec3::new(188, 124, 188));

/// The world flood scene: at 2 s a 663,552-voxel block of water (4.5 x 2.25 x 16 m) lands
/// on a terraced hillside and runs down into a lake. Correct: the water
/// runs down the terraces into the lake, which rises about 15 voxels and
/// comes to one level. The rim stands over the block's top (it was 24
/// voxels, under the upper terraces: water ran off their ends out of the
/// scene onto the open plain and spread there for good).
fn flood() -> WaterScene {
    let mut build = ground(FLOOD, 112);
    // Twelve terraces, 12 voxels deep and 6 high, rising toward -x.
    for k in 0..12 {
        build.push(bx(
            [-120, 6 * k, -120],
            [28 - 12 * k, 6 * k + 6, 184],
            Solid,
        ));
    }
    build.push(bx([40, -44, -120], [184, 0, 184], Air));
    build.push(bx([40, -44, -120], [184, -20, 184], Water));
    let lake = area([40, -44, -120], [184, 0, 184]);
    WaterScene {
        name: "flood",
        suite: Suite::Behaviour,
        about: "a block of water dropped on a terraced hillside above a lake",
        bounds: FLOOD,
        build,
        events: vec![(
            2 * TPS,
            SceneEvent::Box {
                lo: IVec3::new(-100, 72, -96),
                hi: IVec3::new(-28, 108, 160),
                mat: Water,
            },
        )],
        lake,
        settle_from: 2 * TPS,
        expect: vec![Expect::Level { area: lake, tol: 1 }],
    }
}

/// A 12 m channel, 1 m wide, holding 0.5 m of water, with 1.25 m behind a
/// gate at one end opened at tick 0 ('s seiche case: at rest within about
/// one seiche period, 5-10 s). Correct: a bore runs down the channel,
/// reflects, and the channel comes to one level without sloshing on.
fn channel() -> WaterScene {
    let lake = area([-96, -24, -8], [96, 0, 8]);
    scene(
        "channel",
        "a 12 m channel: a gate opens on 1.25 m of water over 0.5 m",
        &[
            bx([-96, -24, -8], [96, 0, 8], Air),
            bx([-96, -24, -8], [96, -16, 8], Water),
            bx([-96, -16, -8], [-72, -4, 8], Water),
            bx([-72, -24, -8], [-70, 0, 8], Solid),
        ],
        vec![open(0, [-72, -24, -8], [-70, 0, 8])],
        lake,
        vec![Expect::Level { area: lake, tol: 1 }],
    )
}

/// A U-tube: two 1 m shafts joined by a half-metre tube under a solid
/// block, the left shaft full to y 64, a gate in the tube opened at tick
/// 0. Correct: the tube fills and both shafts settle at the same level,
/// y 24 (top voxel 23): communicating vessels.
fn utube() -> WaterScene {
    let left = area([-40, 8, -8], [-24, 72, 8]);
    let right = area([24, 8, -8], [40, 72, 8]);
    scene(
        "utube",
        "a U-tube whose gate opens: both shafts come to one level",
        &[
            bx([-48, 0, -16], [48, 72, 16], Solid),
            bx([-40, 8, -8], [-24, 72, 8], Air),
            bx([24, 8, -8], [40, 72, 8], Air),
            bx([-40, 8, -8], [40, 16, 8], Air),
            bx([-40, 8, -8], [-24, 64, 8], Water),
            bx([-24, 8, -8], [-20, 16, 8], Solid),
        ],
        vec![open(0, [-24, 8, -8], [-20, 16, 8])],
        left,
        vec![
            Expect::SameLevel {
                a: left,
                b: right,
                tol: 1,
            },
            Expect::Surface {
                area: right,
                y: 23,
                tol: 1,
            },
        ],
    )
}

/// A siphon: a tank (64 x 32 voxels, water to y 44) and a primed 4x4 tube
/// from an intake low in its wall (y 8-12) over a crest at y 64, down
/// through the ground to a plugged outlet at the floor of a dry pit; the
/// plug is pulled at tick 0. Correct: the siphon runs, lifting water over
/// the crest 20 voxels above the tank's surface, and breaks when the tank
/// falls to its intake: the tank ends at y 12 (top voxel 11), the pit
/// holds the 65,536 voxels above the intake.
fn siphon() -> WaterScene {
    let tank = area([-96, 4, -16], [-32, 56, 16]);
    let pit = area([8, -44, -40], [100, 0, 40]);
    scene(
        "siphon",
        "a primed siphon over a crest runs a tank down to its intake",
        &[
            bx([-100, 0, -20], [-28, 56, 20], Solid),
            bx([-96, 4, -16], [-32, 56, 16], Air),
            bx([-96, 4, -16], [-32, 44, 16], Water),
            // The tube's casing above the ground.
            bx([-32, 0, -6], [4, 68, 6], Solid),
            // The primed tube: intake, up leg, crest, down leg, outlet.
            bx([-32, 8, -2], [-24, 12, 2], Water),
            bx([-28, 8, -2], [-24, 64, 2], Water),
            bx([-28, 60, -2], [0, 64, 2], Water),
            bx([-4, -44, -2], [0, 64, 2], Water),
            bx([-4, -44, -2], [4, -40, 2], Water),
            bx([8, -44, -40], [100, 0, 40], Air),
        ],
        vec![open(0, [4, -44, -2], [8, -40, 2])],
        pit,
        vec![
            Expect::Surface {
                area: tank,
                y: 11,
                tol: 2,
            },
            Expect::Wet {
                area: pit,
                min: 50_000,
            },
        ],
    )
}

/// A tank with walls one voxel thick (a thin brick tank), standing inside
/// the 4-voxel water cells, half full; a ball drops into it. Correct: no
/// water outside the tank at any tick.
fn thin() -> WaterScene {
    let inside = area([-33, 0, -33], [33, 16, 33]);
    scene(
        "thin",
        "a tank with one-voxel walls inside the water cells, a ball dropped in",
        &[
            bx([-34, 0, -34], [34, 16, 34], Solid),
            bx([-33, 0, -33], [33, 16, 33], Air),
            bx([-33, 0, -33], [33, 8, 33], Water),
        ],
        vec![(
            0,
            SceneEvent::Ball {
                centre: IVec3::new(0, 40, 0),
                radius: 10,
            },
        )],
        inside,
        vec![
            Expect::Level {
                area: inside,
                tol: 1,
            },
            Expect::Dry {
                area: area([-116, 0, -60], [116, 24, -34]),
            },
            Expect::Dry {
                area: area([-116, 0, 34], [116, 24, 60]),
            },
            Expect::Dry {
                area: area([-116, 0, -34], [-34, 24, 34]),
            },
            Expect::Dry {
                area: area([34, 0, -34], [116, 24, 34]),
            },
        ],
    )
}

/// Two basins dug in the ground, off the cell grid, split by a wall two
/// voxels thick inside one water cell; at tick 0 a slot one voxel wide is
/// cut through the wall, full depth. Correct: water flows through the
/// slot until both basins share a level (about 12.4 voxels deep).
fn gap() -> WaterScene {
    let left = area([-33, -32, -15], [1, 0, 17]);
    let right = area([3, -32, -15], [35, 0, 17]);
    scene(
        "gap",
        "a one-voxel slot cut through a thin wall between two basins",
        &[
            bx([-33, -32, -15], [35, 0, 17], Air),
            bx([1, -32, -15], [3, 0, 17], Solid),
            bx([-33, -32, -15], [1, -8, 17], Water),
        ],
        vec![open(0, [1, -32, 2], [3, 0, 3])],
        area([-33, -32, -15], [35, 0, 17]),
        vec![
            Expect::Wet {
                area: right,
                min: 6000,
            },
            Expect::SameLevel {
                a: left,
                b: right,
                tol: 1,
            },
        ],
    )
}

/// A tank on a 6 m tower whose side opens at tick 0 over a pit at the
/// tower's foot: the water falls 9 m (y 96 to the pit floor at -48), so
/// its fall time is `√(2h/g)` = 1.35 s, 27 ticks. Correct: the pit's
/// floor gets its first water one fall time after the lip opens (here
/// between 0.9 and 1.3 fall times: ticks 24-36), then the pit fills to
/// one level.
fn fallpit() -> WaterScene {
    let pit = area([-40, -48, -40], [112, 0, 40]);
    scene(
        "fallpit",
        "a tank on a tower opens over a pit 9 m below",
        &[
            bx([-84, 0, -24], [-40, 120, 24], Solid),
            bx([-80, 96, -20], [-44, 120, 20], Air),
            bx([-80, 96, -20], [-44, 116, 20], Water),
            bx([-40, -48, -40], [112, 0, 40], Air),
        ],
        vec![open(0, [-44, 96, -6], [-40, 116, 6])],
        pit,
        vec![
            Expect::Arrives {
                area: area([-40, -48, -40], [112, -44, 40]),
                earliest: 24,
                latest: 36,
            },
            Expect::Level { area: pit, tol: 1 },
        ],
    )
}

/// Covered necks and a tunnel in columns at rest: a pool (x -40..-26, floor
/// y 0, 14 deep) behind a wall one voxel thick inside a water cell (x -26)
/// with a one-voxel hole 6 voxels up, opened at tick 0; behind it a chamber
/// with a baffle (a one-voxel wall hanging from y 4, x -14) and a wall a
/// cell thick on the grid (x -4..0) with a one-voxel tunnel 2 voxels up
/// into a pit. Correct: the pool drains to the hole's level, the chamber to
/// the tunnel's, one level on both sides of the baffle, the rest in the
/// pit, mass exact, at rest in bounded time.
fn neck() -> WaterScene {
    let pool = area([-40, 0, -6], [-26, 24, 6]);
    let near = area([-25, 0, -6], [-14, 24, 6]);
    let far = area([-13, 0, -6], [-4, 24, 6]);
    scene(
        "neck",
        "a pool drains through a hole in a thin wall, under a baffle and through a cell-thick tunnel",
        &[
            bx([-44, 0, -10], [0, 24, 10], Solid),
            bx([-40, 0, -6], [-4, 24, 6], Air),
            bx([-26, 0, -6], [-25, 24, 6], Solid),
            bx([-14, 4, -6], [-13, 24, 6], Solid),
            bx([0, -40, -24], [80, 0, 24], Air),
            bx([-40, 0, -6], [-26, 14, 6], Water),
            bx([-4, 2, 0], [0, 3, 1], Air),
        ],
        vec![open(0, [-26, 6, 0], [-25, 7, 1])],
        pool,
        vec![
            Expect::Surface {
                area: pool,
                y: 5,
                tol: 1,
            },
            Expect::Surface {
                area: near,
                y: 1,
                tol: 1,
            },
            Expect::SameLevel {
                a: near,
                b: far,
                tol: 1,
            },
            Expect::Wet {
                area: area([0, -40, -24], [80, 0, 24]),
                min: 500,
            },
        ],
    )
}
