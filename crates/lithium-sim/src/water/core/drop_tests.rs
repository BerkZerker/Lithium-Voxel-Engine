//! Water dropped on a still lake: it joins the lake with at most a local
//! disturbance, the lake stays one body and is at rest again within a few
//! seconds.

use super::tests::{F, T, v, water};
use lithium_core::materials::AIR;

/// A lake 12 m wide and 1.5 m deep, surface at `y = -8`, half a metre
/// under its banks (a lake full to the brim spills the drop's water onto
/// the plain around it, a sheet spreading to the window's edge).
fn lake() -> T {
    T::new(
        &[
            (v(-96, -32, -96), v(96, 0, 96), AIR),
            (v(-96, -32, -96), v(96, -8, 96), water()),
        ],
        2,
    )
}

/// A 1.5 x 0.75 x 1.5 m block of water placed on a lake's surface (6
/// water steps a tick at 30 a second: 5 ticks a second). The drop raises
/// the lake by 0.19 voxel, under the join bound of a voxel, so the lake
/// takes it in without waking (`DROP_HEAD`, `DROP_SEAM` and `DROP_P`
/// (`k=v,...`) override parameters for tuning experiments): no column
/// water, rest in the drop's tick.
#[test]
fn a_drop_on_a_still_lake_joins_it_and_rests() {
    let mut t = lake();
    if let Ok(h) = std::env::var("DROP_HEAD")
        && let Some(f) = t.core.fluids_mut().of_mut(water())
    {
        f.params.wake_head = h.parse().expect("a head");
    }
    if let Ok(list) = std::env::var("DROP_P")
        && let Some(f) = t.core.fluids_mut().of_mut(water())
    {
        for kv in list.split(',') {
            let (k, v) = kv.split_once('=').expect("k=v");
            let x: u32 = v.parse().expect("a number");
            let q = &mut f.params;
            match k {
                "theta" => q.theta_per_mille = x,
                "quiet" => q.snap_quiet_ms = x,
                "reversal" => q.reversal_per_mille_s = x,
                "tiles" => q.wake_tiles = x,
                "cap" => q.wave_cap_per_mille = x,
                _ => panic!("{k}"),
            }
        }
    }
    if let Ok(h) = std::env::var("DROP_SEAM")
        && let Some(f) = t.core.fluids_mut().of_mut(water())
    {
        f.params.seam_per_mille = h.parse().expect("a seam");
    }
    for _ in 0..10 {
        t.tick();
    }
    assert!(t.core.is_at_rest(), "the lake rests before the drop");
    assert_eq!(t.core.stats().bodies, 1);
    let vol = t.core.body_at(v(0, -20, 0)).expect("the lake").volume();
    t.edit(v(-12, -8, -12), v(12, 4, 12), water());
    let (mut most, mut rest, mut many) = (0i64, None, None);
    for i in 0..200 {
        t.tick();
        let s = *t.core.stats();
        most = most.max(t.core.column_fill() / F);
        eprintln!(
            "tick {i}: bodies {} tiles {} wet_spans {} ready {} fill {} streams {} woken {} snapped {}",
            s.bodies,
            s.awake_tiles,
            s.columns.wet_spans,
            s.columns.ready,
            t.core.column_fill() / F,
            s.streams,
            s.columns.woken,
            s.columns.snapped
        );
        if i >= 10 && s.bodies > 1 {
            many.get_or_insert(i);
        }
        if t.core.is_at_rest() && t.core.column_fill() == 0 {
            rest = Some(i);
            break;
        }
    }
    eprintln!("most {most} rest {rest:?} many bodies from {many:?}");
    assert!(
        many.is_none(),
        "one body 2 s after the drop (tick {many:?})"
    );
    // The drop's own tiles (a block of 4 x 4) at most.
    assert!(most <= 16 * 32 * 32 * 25, "woken {most} voxels");
    assert!(rest.is_some_and(|r| r < 25), "at rest within 5 s: {rest:?}");
    assert_eq!(t.core.stats().bodies, 1, "one body at rest");
    let lake = t.core.body_at(v(0, -20, 0)).expect("the lake");
    assert_eq!(lake.volume(), vol + 24 * 12 * 24 * F, "the drop's water");
    assert!(lake.level() > -8 * F && lake.level() < -7 * F);
    assert_eq!(
        t.wet_in(v(-16, -7, -16), v(16, 8, 16)),
        0,
        "the block is gone"
    );
}

/// A dam's worth placed on the same lake (a 4 x 1 x 4 m block, 1.8 voxels of
/// rise) is more than the lake shows as a level: it wakes the lake and runs as
/// columns.
#[test]
fn a_dam_s_worth_on_a_still_lake_wakes_it() {
    let mut t = lake();
    for _ in 0..10 {
        t.tick();
    }
    t.edit(v(-32, -8, -32), v(32, 8, 32), water());
    t.tick();
    assert!(t.core.stats().columns.woken > 0, "the lake woke");
    assert!(t.core.column_fill() > 0, "the block runs as columns");
}

