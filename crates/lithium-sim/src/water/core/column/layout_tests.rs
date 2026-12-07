//! The flat form: the faces beside each face, a frozen owner's faces,
//! a rebuild in place and a relink against the full build.

use lithium_core::materials::AIR;

use super::super::tests::{T, stone, v};
use super::*;
use crate::water::core::column::geom::CELL;
use crate::water::core::column::tile::tile_of;
use crate::water::core::fluid::FluidParams;

/// The faces beside link `i` by brute force: the first X or Z face
/// but a neck, of the same axis, whose low cell is the same size a
/// cell away along the other axis and whose table overlaps.
fn beside(f: &Flat, tiles: &BTreeMap<TKey, Tile>, i: usize) -> [u32; 2] {
    let cell = |l: &FLink| match l.src {
        Src::Tile(k, j) => {
            let (x, z) = origin(k, tiles[&k].links[j as usize].a.0);
            Some((x, z, CELL))
        }
        _ => None,
    };
    let l = &f.links[i];
    if l.neck || !matches!(l.kind, Kind::X | Kind::Z) {
        return [NONE; 2];
    }
    let (x, z, d) = cell(l).expect("a tile face");
    let near = if l.kind == Kind::Z {
        [(x - d, z), (x + d, z)]
    } else {
        [(x, z - d), (x, z + d)]
    };
    let (lo, hi) = (l.y_lo, l.y_lo + l.len as i32);
    near.map(|(nx, nz)| {
        f.links
            .iter()
            .position(|o| {
                !o.neck
                    && o.kind == l.kind
                    && cell(o) == Some((nx, nz, d))
                    && o.y_lo < hi
                    && lo < o.y_lo + o.len as i32
            })
            .map_or(NONE, |c| c as u32)
    })
}

/// Frozen tiles keep their geometry, water and stored faces but
/// contribute no face owner node, including at an active boundary.
#[test]
fn frozen_owner_faces_are_omitted_without_changing_the_form() {
    let mut t = T::new(&[], 2, FluidParams::default());
    t.pour(v(-16, 0, -16), v(48, 1, 48));
    t.run(1);
    let mut tiles = t.c.tiles.clone();
    let frozen = tile_of(v(0, 0, 0));
    let tile = tiles.get_mut(&frozen).expect("the central poured tile");
    assert!(!tile.links.is_empty(), "stored faces exercise the skip");
    tile.frozen = true;
    let rest = |p: glam::IVec3| t.b.owner(p);
    let mut actual = Flat::default();
    build(&mut actual, &tiles, &t.c.blinks, &rest);
    assert!(!actual.links.is_empty(), "active neighbouring faces remain");
    assert!(actual.keys.iter().all(|k| k.0 != frozen));
    assert!(
        actual
            .links
            .iter()
            .all(|l| { !matches!(l.src, Src::Tile(k, _) if k == frozen) })
    );
    // Explicitly removing just the frozen owner's stored faces is
    // the reference omission; water and all other faces stay intact.
    tiles.get_mut(&frozen).expect("frozen tile").links.clear();
    let mut expected = Flat::default();
    build(&mut expected, &tiles, &t.c.blinks, &rest);
    assert_eq!(form(&actual), form(&expected));
}

/// A form built again in place over the last one (its arrays and scratch
/// reused) is the form built fresh, necks and the faces beside included.
#[test]
fn a_form_built_again_in_place_matches_one_built_fresh() {
    // Two basins split by a wall one voxel thick inside the cells
    // (x 1), a one-voxel hole at its foot: a covered neck.
    let basins = (v(-33, -32, -15), v(35, 0, 17), AIR);
    let wall = (v(1, -32, -15), v(2, 0, 17), stone());
    let hole = (v(1, -32, 2), v(2, -31, 3), AIR);
    let mut t = T::new(&[basins, wall, hole], 2, FluidParams::default());
    t.pour(v(-33, -32, -15), v(1, -8, 17));
    let mut reused = Flat::default();
    let (mut necks, mut besides) = (0, 0);
    for round in 0..6 {
        t.run(10 + 20 * round);
        let c = &t.c;
        let rest = |p: glam::IVec3| t.b.owner(p);
        build(&mut reused, &c.tiles, &c.blinks, &rest);
        let mut fresh = Flat::default();
        build(&mut fresh, &c.tiles, &c.blinks, &rest);
        assert_eq!(form(&reused), form(&fresh), "round {round}");
        relink(&mut reused, &c.blinks, &rest);
        assert_eq!(form(&reused), form(&fresh), "relinked, round {round}");
        for i in 0..fresh.links.len() {
            assert_eq!(
                fresh.links[i].beside,
                beside(&fresh, &c.tiles, i),
                "link {i}"
            );
            besides += fresh.links[i].beside.iter().filter(|&&b| b != NONE).count();
        }
        necks += fresh.links.iter().filter(|l| l.neck).count();
    }
    assert!(
        necks > 0 && besides > 0,
        "necks {necks}, faces beside {besides}"
    );
}

/// Water poured on a floor beside a lake runs into it; the lake's level,
/// and so its body links, change over the same spans: the core relinks its
/// form or, where the tiles' builds came out alike, keeps it (counted on
/// this core), and every relinked or kept form is the full build
/// (`check_relink`).
#[test]
fn a_pour_into_a_lake_relinks_its_form_as_the_full_build() {
    use crate::water::core::tests::{T as Core, water};
    for threads in [1, 2] {
        let mut t = Core::new(
            &[
                (v(10, -16, -20), v(40, 0, 20), AIR),
                (v(10, -16, -20), v(40, -4, 20), water()),
            ],
            threads,
        );
        // This fixture exercises link-only form changes. Depth-limited
        // rest otherwise stops the thin front on the
        // flat shelf before it can reach the lake at all.
        t.core
            .fluids_mut()
            .of_mut(water())
            .expect("water")
            .params
            .rest_reach = 0;
        t.tick();
        t.edit(v(-30, 0, -8), v(-10, 6, 8), water());
        for _ in 0..40 {
            t.tick();
        }
        assert!(
            t.core.columns.relinks + t.core.columns.kept_forms > 0,
            "no form was relinked or kept ({threads} threads)"
        );
    }
}
