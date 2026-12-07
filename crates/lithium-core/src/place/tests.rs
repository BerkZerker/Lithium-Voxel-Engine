//! Placement tests: the golden rasterisation, quarter turns, overlap
//! modes, the material report, piece colours, the movers check and the
//! patterns file.

use glam::{I64Vec3, IVec2, IVec3, UVec3};

use super::families::{Bond, Masonry, Pane, Plank, PlankLayout, Stone};
use super::raster::for_each_voxel;
use super::*;
use crate::attr::StructureByte;
use crate::command::{CommandError, CommandKind, CommandOutcome};
use crate::config::{LevelConfig, WorldConfig};
use crate::hash::StableHasher;
use crate::testutil::Rng;
use crate::testutil::mat::{DIRT, GLASS, MORTAR, PLANK, STONE};
use crate::world::World;
use crate::{PackedChunk, refs::ChunkRef};

/// The test patterns, in id order.
pub(crate) const NAMES: [&str; 9] = [
    "brick_running",
    "brick_stack",
    "brick_flemish",
    "stone_mortared",
    "stone_dry",
    "plank_floor",
    "plank_wall",
    "pane_joint",
    "pane",
];

/// Register the test patterns (bricks of dirt, mortar, stone, plank,
/// glass).
pub(crate) fn register(w: &mut World) {
    let brick = IVec3::new(8, 4, 4);
    let m = |a: u8, b: u8| [a, b, 0, 0];
    let p = &mut w.patterns;
    for (name, bond) in [
        (NAMES[0], Bond::Running),
        (NAMES[1], Bond::Stack),
        (NAMES[2], Bond::Flemish),
    ] {
        p.register(Masonry::new(name, brick, 1, bond, m(DIRT, MORTAR)))
            .unwrap();
    }
    for (name, mortar) in [(NAMES[3], 1), (NAMES[4], 0)] {
        p.register(Stone {
            name: name.into(),
            cell: 6,
            mortar,
            materials: m(STONE, MORTAR),
        })
        .unwrap();
    }
    for (name, width, gap, layout) in [
        (NAMES[5], 4, 1, PlankLayout::Floor),
        (NAMES[6], 3, 0, PlankLayout::Wall),
    ] {
        p.register(Plank {
            name: name.into(),
            width,
            thickness: 1,
            gap,
            layout,
            materials: m(PLANK, 0),
        })
        .unwrap();
    }
    for (name, tile, joint) in [(NAMES[7], 4, 1), (NAMES[8], 3, 0)] {
        p.register(Pane {
            name: name.into(),
            tile: IVec2::splat(tile),
            thickness: 1,
            joint,
            materials: m(GLASS, MORTAR),
        })
        .unwrap();
    }
}

/// One level of 4³ chunks (voxels -128..128): stone below y = 0, air
/// above, with the test patterns.
pub(crate) fn world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) != ChunkRef::UNLOADED {
            continue;
        }
        if w.restore_stored(0, c).is_none() {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
    }
    register(&mut w);
    w
}

/// A command placing `name` with its local origin at voxel corner `at`.
pub(crate) fn cmd(
    w: &mut World,
    name: &str,
    at: IVec3,
    yaw: u16,
    extent: [i32; 3],
) -> PlaceCommand {
    let pose = PlacePose {
        anchor: at.as_i64vec3() * 256,
        yaw,
    };
    let mut c = w.patterns.command(name, pose, extent).unwrap();
    c.serial = w.allocate_placement_serial();
    c
}

/// `(voxel, material, byte)` of every built voxel, in key order.
pub(crate) fn built(w: &World) -> Vec<(IVec3, u8, u8)> {
    let mut out = Vec::new();
    for (key, page) in w.structure_layer.iter() {
        for (i, &b) in page.iter().enumerate() {
            if StructureByte(b).is_built() {
                let v = key * 8 + crate::consts::brick_coord(i).as_ivec3();
                out.push((v, w.get_voxel(0, v), b));
            }
        }
    }
    out
}

fn placed(out: CommandOutcome) -> (u64, u32, MaterialUse) {
    match out {
        CommandOutcome::Placed {
            serial,
            pieces,
            report,
        } => (serial, pieces, *report),
        o => panic!("not a placement: {o:?}"),
    }
}

