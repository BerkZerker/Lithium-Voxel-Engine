//! Tests of the biomes' newer landforms: the salt flats (the playa's
//! levelled floor, the crack rule), the karst towers, a glacier's
//! crevasses and basalt columns.

use glam::{Vec2, Vec3};

/// A point of seed 1's test world well inside a salt flat (its 3 x 3
/// neighbours 24 m apart all salt flat) on level land (the smoothed
/// level's slope under the playa's), nearest the origin.
fn inside_a_salt_flat(g: &crate::GeneratorPipeline) -> Vec2 {
    let t = g.terrain();
    let l = t.fields.landforms.as_ref().expect("landforms");
    let level = |p: Vec2| l.level(&t.fields.relief, p.x, p.y).1 < super::landforms::LEVEL_SLOPE.0;
    let table = t.biomes.as_deref().expect("the test world has biomes");
    let b = table.index_of("salt_flat").expect("salt_flat") as u8;
    let is = |p: Vec2| {
        let h = g.height_at(p.x, p.y);
        h > t.fields.sea_level + 1.0 && table.at(&t.fields, p.x, p.y, h).a == b
    };
    let mut best: Option<Vec2> = None;
    for k in -100..=100 {
        for i in -100..=100 {
            let p = Vec2::new(i as f32, k as f32) * 24.0;
            if best.is_some_and(|q| q.length() <= p.length()) || !is(p) || !level(p) {
                continue;
            }
            let inside = (-1..=1)
                .all(|dz| (-1..=1).all(|dx| is(p + Vec2::new(dx as f32, dz as f32) * 24.0)));
            if inside {
                best = Some(p);
            }
        }
    }
    best.expect("a salt flat within 2.4 km")
}

#[test]
fn a_salt_flat_is_level_and_cracked() {
    let g = crate::testutil::world_pipeline(1);
    let p = inside_a_salt_flat(&g);
    // Level: over 20 x 20 m the floor stays within a metre and a half
    // (the levelled land's gentle tilt; dunes and terraces gone). The
    // terrain's field, without the lake beds and channels the water
    // stages cut.
    let f = &g.terrain().fields;
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for k in -10..=10 {
        for i in -10..=10 {
            let h = f.height(p.x + i as f32, p.y + k as f32);
            (lo, hi) = (lo.min(h), hi.max(h));
        }
    }
    assert!(hi - lo < 1.5, "{p}: the floor spans {lo}..{hi}");
    // Cracked: the crust (limestone) with gravel lines through it.
    let h = g.height_at(p.x, p.y);
    let c = lithium_core::coords::world_to_chunk(Vec3::new(p.x, h - 0.2, p.y), 0);
    let mut b = crate::ChunkBuilder::new();
    let (_, v) = super::tests::voxels(&g, 0, c * 64, &mut b);
    let count = |m: u8| v.iter().filter(|&&x| x == m).count();
    let mats = crate::testutil::world_materials();
    let id = |n: &str| mats.id_of(n).expect("material");
    let (crust, cracks) = (count(id("limestone")), count(id("gravel")));
    assert!(
        cracks > 50 && crust > 4 * cracks,
        "{p} chunk {c}: crust {crust}, cracks {cracks}"
    );
}

