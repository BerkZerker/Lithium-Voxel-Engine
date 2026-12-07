//! The voxel cloud layer's per-frame placement: [`CloudFrame`] (part of
//! the sky readers' `SkyFrameUniform`) and how [`cloud_frame`] derives
//! it from the settings, the camera, the wind and the presentation time.

use bytemuck::{Pod, Zeroable};
use glam::DVec3;
use lithium_core::clouds::CloudField;
use lithium_core::wind::PrevailingWind;

use super::{BLOCK_CELLS, MAX_CLOUD_LEVELS, WINDOW_CELLS};
use crate::settings::RenderSettings;

/// One cloud level's window this frame (`CloudFrame::level`): level `k`
/// has cells `2^k` times the field's, in a window of [`WINDOW_CELLS`]
/// columns of its own around the camera.
///
/// WGSL twin: `CloudLevel` in `cloud_field.wgsl` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct CloudLevel {
    /// Level-`k` cloud-space column of the window's texel (0, 0), a
    /// multiple of [`BLOCK_CELLS`].
    pub origin: [i32; 2],
    /// Render-origin-relative x and z (m) of that column's min corner.
    pub corner: [f32; 2],
    /// First window row the whole-window shadow refill covers this frame
    /// (`u32::MAX`: none for this level).
    pub shadow_row: u32,
    /// Padding.
    pub pad: [u32; 3],
}

const _: () = assert!(size_of::<CloudLevel>() == 32);

/// Where the cloud cells are this frame and how they look.
///
/// WGSL twin: `CloudFrame` in `cloud_field.wgsl` (144 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct CloudFrame {
    /// Cloud-space column of the window's texel (0, 0), a multiple of
    /// [`BLOCK_CELLS`] (level 0's, `level[0].origin`).
    pub origin: [i32; 2],
    /// Render-origin-relative x and z (m) of that column's min corner this
    /// frame (the drift moves it smoothly).
    pub corner: [f32; 2],
    /// Render-origin-relative height of the layer's base (m).
    pub base_y: f32,
    /// Render-origin-relative height of the tallest column's top (m).
    pub top_y: f32,
    /// Cell edge (m).
    pub cell_m: f32,
    /// 1 / cell edge.
    pub inv_cell: f32,
    /// Columns per window edge ([`WINDOW_CELLS`]).
    pub window: u32,
    /// Tallest column, cells ([`CloudField::height_cells`]).
    pub height: u32,
    /// Field seed ([`CloudField::seed`]).
    pub seed: u32,
    /// Field coverage, 0 to 255 ([`CloudField::coverage`]).
    pub coverage: u32,
    /// Lattice periods, cells ([`CloudField::periods`]).
    pub periods: [u32; 2],
    /// Erosion lattice periods, cells ([`CloudField::erosion_periods`]).
    pub erosion_periods: [u32; 2],
    /// Erosion, 0 to 255 ([`CloudField::erosion`]).
    pub erosion: u32,
    /// Columns per block edge of the block tops ([`BLOCK_CELLS`]).
    pub block: u32,
    /// Horizontal distance (m) where the layer ends (the coarsest level's
    /// window edge).
    pub far_m: f32,
    /// Horizontal distance (m) where it starts fading out.
    pub fade_m: f32,
    /// Extinction per metre inside a cell.
    pub density: f32,
    /// Albedo of the cloud.
    pub albedo: f32,
    /// Scale of the sky light on the clouds.
    pub ambient: f32,
    /// Optical depth per metre of cloud in the ground shadow.
    pub shadow: f32,
    /// How strongly the shadow map applies (fades out as the key light
    /// sinks towards the horizon).
    pub shadow_fade: f32,
    /// The pixel of each 4x2 tile the view walks this frame (0..8;
    /// `view.rs`).
    pub phase: u32,
    /// 1 when the view's history of last frame is valid.
    pub history: u32,
    /// First window row the whole-window shadow refill covers this frame
    /// (an eighth of the rows a frame after the key light turned; level
    /// 0's, `level[0].shadow_row`).
    pub shadow_row: u32,
    /// Extinction per metre the key light sees inside the clouds
    /// (`light_density`).
    pub light_density: f32,
    /// Most cells a column's base is lifted ([`CloudField::base_lift`]).
    pub base_lift: u32,
    /// Share of the cloud's light turned to neutral grey
    /// ([`CloudSettings::white`]).
    ///
    /// [`CloudSettings::white`]: lithium_core::sky::CloudSettings::white
    pub white: f32,
    /// The level whose window `origin`, `corner` and the cell size
    /// describe: 0 in the uniform, `k` in the shaders' copies for level
    /// `k` (`cloud_lod`; the view's resolve learns whether the camera
    /// moved from its pipeline variant, `CLOUD_MOVING`).
    pub lod: u32,
    /// Cloud levels drawn this frame (1 to [`MAX_CLOUD_LEVELS`]).
    pub levels: u32,
    /// Padding.
    pub pad: [u32; 3],
}

