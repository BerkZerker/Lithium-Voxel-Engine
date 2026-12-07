//! The held view's renderer input (`docs/systems/view-model.md`): the
//! shapes uploaded once ([`crate::Renderer::set_view_models`]) and each
//! frame's posed draws ([`crate::Renderer::set_view_model_frame`]), and
//! the CPU side of the pass's uniform (screen rectangles, the grid
//! transforms). The GPU side is `passes::view_model`.
//!
//! Presentation only: the renderer draws whatever it is handed over the
//! composited frame; it knows nothing of items, hands or animations
//! (those are `lithium_core::viewmodel` and the app's).

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, UVec2, UVec3, Vec3};

/// Posed models drawn per frame at most (the right and the left hand).
/// WGSL twin: `VIEW_MODEL_MAX_DRAWS` in `common.wgsl`.
pub const MAX_VIEW_MODEL_DRAWS: usize = 2;

/// Largest edge of a shape's grid, voxels (the shader's walk is bounded
/// by three times it). WGSL twin: `VIEW_MODEL_MAX_EDGE` in
/// `common.wgsl`; equal to `lithium_core::viewmodel::MAX_MODEL_EDGE`.
pub const MAX_VIEW_MODEL_EDGE: u32 = lithium_core::viewmodel::MAX_MODEL_EDGE;

/// Nearest view-space depth a corner may have before the shape's screen
/// rectangle is taken as the whole screen, metres.
const NEAR_M: f32 = 0.02;

/// One palette entry of a shape: what a voxel of it looks like.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ViewModelColour {
    /// Linear albedo.
    pub albedo: [f32; 3],
    /// Emitted radiance (a torch's flame), scaled by the draw's glow.
    pub emission: [f32; 3],
    /// Scale of the per-voxel colour variation (1: the world's +-8 %).
    pub variation: f32,
}

/// A small voxel grid to draw (uploaded once): `size` voxels, each 0
/// (empty) or a palette index + 1, at `x + y*size.x + z*size.x*size.y`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ViewModelShape {
    /// Grid size, voxels (each edge at most [`MAX_VIEW_MODEL_EDGE`]).
    pub size: UVec3,
    /// Palette index + 1 per voxel (0: empty).
    pub voxels: Vec<u32>,
    /// The palette.
    pub palette: Vec<ViewModelColour>,
}

/// One posed shape this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewModelDraw {
    /// Index into the shapes of [`crate::Renderer::set_view_models`].
    pub shape: usize,
    /// From the shape's grid (voxel units from its corner) to view space
    /// (metres; x right, y up, z forward).
    pub grid_to_view: Mat4,
    /// Emission scale: 1 lit, 0 dark (an unlit torch).
    pub glow: f32,
}

/// The light a held model gives (the held torch's flame), in view space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewModelLight {
    /// Where it is, metres in view space.
    pub position: Vec3,
    /// Radiance of its glowing surface.
    pub radiance: [f32; 3],
    /// Area of the glowing surface it shows, square metres.
    pub area_m2: f32,
}

/// What the held view draws this frame. The default draws nothing, and
/// a frame that draws nothing records no pass: its bytes are those of a
/// renderer without the held view.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ViewModelFrame {
    /// The posed shapes (`None`: that slot draws nothing).
    pub draws: [Option<ViewModelDraw>; MAX_VIEW_MODEL_DRAWS],
    /// Vertical field of view of the held view, degrees (its own lens).
    pub fov_y_deg: f32,
    /// The held torch's light on the models.
    pub light: Option<ViewModelLight>,
}

impl ViewModelFrame {
    /// Whether any slot draws.
    pub fn is_empty(&self) -> bool {
        self.draws.iter().all(Option::is_none)
    }
}