/// A random extent that fits `name`.
fn extent(rng: &mut Rng, name: &str) -> [i32; 3] {
    let r = |rng: &mut Rng, lo: u32, hi: u32| (lo + rng.below(hi - lo)) as i32;
    match name {
        n if n.starts_with("brick") => [r(rng, 1, 5), r(rng, 1, 4), 0],
        n if n.starts_with("stone") => [r(rng, 4, 20), r(rng, 4, 14), r(rng, 2, 6)],
        n if n.starts_with("plank") => [r(rng, 4, 24), r(rng, 1, 5), 0],
        _ => [r(rng, 3, 20), r(rng, 3, 16), 0],
    }
}

/// Golden hash of the rasterisation (voxels and cells) of a fixed set of
/// random placements, yaws included: any change to the rotation maths,
/// the row walk or a family's layout shows here. Update the constant only
/// for a deliberate change.
#[test]
fn golden_rasterisation() {
    let w = world();
    let mut rng = Rng(0xBF4A);
    let mut h = StableHasher::new();
    let mut voxels = 0u64;
    for i in 0..48u64 {
        let id = rng.below(NAMES.len() as u32) as u16;
        let p = w.patterns.get(id).unwrap().clone();
        let anchor = I64Vec3::new(
            rng.below(20_000) as i64 - 10_000,
            rng.below(8_000) as i64,
            rng.below(20_000) as i64 - 10_000,
        );
        let place = PlaceCommand {
            pattern: id,
            anchor,
            yaw: (rng.next_u64() & 0xFFFF) as u16,
            extent: extent(&mut rng, NAMES[id as usize]),
            materials: p.default_materials(),
            seed: rng.next_u64() as u32,
            overlap: Overlap::Refuse,
            serial: i,
        };
        p.check(&place).unwrap();
        for_each_voxel(place.pose(), p.bounds(&place), |v, l| {
            let cell = p.classify(&place, l);
            for c in v.to_array() {
                h.write_i64(c as i64);
            }
            match cell {
                Cell::Empty => h.write_u32(0),
                Cell::Joint { slot } => h.write_u32(1 + (slot as u32) * 4),
                Cell::Piece { piece, slot, grain } => {
                    h.write_u32(2 + (slot as u32) * 4 + (grain as u32) * 64);
                    h.write_u32(piece);
                }
            }
            voxels += 1;
        });
    }
    let got = h.finish();
    assert!(voxels > 10_000, "{voxels}");
    assert_eq!(got, GOLDEN_RASTER, "rasterisation changed: {got:#x}");
}

/// [`golden_rasterisation`]'s hash.
const GOLDEN_RASTER: u64 = 0x469c_b185_f903_27ff;

/// A quarter turn about a voxel corner writes exactly the turned voxels.
#[test]
fn quarter_turns_turn_the_voxels() {
    let at = IVec3::new(10, 0, -20);
    let mut a = world();
    let ca = cmd(&mut a, "brick_running", at, 0, [3, 2, 0]);
    a.issue(CommandKind::Place(ca)).unwrap();
    let mut b = world();
    let cb = cmd(&mut b, "brick_running", at, 16384, [3, 2, 0]);
    b.issue(CommandKind::Place(cb)).unwrap();
    // World offset (x, z) of local (x, z) at a quarter turn: (z, -x).
    let turn = |v: IVec3| {
        let d = v - at;
        // The voxel at local d covers [d, d+1); turned it covers
        // [(d.z, -d.x - 1)].
        at + IVec3::new(d.z, d.y, -d.x - 1)
    };
    let mut want: Vec<_> = built(&a)
        .into_iter()
        .map(|(v, m, byte)| (turn(v), m, byte))
        .collect();
    want.sort_by_key(|(v, ..)| (v.z, v.y, v.x));
    let mut got = built(&b);
    got.sort_by_key(|(v, ..)| (v.z, v.y, v.x));
    assert_eq!(got.len(), 3 * 9 * 2 * 5 * 4);
    assert_eq!(got, want);
}

/// The report counts what was written, per material; brick and mortar
/// voxels carry the built bit, bricks a colour, mortar none.
#[test]
fn report_counts_the_voxels_written() {
    let mut w = world();
    let c = cmd(
        &mut w,
        "brick_running",
        IVec3::new(-20, 0, 3),
        5000,
        [4, 3, 0],
    );
    let preview = w.place_preview(&c, &[]).unwrap();
    let (serial, pieces, report) = placed(w.issue(CommandKind::Place(c)).unwrap());
    assert_eq!(serial, c.serial);
    assert_eq!(report, preview.report);
    assert_eq!(pieces, preview.pieces);
    let all = built(&w);
    assert_eq!(report.written_total() as usize, all.len());
    for (m, n) in &report.written {
        assert_eq!(all.iter().filter(|x| x.1 == *m).count(), *n as usize);
    }
    assert!(report.replaced.is_empty());
    for (_, m, b) in &all {
        let b = StructureByte(*b);
        assert_eq!(b.colour() == 0, *m == MORTAR, "mortar has colour 0");
    }
    assert!(pieces >= 12, "{pieces}");
}