const _: () = assert!(size_of::<CloudFrame>() == 144);

/// Every cloud level's window and the columns the field pass evaluates
/// this frame (beside [`CloudFrame`] in the sky readers' uniform).
///
/// WGSL twin: `CloudLevels` in `cloud_field.wgsl` (384 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct CloudLevels {
    /// Each level's window.
    pub level: [CloudLevel; MAX_CLOUD_LEVELS],
    /// Each level's columns the cells and shadow passes evaluate this
    /// frame, two rectangles a level (`2 k` and `2 k + 1`): level-`k`
    /// cloud-space min x, min z, width and depth (the strips a moving
    /// window uncovered, or all of it); `[0; 4]` is none.
    pub refresh: [[i32; 4]; 2 * MAX_CLOUD_LEVELS],
}

const _: () = assert!(size_of::<CloudLevels>() == 384);

/// What a frame's clouds need besides the settings.
#[derive(Debug, Clone, Copy)]
pub struct CloudInputs {
    /// Unit direction towards the frame's key light (the sun, or the
    /// moon): the shadow map's projection.
    pub key_dir: glam::Vec3,
    /// Camera position (world metres).
    pub camera: DVec3,
    /// Render origin (world metres).
    pub origin: DVec3,
    /// The world's quantised prevailing wind (the field drifts with it).
    pub wind: PrevailingWind,
    /// Presentation time (s): the world clock plus the frame's fraction
    /// of a step; at whole ticks the drift equals the field's integer
    /// drift ([`lithium_core::clouds::CloudDrift::at_tick`]).
    pub time_s: f64,
    /// Whether the camera moved since the last frame (position, orientation
    /// or field of view; not the TAA jitter): the view resolves with its
    /// moving-camera pipeline.
    pub moved: bool,
    /// How far the world is drawn horizontally (m, [`view_reach_m`]): the
    /// cloud levels reach past it ([`cloud_levels_for`]).
    pub view_m: f32,
}

/// How far the world's coarsest level reaches horizontally from the
/// camera, metres (half its window's width).
pub fn view_reach_m(world: &lithium_core::World) -> f32 {
    world.levels.last().map_or(0.0, |l| {
        l.dims.x.min(l.dims.z) as f32 * lithium_core::coords::chunk_size_m(l.lod) / 2.0
    })
}

/// Horizontal distance (m) where cloud level `k` of `cell_m` cells ends:
/// a block short of its half window (the camera may sit up to a block
/// off the window's centre).
pub fn level_far_m(cell_m: f32, k: u32) -> f32 {
    (WINDOW_CELLS / 2 - BLOCK_CELLS) as f32 * cell_m * (1u32 << k) as f32
}

/// Share of the coarsest level's reach that is fully drawn; the clouds
/// fade out over the rest.
const FADE_START: f32 = 0.7;