/// One posed shape for the shader. WGSL twin: `ViewModelInstance` in
/// `view_model.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ViewModelInstance {
    /// View space to the grid (the inverse of the draw's transform).
    pub view_to_grid: [[f32; 4]; 4],
    /// World directions of the grid's +x, +y and +z (unit; w unused).
    pub axes: [[f32; 4]; 3],
    /// The screen rectangle it covers, NDC: min x, min y, max x, max y.
    pub rect: [f32; 4],
    /// Grid size (x, y, z) and its first voxel in the voxel buffer.
    pub dims: [u32; 4],
    /// x: its first palette entry; the rest unused.
    pub extra: [u32; 4],
    /// x: the glow; the rest unused.
    pub params: [f32; 4],
}
const _: () = assert!(size_of::<ViewModelInstance>() == 176);

/// The pass's uniform. WGSL twin: `ViewModelUniform` in
/// `view_model.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ViewModelUniform {
    /// The draws in use, first `counts[0]`.
    pub draws: [ViewModelInstance; MAX_VIEW_MODEL_DRAWS],
    /// World directions of view space's x (right), y (up), z (forward).
    pub view_axes: [[f32; 4]; 3],
    /// tan of half the field of view across and up, output width and
    /// height in pixels.
    pub lens: [f32; 4],
    /// x: the sun's visibility at the camera (0..1); y: how much sky the
    /// camera sees (0..1); the rest unused.
    pub light: [f32; 4],
    /// The held light's view-space position and glowing area in m² (w;
    /// 0: none).
    pub torch_pos: [f32; 4],
    /// The held light's radiance (rgb).
    pub torch_color: [f32; 4],
    /// x: draws in use; the rest unused.
    pub counts: [u32; 4],
}
const _: () = assert!(size_of::<ViewModelUniform>() == 480);

/// One palette entry for the shader. WGSL twin: `ViewModelColour` in
/// `view_model.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ViewModelColourGpu {
    /// Linear albedo (rgb) and the variation scale (a).
    pub albedo: [f32; 4],
    /// Emitted radiance (rgb; a unused).
    pub emission: [f32; 4],
}
const _: () = assert!(size_of::<ViewModelColourGpu>() == 32);

/// Where a shape's voxels and palette start in the GPU buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShapeSlot {
    /// Grid size.
    pub size: UVec3,
    /// First voxel.
    pub first_voxel: u32,
    /// First palette entry.
    pub first_colour: u32,
}

/// The shapes packed for upload: every shape's voxels one after the other
/// and their palettes the same way; shapes that break the limits (an
/// edge past [`MAX_VIEW_MODEL_EDGE`], a voxel count that does not match
/// the size, a voxel naming no palette entry) are left out (`None`).
pub(crate) fn pack_shapes(
    shapes: &[ViewModelShape],
) -> (Vec<Option<ShapeSlot>>, Vec<u32>, Vec<ViewModelColourGpu>) {
    let mut slots = Vec::with_capacity(shapes.len());
    let mut voxels = Vec::new();
    let mut palette = Vec::new();
    for s in shapes {
        let n = (s.size.x * s.size.y * s.size.z) as usize;
        let fits = s.size.min_element() > 0
            && s.size.max_element() <= MAX_VIEW_MODEL_EDGE
            && s.voxels.len() == n
            && s.voxels.iter().all(|&v| v as usize <= s.palette.len());
        if !fits {
            log::warn!(
                "view-model shape {} left out: it breaks the limits",
                slots.len()
            );
            slots.push(None);
            continue;
        }
        slots.push(Some(ShapeSlot {
            size: s.size,
            first_voxel: voxels.len() as u32,
            first_colour: palette.len() as u32,
        }));
        voxels.extend_from_slice(&s.voxels);
        palette.extend(s.palette.iter().map(|c| ViewModelColourGpu {
            albedo: [c.albedo[0], c.albedo[1], c.albedo[2], c.variation],
            emission: [c.emission[0], c.emission[1], c.emission[2], 0.0],
        }));
    }
    (slots, voxels, palette)
}

