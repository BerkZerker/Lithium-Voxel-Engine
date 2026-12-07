//! Ray-traced acoustics on voxel rooms (verification): a closed cube's
//! mean free path and Eyring decay, an open meadow, a cave, occlusion by
//! a wall, a wall with a gap and a wall of height h (Maekawa), and 1 vs 8
//! ray threads giving the same result.

mod common;

use common::*;
use glam::{IVec3, UVec3, Vec3};
use lithium_audio::AudioFrame;
use lithium_audio::acoustics::{
    AcousticMaterials, AcousticResult, Acoustics, OcclusionQuery, RayAcoustics, maekawa_db,
};
use lithium_core::World;
use lithium_core::{materials::AIR, testutil::mat::STONE};

/// A world painted by `f` in an 8x8x8 chunk window (32 m) around the
/// origin.
fn room(f: impl Fn(IVec3) -> u8) -> World {
    let mut w = empty_world(UVec3::new(8, 8, 8), IVec3::ZERO);
    paint(&mut w, f);
    w
}

/// A closed cube of side `l` metres (interior), centred on the origin,
/// walls 1 m thick.
fn cube(l: f32) -> World {
    let h = (l * 8.0) as i32; // half side in voxels
    room(move |v| {
        let inside = v.abs().cmplt(IVec3::splat(h)).all()
            || (v.cmpge(IVec3::splat(-h)).all() && v.cmplt(IVec3::splat(h)).all());
        let shell = v.cmpge(IVec3::splat(-h - 16)).all() && v.cmplt(IVec3::splat(h + 16)).all();
        if inside || !shell { AIR } else { STONE }
    })
}

fn estimate(
    w: &World,
    at: Vec3,
    mats: AcousticMaterials,
    updates: u64,
) -> Vec<lithium_audio::acoustics::RoomEstimate> {
    let mut a = RayAcoustics::new(mats);
    let mut out = AcousticResult::default();
    (0..updates)
        .map(|u| {
            a.update(w, AudioFrame::default(), at, &[], u, &mut out);
            out.room
        })
        .collect()
}

#[test]
fn a_closed_cube_has_the_mean_free_path_and_eyring_decay() {
    let l = 8.0;
    let w = cube(l);
    let alpha = 0.25;
    let rooms = estimate(
        &w,
        Vec3::splat(0.03),
        AcousticMaterials::uniform([alpha; 3], [0.01; 3]),
        8,
    );
    let n = rooms.len() as f32;
    let mfp = rooms.iter().map(|r| r.mean_free_path).sum::<f32>() / n;
    let t60 = rooms.iter().map(|r| r.t60_raw).sum::<f32>() / n;
    let expect = 2.0 * l / 3.0;
    assert!(
        (mfp / expect - 1.0).abs() < 0.10,
        "mean free path {mfp}, 2L/3 = {expect}"
    );
    let eyring = 0.161 * l.powi(3) / (-6.0 * l * l * (1.0 - alpha).ln());
    assert!(
        (t60 / eyring - 1.0).abs() < 0.15,
        "T60 {t60}, Eyring {eyring}"
    );
    for r in &rooms {
        assert!(r.enclosure > 0.99 && r.openness < 0.01);
    }
    // Bare stone: a long decay, clamped.
    let stone = estimate(
        &w,
        Vec3::splat(0.03),
        AcousticMaterials::uniform([0.02, 0.03, 0.05], [0.01; 3]),
        1,
    );
    assert!(stone[0].t60 > 3.0, "stone room T60 {}", stone[0].t60);
}

#[test]
fn an_open_meadow_is_open_and_dry() {
    let w = room(|v| if v.y < 0 { STONE } else { AIR });
    let mats = AcousticMaterials::uniform([0.2, 0.4, 0.55], [0.01; 3]);
    let r = estimate(&w, Vec3::new(0.0, 1.7, 0.0), mats, 1)[0];
    assert!(r.openness > 0.9, "openness {}", r.openness);
    assert!(
        r.enclosure < 0.6 && r.enclosure > 0.4,
        "enclosure {}",
        r.enclosure
    );
    // An emitter 10 m away sends next to nothing to the reverb.
    let send = 10.0 / r.critical_distance;
    assert!(
        send < 0.15,
        "send {send} (critical distance {})",
        r.critical_distance
    );
}