/// Refuse, fill air, overwrite.
#[test]
fn overlap_modes() {
    let at = IVec3::new(0, 0, 0);
    let stone = IVec3::new(1, 1, 0);
    let mut base = world();
    base.set_voxel(0, stone, STONE).unwrap();
    let before = base.state_hash();

    let mut w = base.clone();
    let mut c = cmd(&mut w, "pane", at, 0, [6, 6, 0]);
    assert_eq!(
        w.issue(CommandKind::Place(c)),
        Err(CommandError::Place(PlaceRefusal::Occupied))
    );
    assert_eq!(w.state_hash(), before, "refused whole");
    assert!(w.placements.is_empty());

    let mut w = base.clone();
    c.overlap = Overlap::FillAir;
    let (_, _, report) = placed(w.issue(CommandKind::Place(c)).unwrap());
    assert_eq!(report.written, vec![(GLASS, 35)]);
    assert!(report.replaced.is_empty());
    assert_eq!(w.get_voxel(0, stone), STONE);
    assert_eq!(w.structure(stone), StructureByte::NONE);

    let mut w = base.clone();
    c.overlap = Overlap::Overwrite;
    let (_, _, report) = placed(w.issue(CommandKind::Place(c)).unwrap());
    assert_eq!(report.written, vec![(GLASS, 36)]);
    assert_eq!(report.replaced, vec![(STONE, 1)]);
    assert_eq!(w.get_voxel(0, stone), GLASS);
    assert!(w.structure(stone).is_built());
}

/// Foliage and water count as air under `Refuse` and `FillAir`: written
/// over, reported apart from solids, and the
/// placement marked for undo until a water tick sees it.
#[test]
fn foliage_and_water_count_as_air() {
    use crate::testutil::mat::{GRASS_BLADE, WATER};
    let (blade, water) = (IVec3::new(1, 1, 0), IVec3::new(2, 1, 0));
    let mut base = world();
    base.set_voxel(0, blade, GRASS_BLADE).unwrap();
    base.set_voxel(0, water, WATER).unwrap();
    for overlap in [Overlap::Refuse, Overlap::FillAir] {
        let mut w = base.clone();
        let mut c = cmd(&mut w, "pane", IVec3::ZERO, 0, [6, 6, 0]);
        c.overlap = overlap;
        let (serial, _, report) = placed(w.issue(CommandKind::Place(c)).unwrap());
        assert_eq!(report.written, vec![(GLASS, 36)], "{overlap:?}");
        assert!(report.replaced.is_empty());
        assert_eq!(report.foliage, vec![(GRASS_BLADE, 1)]);
        assert_eq!(report.displaced, vec![(WATER, 1)]);
        assert_eq!(w.get_voxel(0, blade), GLASS);
        assert_eq!(w.get_voxel(0, water), GLASS);
        assert_eq!(w.untaken, vec![serial]);
        w.mark_placements_taken();
        assert!(w.untaken.is_empty());
    }
}

/// Touching dry tiles never share a colour: every one-colour face-joined
/// region of the pane is exactly one tile.
#[test]
fn touching_pieces_take_different_colours() {
    let mut w = world();
    let c = cmd(&mut w, "pane", IVec3::new(-5, 2, 7), 0, [15, 12, 0]);
    let (_, pieces, _) = placed(w.issue(CommandKind::Place(c)).unwrap());
    let all = built(&w);
    let at = |v: IVec3| {
        all.iter()
            .find(|x| x.0 == v)
            .map(|x| StructureByte(x.2).colour())
    };
    // Count one-colour regions by flood fill.
    let mut seen = std::collections::BTreeSet::new();
    let mut regions = 0;
    for &(v, _, b) in &all {
        if !seen.insert((v.x, v.y, v.z)) {
            continue;
        }
        regions += 1;
        let colour = StructureByte(b).colour();
        let mut stack = vec![v];
        while let Some(p) = stack.pop() {
            for f in [
                IVec3::X,
                IVec3::NEG_X,
                IVec3::Y,
                IVec3::NEG_Y,
                IVec3::Z,
                IVec3::NEG_Z,
            ] {
                let n = p + f;
                if at(n) == Some(colour) && seen.insert((n.x, n.y, n.z)) {
                    stack.push(n);
                }
            }
        }
    }
    assert_eq!(regions, pieces, "each tile is its own colour region");
    assert!(pieces > 12);
}