/// Cloud levels that cover a world drawn `view_m` metres around the
/// camera with `cell_m` cells: the fewest whose fade starts past the
/// world window's corners ([`VIEW_MARGIN`] times its reach), at most
/// `max`, so the clouds are whole over all of the terrain and fade out in
/// the sky beyond it. One while the world ends within the finest level
/// (four levels of 31 chunks: 496 m, corners at 701 m, the fade at 706
/// m); 2, 3, 4 and 5 for five to eight levels.
pub fn cloud_levels_for(view_m: f32, cell_m: f32, max: u32) -> u32 {
    let mut k = 1;
    while k < max && FADE_START * level_far_m(cell_m, k - 1) < VIEW_MARGIN * view_m {
        k += 1;
    }
    k
}

/// How far from the camera the world's window reaches at its corners,
/// as a share of its reach along an axis.
const VIEW_MARGIN: f32 = std::f32::consts::SQRT_2;

/// The integer field of `settings` (the key of the cell window: a change
/// refreshes it).
pub fn field_of(settings: &RenderSettings) -> CloudField {
    settings.sky.clouds.field()
}

/// The frame placement of the cloud layer's `levels` levels for
/// `settings` and `input` (no columns to refresh: [`CloudPass::prepare`]
/// sets them).
///
/// [`CloudPass::prepare`]: super::CloudPass::prepare
pub fn cloud_frame(
    settings: &RenderSettings,
    input: &CloudInputs,
    levels: u32,
) -> (CloudFrame, CloudLevels) {
    let c = &settings.sky.clouds;
    let field = field_of(settings);
    let drift = c.drift(input.wind);
    let cell = c.cell_m.max(0.5) as f64;
    // The drift at the presentation time, in cells (f64: exact at whole
    // ticks for hours of play): the tick times the rate.
    let ticks = input.time_s.max(0.0) * crate::passes::clouds::TICKS_PER_SECOND;
    let cell_um = drift.cell_um.max(1) as f64;
    let shift = [
        drift.per_tick_um[0] as f64 * ticks / cell_um,
        drift.per_tick_um[1] as f64 * ticks / cell_um,
    ];
    // Per level, the camera's level column less half the window, down to
    // a whole block; level k's column c covers the field's columns
    // c 2^k .. (c + 1) 2^k.
    let levels = levels.clamp(1, MAX_CLOUD_LEVELS as u32);
    let half = (WINDOW_CELLS / 2) as i64;
    let block = BLOCK_CELLS as i64;
    let mut level = [CloudLevel::zeroed(); MAX_CLOUD_LEVELS];
    for (k, l) in level.iter_mut().enumerate().take(levels as usize) {
        let scale = (1u32 << k) as f64;
        let corner_cell = |cam: f64, shift: f64| {
            let c = ((cam / cell - shift) / scale).floor() as i64 - half;
            (c.div_euclid(block) * block) as i32
        };
        let origin = [
            corner_cell(input.camera.x, shift[0]),
            corner_cell(input.camera.z, shift[1]),
        ];
        l.origin = origin;
        l.corner = [
            ((origin[0] as f64 * scale + shift[0]) * cell - input.origin.x) as f32,
            ((origin[1] as f64 * scale + shift[1]) * cell - input.origin.z) as f32,
        ];
        l.shadow_row = u32::MAX;
    }
    let base_y = (c.altitude_m as f64 - input.origin.y) as f32;
    let cell = cell as f32;
    let far_m = level_far_m(cell, levels - 1);
    let key = input.key_dir.normalize_or(glam::Vec3::Y);
    let frame = CloudFrame {
        origin: level[0].origin,
        corner: level[0].corner,
        base_y,
        top_y: base_y + field.height_cells as f32 * cell,
        cell_m: cell,
        inv_cell: 1.0 / cell,
        window: WINDOW_CELLS,
        height: field.height_cells,
        seed: field.seed,
        coverage: field.coverage,
        periods: field.periods,
        erosion_periods: field.erosion_periods,
        erosion: field.erosion,
        block: BLOCK_CELLS,
        far_m,
        fade_m: FADE_START * far_m,
        density: c.density.max(0.0),
        light_density: c.light_density.max(0.0),
        base_lift: field.base_lift,
        albedo: c.albedo.clamp(0.0, 1.0),
        ambient: c.ambient.max(0.0),
        white: c.white.clamp(0.0, 1.0),
        lod: 0,
        shadow: c.shadow.max(0.0),
        shadow_fade: if c.shadow > 0.0 {
            smoothstep(0.03, 0.12, key.y)
        } else {
            0.0
        },
        phase: 0,
        history: 0,
        shadow_row: 0,
        levels,
        pad: [0; 3],
    };
    let levels = CloudLevels {
        level,
        refresh: [[0; 4]; 2 * MAX_CLOUD_LEVELS],
    };
    (frame, levels)
}