/// A drop booked by a save's settle joins the lake there: the run after a
/// load matches the run that saved without loading.
#[test]
fn a_drop_saved_before_its_tick_joins_the_same() {
    let run = |load: bool| {
        let mut t = lake();
        for _ in 0..10 {
            t.tick();
        }
        t.edit(v(-12, -8, -12), v(12, 4, 12), water());
        t.save(load);
        for _ in 0..5 {
            t.tick();
        }
        assert!(t.core.is_at_rest() && t.core.column_fill() == 0);
        (t.core.digest(), t.core.stats().bodies)
    };
    let (a, b) = (run(false), run(true));
    assert_eq!(a, b);
    assert_eq!(a.1, 1);
}

/// Debug: the wet spans not quiet after the last tick, by kind.
#[allow(dead_code)] // manual diagnostic helper
fn loud(t: &T, detail: bool) {
    use super::column::geom::NONE;
    let (f, w) = (&t.core.columns.flat, &t.core.columns.work);
    let n = f.spans();
    let mut on = std::collections::BTreeMap::<(bool, i32), u32>::new();
    let mut shown = 0;
    let mut lv = (i64::MAX, i64::MIN);
    for i in 0..n {
        if w.vol[i] <= 0 || (w.quiet[i] > 0 && !detail) {
            continue;
        }
        let b = f.on_body[i];
        *on.entry((b != NONE, f.geo[i].floor)).or_default() += 1;
        lv.0 = lv.0.min(w.level[i]);
        lv.1 = lv.1.max(w.level[i]);
        if detail && shown < 8 {
            shown += 1;
            let lb = if b == NONE { 0 } else { w.level[b as usize] };
            let mut fast = (0i64, 0i64, 0u8);
            for &e in &f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize] {
                let j = (e >> 1) as usize;
                if w.flux[j].abs() > fast.0.abs() {
                    fast = (w.flux[j], w.area[j].0, f.links[j].kind as u8);
                }
            }
            let nb: Vec<_> = f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                .iter()
                .map(|&e| {
                    let l = &f.links[(e >> 1) as usize];
                    let o = if e & 1 == 1 { l.a } else { l.b } as usize;
                    let fl = if o < n { f.geo[o].floor } else { 999 };
                    let j = (e >> 1) as usize;
                    if false {
                        eprintln!(
                            "    side len {} sill {} area {:?} newf {} scaled {} carry {}",
                            l.len, l.sill, w.area[j], w.newf[j], w.scaled[j], w.carry[j]
                        );
                    }
                    (l.kind as u8, fl, w.level[o] + 8000, w.flux[j], w.area[j].0)
                })
                .collect();
            let mm = |q: i64, a: i64| q.abs() * w.substeps as i64 * 30 * 1000 / (16 * a.max(1));
            let sp = nb.iter().map(|x| mm(x.3, x.4)).max();
            eprintln!(
                "  span {i} q {} level {} dl {} speed {sp:?} k {} key {:?} on {} lb {} floor {} vol {} nb {nb:?}",
                w.quiet[i],
                w.level[i] + 8000,
                w.level[i] - w.prev[i],
                w.substeps,
                f.keys[i],
                b != NONE,
                lb + 8000,
                f.geo[i].floor,
                w.vol[i]
            );
        }
    }
    eprintln!("  loud {on:?} levels {lv:?}");
    if detail {
        let mut row: Vec<(i32, i64)> = (0..n)
            .filter(|&i| f.keys[i].1 / 8 == 0 && f.keys[i].0.1 == 0 && f.geo[i].floor == -32)
            .map(|i| {
                (
                    f.keys[i].0.0 * 32 + (f.keys[i].1 % 8) as i32 * 4,
                    w.level[i] + 8000,
                )
            })
            .collect();
        row.sort_unstable();
        eprintln!("  row {row:?}");
    }
}

/// A 1 m sphere poured as the brush pours (filled from its centre, only the
/// air there) on a lake whose top layer is partial joins the lake: no
/// column water, one body, the lake's volume up by the voxels poured.
#[test]
fn a_pour_on_a_partial_top_layer_joins_the_lake() {
    let mut t = lake();
    for _ in 0..10 {
        t.tick();
    }
    t.edit(v(-12, -8, -12), v(12, 4, 12), water());
    t.tick();
    let vol = t.core.body_at(v(0, -20, 0)).expect("the lake").volume();
    assert!(vol.rem_euclid(F * 192 * 192) != 0, "a partial top layer");
    let c = glam::DVec3::new(0.5, -6.5, 0.5);
    let e = lithium_core::Edit::Sphere {
        center: c / 16.0,
        radius: 1.0,
        material: water(),
    };
    let f = lithium_core::FixedEdit::from_edit(&e).filling_from(c.floor().as_ivec3());
    t.w.issue(lithium_core::CommandKind::Edit(f)).expect("pour");
    for _ in 0..3 {
        t.tick();
        assert_eq!(t.core.column_fill(), 0, "no column water");
        assert_eq!(t.core.stats().bodies, 1);
    }
    let after = t.core.body_at(v(0, -20, 0)).expect("the lake").volume();
    assert!(after > vol, "the lake took the pour");
}