/// A piece whose old neighbours use all seven colours is refused.
#[test]
fn no_free_colour_refuses() {
    let mut w = world();
    // Old built voxels behind the tile (z = 1) with colours 1..7.
    for (i, x) in (0..4).enumerate() {
        for (j, y) in (1..5).enumerate() {
            let v = IVec3::new(x, y, 1);
            w.set_voxel(0, v, STONE).unwrap();
            let colour = ((i + j * 4) % 7 + 1) as u8;
            w.set_structure(v, StructureByte::new(0, colour, true).unwrap())
                .unwrap();
        }
    }
    let before = w.state_hash();
    let c = cmd(&mut w, "pane", IVec3::new(0, 1, 0), 0, [3, 3, 0]);
    assert_eq!(
        w.issue(CommandKind::Place(c)),
        Err(CommandError::Place(PlaceRefusal::NoColour))
    );
    assert_eq!(w.state_hash(), before);
    // With a free colour it goes in and avoids the neighbours' colours.
    w.set_structure(IVec3::new(0, 1, 1), StructureByte::NONE.with_built(true))
        .unwrap();
    let c = cmd(&mut w, "pane", IVec3::new(0, 1, 0), 0, [1, 1, 0]);
    placed(w.issue(CommandKind::Place(c)).unwrap());
    assert_eq!(w.structure(IVec3::new(0, 1, 0)).colour(), 1);
}

/// Planks carry grain along their length, turned by the yaw.
#[test]
fn plank_grain_follows_the_yaw() {
    for (yaw, axis) in [(0u16, 1u8), (16384, 3), (8192, 7), (32768, 1)] {
        let mut w = world();
        let c = cmd(&mut w, "plank_floor", IVec3::new(0, 0, 0), yaw, [12, 2, 0]);
        placed(w.issue(CommandKind::Place(c)).unwrap());
        let all = built(&w);
        assert!(!all.is_empty());
        for (_, m, b) in all {
            assert_eq!(m, PLANK);
            assert_eq!(StructureByte(b).grain(), axis, "yaw {yaw}");
        }
    }
}

/// Objects and movers refuse a placement in the dry run, whatever its
/// overlap mode; the command itself does not read them.
#[test]
fn objects_and_movers_block_the_preview() {
    let mut w = world();
    let mut c = cmd(&mut w, "brick_stack", IVec3::new(0, 0, 0), 0, [2, 2, 0]);
    c.overlap = Overlap::Overwrite;
    assert!(w.place_preview(&c, &[]).is_ok());
    let feet = glam::Vec3::new(9.5, 0.0, 2.0) / 16.0;
    let player = crate::sweep::Aabb::standing(feet, 0.2, 1.0);
    assert_eq!(
        w.place_preview(&c, &[player]),
        Err(CommandError::Place(PlaceRefusal::Mover(0)))
    );
    let far = crate::sweep::Aabb::standing(glam::Vec3::new(3.0, 0.0, 3.0), 0.2, 1.0);
    assert!(w.place_preview(&c, &[far]).is_ok());
    let ball = crate::object::solid_sphere(0.15, STONE);
    let pos = glam::DVec3::new(9.0, 5.0, 2.0) / 16.0;
    let serial = w.allocate_object_serial();
    w.add_object_with_serial(&ball, crate::ObjectState::at(pos, IVec3::ZERO), serial)
        .unwrap();
    assert_eq!(
        w.place_preview(&c, &[]),
        Err(CommandError::Place(PlaceRefusal::Object(serial)))
    );
    // The command is the authority's decision: applied, it writes.
    assert!(w.issue(CommandKind::Place(c)).is_ok());
}

/// A placement past the loaded window is refused whole.
#[test]
fn unloaded_terrain_refuses() {
    let mut w = world();
    let c = cmd(&mut w, "brick_running", IVec3::new(120, 0, 0), 0, [4, 1, 0]);
    let before = w.state_hash();
    assert_eq!(w.issue(CommandKind::Place(c)), Err(CommandError::Unloaded));
    assert_eq!(w.state_hash(), before);
}