/// The columns a window at `origin` needs evaluated when the last
/// evaluated one was at `previous` (`None`: nothing is evaluated yet):
/// the strips it uncovered, or the whole window when it jumped further
/// than its size. Cloud-space min x, min z, width, depth (of the
/// window's level).
pub fn refresh_rects(origin: [i32; 2], previous: Option<[i32; 2]>) -> [[i32; 4]; 2] {
    let w = WINDOW_CELLS as i32;
    let all = [[origin[0], origin[1], w, w], [0; 4]];
    let Some(p) = previous else {
        return all;
    };
    let d = [origin[0] - p[0], origin[1] - p[1]];
    if d[0].abs() >= w || d[1].abs() >= w {
        return all;
    }
    // Along x: the columns of the new window not in the old one, every
    // row; along z: the new rows, every column (the corner twice).
    let strip = |o: i32, d: i32| if d > 0 { (o + w - d, d) } else { (o, -d) };
    let (x0, xw) = strip(origin[0], d[0]);
    let (z0, zw) = strip(origin[1], d[1]);
    [
        if xw > 0 {
            [x0, origin[1], xw, w]
        } else {
            [0; 4]
        },
        if zw > 0 {
            [origin[0], z0, w, zw]
        } else {
            [0; 4]
        },
    ]
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::clouds::CloudDrift;

    fn input(camera: DVec3, time_s: f64) -> CloudInputs {
        CloudInputs {
            key_dir: glam::Vec3::new(0.3, 0.8, 0.2),
            camera,
            origin: DVec3::new(64.0, 0.0, -64.0),
            wind: PrevailingWind {
                sector: 0,
                speed_q: 12,
            },
            time_s,
            moved: false,
            view_m: 496.0,
        }
    }

    #[test]
    fn the_window_follows_the_camera_and_drifts_with_the_field() {
        let s = RenderSettings::default();
        let c = &s.sky.clouds;
        let (a, _) = cloud_frame(&s, &input(DVec3::new(10.0, 5.0, -3.0), 0.0), 1);
        // The camera's column (5, -2) less half the window, down to a
        // whole block.
        assert_eq!(a.origin, [-512, -520]);
        assert_eq!(a.origin.map(|o| o.rem_euclid(BLOCK_CELLS as i32)), [0, 0]);
        assert_eq!(a.corner[0], (a.origin[0] as f32 * c.cell_m) - 64.0);
        assert!((a.base_y - c.altitude_m).abs() < 1e-6);
        assert_eq!(a.top_y - a.base_y, c.cell_m * c.height_cells as f32);
        // After 10 s (200 ticks) of a 3 m/s +x wind the field moved 30 m:
        // the corner of the same cloud column is 30 m further +x, and the
        // window (around the camera in cloud space) starts 15 columns
        // lower, rounded to a block.
        let (b, _) = cloud_frame(&s, &input(DVec3::new(10.0, 5.0, -3.0), 10.0), 1);
        let drift = c.drift(input(DVec3::ZERO, 0.0).wind);
        assert_eq!(drift, CloudDrift::new(drift_wind(), 1000, c.cell_m));
        assert_eq!(drift.at_tick(200), [30_000_000, 0]);
        let moved = (b.corner[0] - (b.origin[0] - a.origin[0]) as f32 * c.cell_m) - a.corner[0];
        assert!((moved - 30.0).abs() < 1e-3, "{moved}");
        assert_eq!(b.origin[0] - a.origin[0], -16);
        assert_eq!(b.origin[1], a.origin[1]);
    }

    #[test]
    fn a_moving_window_refreshes_only_what_it_uncovered() {
        let w = WINDOW_CELLS as i32;
        assert_eq!(refresh_rects([8, -16], None), [[8, -16, w, w], [0; 4]]);
        assert_eq!(refresh_rects([8, -16], Some([8, -16])), [[0; 4], [0; 4]]);
        // One block east and one north: the new column strip and row
        // strip.
        assert_eq!(
            refresh_rects([16, -24], Some([8, -16])),
            [[16 + w - 8, -24, 8, w], [16, -24, w, 8]]
        );
        // West: the strip at the window's low edge.
        assert_eq!(
            refresh_rects([0, -16], Some([8, -16])),
            [[0, -16, 8, w], [0; 4]]
        );
        // A jump: everything.
        assert_eq!(
            refresh_rects([8 + w, 0], Some([8, 0])),
            [[8 + w, 0, w, w], [0; 4]]
        );
    }

    #[test]
    fn the_cloud_levels_reach_past_the_world() {
        // 31-chunk windows: four levels reach 496 m, eight 7,936 m.
        let reach = |n: u8| 31.0 * lithium_core::coords::chunk_size_m(n - 1) / 2.0;
        let k: Vec<u32> = (1..=8)
            .map(|n| cloud_levels_for(reach(n), 2.0, 6))
            .collect();
        assert_eq!(k, [1, 1, 1, 1, 2, 3, 4, 5]);
        for n in 1..=8u8 {
            let k = cloud_levels_for(reach(n), 2.0, 6);
            assert!(FADE_START * level_far_m(2.0, k - 1) >= VIEW_MARGIN * reach(n));
        }
        assert_eq!(cloud_levels_for(1e9, 2.0, 3), 3);
        assert_eq!(level_far_m(2.0, 0), 1008.0);
    }

    #[test]
    fn coarser_levels_cover_the_same_cloud_space() {
        let s = RenderSettings::default();
        let c = &s.sky.clouds;
        let (f, ls) = cloud_frame(&s, &input(DVec3::new(1000.0, 5.0, -3000.0), 7.3), 4);
        assert_eq!(f.levels, 4);
        assert_eq!(f.far_m, level_far_m(c.cell_m, 3));
        assert_eq!(
            (f.origin, f.corner),
            (ls.level[0].origin, ls.level[0].corner)
        );
        let cam = DVec3::new(1000.0, 5.0, -3000.0) - DVec3::new(64.0, 0.0, -64.0);
        for (k, l) in ls.level.iter().take(4).enumerate() {
            let size = c.cell_m * (1 << k) as f32;
            assert_eq!(l.origin.map(|o| o.rem_euclid(BLOCK_CELLS as i32)), [0, 0]);
            // The camera is within a block of the window's centre.
            for a in 0..2 {
                let cam = [cam.x, cam.z][a] as f32;
                let w = (cam - l.corner[a]) / size;
                let half = (WINDOW_CELLS / 2) as f32;
                assert!(
                    (half..half + BLOCK_CELLS as f32 + 1.0).contains(&w),
                    "{k} {a} {w}"
                );
            }
            // Level k's column c starts where the field's column c 2^k does.
            let fine = (l.origin[0] << k) - ls.level[0].origin[0];
            let x = ls.level[0].corner[0] + fine as f32 * c.cell_m;
            assert!((x - l.corner[0]).abs() < 1e-2, "{k}: {x} {}", l.corner[0]);
        }
    }

    fn drift_wind() -> PrevailingWind {
        PrevailingWind {
            sector: 0,
            speed_q: 12,
        }
    }
}