/// The NDC rectangle a grid of `size` at `grid_to_view` covers through a
/// lens of `tan_half` (across, up), widened by `pad` (NDC), clamped to
/// the screen; `None` when it is off screen. A corner nearer than
/// [`NEAR_M`] (or behind the eye) makes it the whole screen.
pub(crate) fn screen_rect(
    size: UVec3,
    grid_to_view: Mat4,
    tan_half: glam::Vec2,
    pad: glam::Vec2,
) -> Option<[f32; 4]> {
    let s = size.as_vec3();
    let mut lo = glam::Vec2::splat(f32::INFINITY);
    let mut hi = glam::Vec2::splat(f32::NEG_INFINITY);
    for i in 0..8u32 {
        let c = Vec3::new(
            if i & 1 != 0 { s.x } else { 0.0 },
            if i & 2 != 0 { s.y } else { 0.0 },
            if i & 4 != 0 { s.z } else { 0.0 },
        );
        let v = grid_to_view.transform_point3(c);
        if !v.is_finite() {
            return None;
        }
        if v.z < NEAR_M {
            return Some([-1.0, -1.0, 1.0, 1.0]);
        }
        let ndc = glam::Vec2::new(v.x, v.y) / (v.z * tan_half);
        lo = lo.min(ndc);
        hi = hi.max(ndc);
    }
    let lo = (lo - pad).max(glam::Vec2::splat(-1.0));
    let hi = (hi + pad).min(glam::Vec2::splat(1.0));
    (lo.x < hi.x && lo.y < hi.y).then_some([lo.x, lo.y, hi.x, hi.y])
}