/// Malformed commands: an unknown pattern, an air material, a reused
/// serial, an empty extent.
#[test]
fn malformed_placements_are_refused() {
    let mut w = world();
    let good = cmd(&mut w, "pane", IVec3::new(0, 0, 0), 0, [3, 3, 0]);
    let bad = |f: &dyn Fn(&mut PlaceCommand)| {
        let mut c = good;
        f(&mut c);
        c
    };
    for c in [
        bad(&|c| c.pattern = 99),
        bad(&|c| c.materials[0] = 0),
        bad(&|c| c.extent = [0, 3, 0]),
        bad(&|c| c.extent = [MAX_PLACE_VOXELS + 1, 3, 0]),
    ] {
        assert!(matches!(
            w.issue(CommandKind::Place(c)),
            Err(CommandError::Invalid(_))
        ));
    }
    w.issue(CommandKind::Place(good)).unwrap();
    let mut again = good;
    again.anchor.y += 20 * 256;
    assert_eq!(
        w.issue(CommandKind::Place(again)),
        Err(CommandError::Place(PlaceRefusal::SerialInUse(good.serial)))
    );
}

/// The example pack's file parses against its materials; a wrong field
/// is named.
#[test]
fn patterns_file() {
    let mats = crate::materials::MaterialRegistry::from_toml(include_str!(
        "../../../../content/example/materials.toml"
    ))
    .unwrap();
    let text = include_str!("../../../../content/example/patterns.toml");
    let p = file::patterns_from_toml(text, &mats).unwrap();
    assert_eq!(p[0].name(), "brick_running");
    assert_eq!(p[0].default_materials()[0], mats.id_of("brick").unwrap());
    let err = file::patterns_from_toml(
        "[[pattern]]\nname = \"x\"\nfamily = \"stone\"\nbond = \"stack\"\nmaterials = [\"stone\", \"mortar\"]\n",
        &mats,
    )
    .unwrap_err();
    assert!(err.to_string().contains("bond does not apply"), "{err}");
    let err = file::patterns_from_toml(
        "[[pattern]]\nname = \"x\"\nfamily = \"pane\"\nmaterials = [\"unobtainium\"]\n",
        &mats,
    )
    .unwrap_err();
    assert!(err.to_string().contains("unknown material"), "{err}");
}

/// A drag covers its size in whole units of each family, and the
/// preview's piece boxes hold every piece voxel.
#[test]
fn drag_extents_and_piece_boxes() {
    let mut w = world();
    let p = |w: &World, name: &str| {
        w.patterns
            .get(w.patterns.id_of(name).unwrap())
            .unwrap()
            .clone()
    };
    // Bricks 8 long with 1 mortar: 10 voxels need two units, 1 one course.
    assert_eq!(
        p(&w, "brick_running").drag_extent(IVec3::new(10, 1, 1)),
        [2, 1, 0]
    );
    assert_eq!(
        p(&w, "brick_running").drag_extent(IVec3::new(1, 6, 1)),
        [1, 2, 0]
    );
    // Tiles of 4 with a 1 joint: 6 voxels take one tile (1 + 4 + 1).
    assert_eq!(
        p(&w, "pane_joint").drag_extent(IVec3::new(6, 7, 1)),
        [6, 11, 0]
    );
    assert_eq!(
        p(&w, "plank_floor").drag_extent(IVec3::new(3, 1, 9)),
        [16, 2, 0]
    );
    assert_eq!(
        p(&w, "stone_dry").drag_extent(IVec3::new(20, 2, 1)),
        [20, 6, 6]
    );
    let c = cmd(&mut w, "brick_running", IVec3::new(0, 0, 0), 0, [3, 2, 0]);
    let pattern = p(&w, "brick_running");
    let mut boxes = Vec::new();
    piece_boxes(pattern.as_ref(), &c, 1000, &mut boxes);
    assert!(boxes.len() >= 6, "{} pieces", boxes.len());
    let b = pattern.bounds(&c);
    for_each_voxel(c.pose(), b, |_, q| {
        if let Cell::Piece { piece, .. } = pattern.classify(&c, q) {
            let (_, pb) = boxes.iter().find(|x| x.0 == piece).expect("listed");
            let v = q.div_euclid(IVec3::splat(256));
            assert!(v.cmpge(pb.min).all() && v.cmplt(pb.max).all());
        }
    });
}