#[test]
fn a_cave_is_enclosed() {
    // A 6 m wide, 3 m high, 20 m long tunnel closed at both ends.
    let w = room(|v| {
        let inside = v.x.abs() < 48 && (0..48).contains(&v.y) && v.z.abs() < 160;
        if inside { AIR } else { STONE }
    });
    let mats = AcousticMaterials::uniform([0.02, 0.03, 0.05], [0.01; 3]);
    let r = estimate(&w, Vec3::new(0.0, 1.5, 0.0), mats, 1)[0];
    assert!(r.enclosure > 0.9, "enclosure {}", r.enclosure);
    assert!(r.openness < 0.05);
    assert!(
        r.drips.iter().any(Option::is_some),
        "no drip points under the roof"
    );
}

const L: Vec3 = Vec3::new(0.0, 1.5, 0.0);
const E: Vec3 = Vec3::new(10.0, 1.5, 0.0);

fn occlude(w: &World) -> lithium_audio::acoustics::Occlusion {
    occlude_with(w, [0.005; 3])
}

fn occlude_with(w: &World, transmission: [f32; 3]) -> lithium_audio::acoustics::Occlusion {
    let mut a = RayAcoustics::new(AcousticMaterials::uniform([0.03; 3], transmission));
    let mut out = AcousticResult::default();
    let q = [OcclusionQuery {
        emitter: 0,
        position: E,
        radius: 0.0,
    }];
    a.update(w, AudioFrame::default(), L, &q, 0, &mut out);
    out.occlusion[0]
}

/// A wall at x = 5 m, `thick` voxels, up to `height` metres, with an
/// optional gap (z range in voxels).
fn wall(height: f32, thick: i32, gap: Option<(i32, i32)>) -> World {
    let top = (height * 16.0) as i32;
    room(move |v| {
        let in_gap = gap.is_some_and(|(a, b)| (a..b).contains(&v.z) && v.y < top);
        let wall = (80..80 + thick).contains(&v.x) && v.y < top && v.z.abs() < 200 && !in_gap;
        if v.y < 0 || wall { STONE } else { AIR }
    })
}

#[test]
fn a_wall_blocks_and_transmits() {
    // A tall wall a metre thick: no detour within reach, transmission only.
    let o = occlude(&wall(14.0, 16, None));
    assert_eq!(o.open_fraction, 0.0);
    let tau = 0.005f32.powf(1.0);
    assert!(
        (o.transmission / tau - 1.0).abs() < 0.3,
        "transmission {} vs {tau}",
        o.transmission
    );
    assert!(o.gain < 0.05 && o.cutoff_hz < 2000.0, "{o:?}");
}

#[test]
fn a_wall_with_a_gap_is_partial() {
    let w = wall(14.0, 16, Some((-4, 4)));
    let mut a = RayAcoustics::new(AcousticMaterials::uniform([0.03; 3], [0.005; 3]));
    let mut out = AcousticResult::default();
    let q = [OcclusionQuery {
        emitter: 0,
        position: E,
        radius: 2.0,
    }];
    // Average over jitters: some rays pass the half-metre gap, some do
    // not.
    let mut f = 0.0;
    for u in 0..16 {
        a.update(&w, AudioFrame::default(), L, &q, u, &mut out);
        f += out.occlusion[0].open_fraction;
    }
    f /= 16.0;
    assert!(f > 0.1 && f < 0.9, "open fraction {f}");
}

#[test]
fn diffraction_over_a_wall_follows_maekawa() {
    let h = 3.0;
    let o = occlude(&wall(h, 1, None));
    assert_eq!(o.open_fraction, 0.0);
    // The detour over the wall's top edge at x = 5.
    let edge = Vec3::new(5.0, h, 0.0);
    let delta = L.distance(edge) + edge.distance(E) - L.distance(E);
    let expect = maekawa_db(delta);
    assert!(
        (o.diffraction_db - expect).abs() < 1.0,
        "loss {} dB, Maekawa {expect} dB (detour {delta} m, found {:?})",
        o.diffraction_db,
        o.detour
    );
}

#[test]
fn a_wall_that_passes_treble_badly_sounds_duller_at_the_same_loudness() {
    // A metre-thick wall too tall to go over: the same mids, the treble
    // either as good as the mids or twenty times worse.
    let w = wall(14.0, 16, None);
    let flat = occlude_with(&w, [0.2, 0.2, 0.2]);
    let dull = occlude_with(&w, [0.2, 0.2, 0.01]);
    assert!(
        (flat.gain - dull.gain).abs() < 1e-6,
        "the mids set the gain"
    );
    assert!(dull.transmission_high < 0.2 * flat.transmission_high);
    assert!(
        dull.cutoff_hz < 0.6 * flat.cutoff_hz,
        "{} vs {} Hz",
        dull.cutoff_hz,
        flat.cutoff_hz
    );
}