/// The uniform for `frame` at `output` pixels: each drawable slot's
/// transform, rectangle and buffer offsets, the view's axes in the world
/// (`right`, `up`, `forward`), the lens, the sun's visibility and the sky
/// openness, the held light. Returns the uniform and the draws in use
/// (0: nothing on screen).
pub(crate) fn build_uniform(
    frame: &ViewModelFrame,
    slots: &[Option<ShapeSlot>],
    view: [Vec3; 3],
    output: UVec2,
    light: [f32; 2],
) -> (ViewModelUniform, u32) {
    let mut u = ViewModelUniform::zeroed();
    let fov = frame.fov_y_deg.clamp(10.0, 150.0).to_radians();
    let aspect = output.x.max(1) as f32 / output.y.max(1) as f32;
    let ty = (fov * 0.5).tan();
    let tan_half = glam::Vec2::new(ty * aspect, ty);
    // Two pixels of margin: the four samples a pixel takes reach past
    // its centre.
    let pad = glam::Vec2::new(4.0 / output.x.max(1) as f32, 4.0 / output.y.max(1) as f32);
    let to_world = |d: Vec3| view[0] * d.x + view[1] * d.y + view[2] * d.z;
    let mut n = 0usize;
    for d in frame.draws.iter().flatten() {
        let Some(Some(slot)) = slots.get(d.shape) else {
            continue;
        };
        let m = d.grid_to_view;
        let Some(rect) = screen_rect(slot.size, m, tan_half, pad) else {
            continue;
        };
        let inv = m.inverse();
        if !inv.is_finite() {
            continue;
        }
        let axis = |a: Vec3| {
            let w = to_world(a).normalize_or_zero();
            [w.x, w.y, w.z, 0.0]
        };
        u.draws[n] = ViewModelInstance {
            view_to_grid: inv.to_cols_array_2d(),
            axes: [
                axis(m.x_axis.truncate()),
                axis(m.y_axis.truncate()),
                axis(m.z_axis.truncate()),
            ],
            rect,
            dims: [slot.size.x, slot.size.y, slot.size.z, slot.first_voxel],
            extra: [slot.first_colour, 0, 0, 0],
            params: [d.glow.max(0.0), 0.0, 0.0, 0.0],
        };
        n += 1;
    }
    let v4 = |v: Vec3| [v.x, v.y, v.z, 0.0];
    u.view_axes = [v4(view[0]), v4(view[1]), v4(view[2])];
    u.lens = [tan_half.x, tan_half.y, output.x as f32, output.y as f32];
    u.light = [light[0].clamp(0.0, 1.0), light[1].clamp(0.0, 1.0), 0.0, 0.0];
    if let Some(l) = frame.light {
        let p = l.position;
        u.torch_pos = [p.x, p.y, p.z, l.area_m2.max(0.0)];
        u.torch_color = [l.radiance[0], l.radiance[1], l.radiance[2], 0.0];
    }
    u.counts = [n as u32, 0, 0, 0];
    (u, n as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(size: UVec3) -> ViewModelShape {
        ViewModelShape {
            size,
            voxels: vec![1; (size.x * size.y * size.z) as usize],
            palette: vec![ViewModelColour::default()],
        }
    }

    #[test]
    fn shapes_pack_one_after_the_other_and_bad_ones_are_left_out() {
        let mut bad = shape(UVec3::new(2, 2, 2));
        bad.voxels[3] = 5;
        let shapes = [
            shape(UVec3::new(2, 3, 1)),
            bad,
            shape(UVec3::new(1, 1, 4)),
            shape(UVec3::new(65, 1, 1)),
        ];
        let (slots, voxels, palette) = pack_shapes(&shapes);
        assert_eq!(slots.len(), 4);
        assert_eq!(slots[1], None);
        assert_eq!(slots[3], None);
        let (a, c) = (slots[0].unwrap(), slots[2].unwrap());
        assert_eq!((a.first_voxel, a.first_colour), (0, 0));
        assert_eq!((c.first_voxel, c.first_colour), (6, 1));
        assert_eq!(voxels.len(), 10);
        assert_eq!(palette.len(), 2);
    }

    #[test]
    fn the_rectangle_covers_the_projected_box() {
        let tan = glam::Vec2::new(1.0, 1.0);
        // A unit cube 2 m ahead, centred: NDC +-0.25 at the near face.
        let m = Mat4::from_translation(Vec3::new(-0.5, -0.5, 2.0));
        let r = screen_rect(UVec3::ONE, m, tan, glam::Vec2::ZERO).unwrap();
        assert!(
            (r[0] + 0.25).abs() < 1e-6 && (r[3] - 0.25).abs() < 1e-6,
            "{r:?}"
        );
        // Off to the right: clamped, then empty.
        let m = Mat4::from_translation(Vec3::new(10.0, 0.0, 2.0));
        assert_eq!(screen_rect(UVec3::ONE, m, tan, glam::Vec2::ZERO), None);
        // Through the eye: the whole screen.
        let m = Mat4::from_translation(Vec3::new(0.0, 0.0, -0.5));
        assert_eq!(
            screen_rect(UVec3::ONE, m, tan, glam::Vec2::ZERO),
            Some([-1.0, -1.0, 1.0, 1.0])
        );
    }

    #[test]
    fn the_uniform_holds_the_drawable_slots_only() {
        let (slots, _, _) = pack_shapes(&[shape(UVec3::new(2, 8, 2))]);
        let view = [Vec3::X, Vec3::Y, Vec3::NEG_Z];
        let draw = |shape| ViewModelDraw {
            shape,
            grid_to_view: Mat4::from_translation(Vec3::new(0.2, -0.2, 0.5))
                * Mat4::from_scale(Vec3::splat(0.02)),
            glow: 1.0,
        };
        let frame = ViewModelFrame {
            draws: [Some(draw(7)), Some(draw(0))],
            fov_y_deg: 60.0,
            light: None,
        };
        let (u, n) = build_uniform(&frame, &slots, view, UVec2::new(1920, 1080), [1.0, 0.5]);
        assert_eq!(n, 1, "the missing shape 7 is skipped");
        assert_eq!(u.counts[0], 1);
        assert_eq!(u.draws[0].dims, [2, 8, 2, 0]);
        // Grid +z is view forward, which is world -z here.
        assert_eq!(u.draws[0].axes[2], [0.0, 0.0, -1.0, 0.0]);
        // The inverse takes the grid's corner back to the origin.
        let inv = Mat4::from_cols_array_2d(&u.draws[0].view_to_grid);
        let c = inv.transform_point3(Vec3::new(0.2, -0.2, 0.5));
        assert!(c.length() < 1e-4, "{c}");
        assert_eq!(u.torch_pos[3], 0.0);
        let empty = ViewModelFrame::default();
        assert!(empty.is_empty());
        assert_eq!(
            build_uniform(&empty, &slots, view, UVec2::ONE, [0.0; 2]).1,
            0
        );
    }
}