/// The karst tower of seed 1's test world nearest the origin: its
/// centre (the highest landform offset on a 4 m grid) and that offset.
fn nearest_tower(g: &crate::GeneratorPipeline) -> (Vec2, f32) {
    let f = &g.terrain().fields;
    let l = f.landforms.as_ref().expect("landforms");
    let mut best: Option<(Vec2, f32)> = None;
    for ring in 0i32..300 {
        for k in -ring..=ring {
            for i in -ring..=ring {
                if i.abs() != ring && k.abs() != ring {
                    continue;
                }
                let p = Vec2::new(i as f32, k as f32) * 8.0;
                let h = l.relief_height(&f.relief, p.x, p.y);
                let o = l.at(p.x, p.y, h).offset;
                if o > 20.0 && best.is_none_or(|b| o > b.1) {
                    best = Some((p, o));
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    // Climb to the top on a 1 m grid.
    let (mut p, _) = best.expect("a karst tower within 2.4 km");
    let mut top = 0.0;
    for k in -10..=10 {
        for i in -10..=10 {
            let q = p + Vec2::new(i as f32, k as f32);
            let h = l.relief_height(&f.relief, q.x, q.y);
            let o = l.at(q.x, q.y, h).offset;
            if o > top {
                (top, p) = (o, q);
            }
        }
    }
    (p, top)
}

#[test]
fn karst_towers_are_steep_round_and_agree_across_chunk_borders() {
    use lithium_core::coords::world_to_chunk;
    let g = crate::testutil::world_pipeline(1);
    let (c, height) = nearest_tower(&g);
    assert!((31.0..=70.5).contains(&height), "{c}: {height} m");
    // Steep flanks: walking out along +x the ground falls over 4 m within
    // a metre somewhere, and the tower is gone within 32 m.
    let top = g.height_at(c.x, c.y);
    let (mut steepest, mut last, mut foot) = (0.0f32, top, None);
    for i in 1..=40 {
        let h = g.height_at(c.x + i as f32, c.y);
        steepest = steepest.max(last - h);
        last = h;
        if foot.is_none() && h < top - height + 3.0 {
            foot = Some(i);
        }
    }
    assert!(steepest > 4.0, "{c}: steepest {steepest} m a metre");
    assert!(foot.is_some_and(|i| i <= 32), "{c}: foot at {foot:?}");
    // A flank's chunk agrees with a box straddling its borders.
    let x = (1..=40)
        .map(|i| c.x + i as f32)
        .find(|&x| g.height_at(x, c.y) < top - 0.5 * height)
        .expect("a flank");
    let mid = top - 0.5 * height;
    let k = world_to_chunk(Vec3::new(x, mid, c.y), 0);
    for (lo, axis) in [
        (k - glam::IVec3::X, glam::IVec3::X),
        (k - glam::IVec3::Y, glam::IVec3::Y),
    ] {
        assert_eq!(
            super::tests::straddle_mismatches_at(&g, lo, axis, 32),
            0,
            "{k} axis {axis}"
        );
    }
}

/// T6: the test world's glaciers are cut by crevasses: within 2.4 km of
/// the origin, glacier columns over 5 m down a crack, most of them
/// within 6 m of a wall over 5 m tall.
#[test]
fn glaciers_have_crevasses() {
    let g = crate::testutil::world_pipeline(1);
    let t = g.terrain();
    let table = t.biomes.as_deref().expect("biomes");
    let glacier = table.index_of("glacier").expect("glacier") as u8;
    let l = t.fields.landforms.as_ref().expect("landforms");
    let (mut cracks, mut walls) = (0, 0);
    for k in -150..=150 {
        for i in -150..=150 {
            let (x, z) = (i as f32 * 16.0, k as f32 * 16.0);
            let h = l.relief_height(&t.fields.relief, x, z);
            let c = table.climate(x, z, h, t.fields.sea_level);
            if table.mix(&c).a != glacier {
                continue;
            }
            let o = l.at(x, z, h).offset;
            if o < -5.0 {
                cracks += 1;
                // A sheer wall within a few metres across the crack.
                walls += (1..=6).any(|d| {
                    let z2 = z + d as f32;
                    let h2 = l.relief_height(&t.fields.relief, x, z2);
                    l.at(x, z2, h2).offset - o > 5.0
                }) as u32;
            }
        }
    }
    assert!(cracks > 20, "{cracks} crevasse samples");
    assert!(walls * 10 > cracks * 6, "{walls} of {cracks} by a wall");
}

/// T5: the test world's basalt holds column fields: within 2.4 km of the
/// origin, basalt columns over 1 m tall of many heights, flat-topped
/// (one offset over each column), their chunks agreeing across borders.
#[test]
fn basalt_columns_are_flat_topped_and_agree_across_chunk_borders() {
    use lithium_core::coords::world_to_chunk;
    let g = crate::testutil::world_pipeline(1);
    let t = g.terrain();
    let table = t.biomes.as_deref().expect("biomes");
    let basalt = table.index_of("basalt").expect("basalt") as u8;
    let l = t.fields.landforms.as_ref().expect("landforms");
    let offset = |x: f32, z: f32| l.at(x, z, l.relief_height(&t.fields.relief, x, z)).offset;
    let (mut columns, mut flat) = (Vec::new(), 0);
    for k in -150..=150 {
        for i in -150..=150 {
            let (x, z) = (i as f32 * 16.0, k as f32 * 16.0);
            let h = l.relief_height(&t.fields.relief, x, z);
            let c = table.climate(x, z, h, t.fields.sea_level);
            let o = offset(x, z);
            if table.mix(&c).a != basalt || o < 1.0 {
                continue;
            }
            columns.push((x, z, o));
            flat += [(0.2, 0.0), (-0.2, 0.0), (0.0, 0.2), (0.0, -0.2)]
                .iter()
                .all(|&(dx, dz)| (offset(x + dx, z + dz) - o).abs() < 1e-3)
                as u32;
        }
    }
    assert!(columns.len() > 20, "{} column samples", columns.len());
    assert!(
        flat * 10 > columns.len() as u32 * 7,
        "{flat} of {} flat",
        columns.len()
    );
    let mut heights: Vec<i32> = columns.iter().map(|c| (c.2 * 10.0) as i32).collect();
    heights.sort_unstable();
    heights.dedup();
    assert!(heights.len() > 10, "{} column heights", heights.len());
    let (x, z, _) = columns[0];
    let k = world_to_chunk(Vec3::new(x, g.height_at(x, z), z), 0);
    for (lo, axis) in [
        (k - glam::IVec3::X, glam::IVec3::X),
        (k - glam::IVec3::Z, glam::IVec3::Z),
    ] {
        assert_eq!(
            super::tests::straddle_mismatches_at(&g, lo, axis, 32),
            0,
            "{k} axis {axis}"
        );
    }
}

/// T4: the test world's fjord nearest the origin is drowned well inland
/// (a floor over 6 m under the sea, the land share over 0.95), and no
/// air under the sea level touches its water in the 3 x 3 chunks around
/// it from the floor to the surface (no cave opens beside it).
#[test]
fn a_fjord_is_drowned_and_holds_no_cave_beside_its_water() {
    use lithium_core::coords::world_to_chunk;
    use lithium_core::materials::AIR;
    use lithium_core::testutil::mat::WATER;
    let g = crate::testutil::world_pipeline(1);
    let f = g.fields();
    let sea = f.sea_level;
    let p = (0..250)
        .find_map(|ring: i32| {
            (-ring..=ring)
                .flat_map(|k| (-ring..=ring).map(move |i| (i, k)))
                .filter(|(i, k)| i.abs() == ring || k.abs() == ring)
                .map(|(i, k)| Vec2::new(i as f32, k as f32) * 16.0)
                .find(|p| {
                    let r = f.relief.sample(p.x, p.y);
                    r.fjord > 0.9 && r.land > 0.95 && g.height_at(p.x, p.y) < sea - 6.0
                })
        })
        .expect("a fjord within 4 km");
    let floor = g.height_at(p.x, p.y);
    let lo = world_to_chunk(Vec3::new(p.x, floor - 2.0, p.y), 0);
    let hi = world_to_chunk(Vec3::new(p.x, sea, p.y), 0);
    let vs = 1.0 / 16.0;
    let mut b = crate::ChunkBuilder::new();
    let (mut wet, mut leaks) = (0usize, 0usize);
    for cz in lo.z - 1..=lo.z + 1 {
        for cx in lo.x - 1..=lo.x + 1 {
            for cy in lo.y..=hi.y {
                let min = glam::IVec3::new(cx, cy, cz) * 64;
                let (_, v) = super::tests::voxels(&g, 0, min, &mut b);
                let at = |x: i32, y: i32, z: i32| v[(x + y * 64 + z * 64 * 64) as usize];
                for z in 1..63 {
                    for y in 1..63 {
                        for x in 1..63 {
                            if at(x, y, z) != WATER {
                                continue;
                            }
                            wet += 1;
                            let below_sea = |y: i32| ((min.y + y) as f32 + 0.5) * vs < sea - 0.2;
                            leaks += [
                                (1, 0, 0),
                                (-1, 0, 0),
                                (0, 1, 0),
                                (0, -1, 0),
                                (0, 0, 1),
                                (0, 0, -1),
                            ]
                            .iter()
                            .filter(|(dx, dy, dz)| {
                                at(x + dx, y + dy, z + dz) == AIR && below_sea(y + dy)
                            })
                            .count();
                        }
                    }
                }
            }
        }
    }
    assert!(wet > 100_000, "{p}: {wet} water voxels");
    assert_eq!(leaks, 0, "{p}: air beside the fjord's water");
}

/// T6: the test world's glacier fills its hollows with ice: where its
/// fill is full and no crevasse cuts it, ground that lay over 2 m under
/// the land's smoothed level plus 6 m stands exactly there.
#[test]
fn glaciers_fill_their_hollows_with_ice() {
    let g = crate::testutil::world_pipeline(1);
    let t = g.terrain();
    let f = &t.fields;
    let l = f.landforms.as_ref().expect("landforms");
    let mut filled = 0;
    for k in -150..=150 {
        for i in -150..=150 {
            let (x, z) = (i as f32 * 16.0, k as f32 * 16.0);
            let h = l.relief_height(&f.relief, x, z);
            let s = l.at(x, z, h);
            if s.fill.0 < 1.0 || s.offset != 0.0 {
                continue;
            }
            let (level, _) = l.level(&f.relief, x, z);
            let top = level + s.fill.1;
            if top - h > 2.0 {
                filled += 1;
                let ground = f.landform_height(x, z);
                assert!((ground - top).abs() < 1e-3, "{x},{z}: {ground} for {top}");
            }
        }
    }
    assert!(filled > 20, "{filled} filled samples");
}

/// T5: the test world's coastal column fields stand on the coast:
/// within 2.4 km of the origin, columns of the `basalt_coast` biome over
/// 1 m tall, each on relief ground within the band and its fade (8 m
/// under to 14 m over the sea) and the coastal strip of the land share,
/// and a chunk of them agrees across its borders.
#[test]
fn coastal_columns_stand_on_the_coast() {
    use lithium_core::coords::world_to_chunk;
    let g = crate::testutil::world_pipeline(1);
    let t = g.terrain();
    let f = &t.fields;
    let table = t.biomes.as_deref().expect("biomes");
    let coast = table.index_of("basalt_coast").expect("basalt_coast") as u8;
    let l = f.landforms.as_ref().expect("landforms");
    let mut columns = Vec::new();
    for k in -150..=150 {
        for i in -150..=150 {
            let (x, z) = (i as f32 * 16.0, k as f32 * 16.0);
            let r = f.relief_sample(x, z);
            if l.at(x, z, r.height).offset < 1.0 || table.at(f, x, z, g.height_at(x, z)).a != coast
            {
                continue;
            }
            let over = r.height - f.sea_level;
            assert!((-8.0..=14.0).contains(&over), "{x},{z}: {over} m");
            assert!((0.6..0.999).contains(&r.land), "{x},{z}: land {}", r.land);
            columns.push((x, z));
        }
    }
    assert!(columns.len() > 20, "{} column samples", columns.len());
    let (x, z) = columns[0];
    let k = world_to_chunk(Vec3::new(x, g.height_at(x, z), z), 0);
    for (lo, axis) in [
        (k - glam::IVec3::X, glam::IVec3::X),
        (k - glam::IVec3::Z, glam::IVec3::Z),
    ] {
        assert_eq!(
            super::tests::straddle_mismatches_at(&g, lo, axis, 32),
            0,
            "{k} axis {axis}"
        );
    }
}
