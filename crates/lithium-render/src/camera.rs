//! Camera and its GPU uniform (ARCHITECTURE §7.1).
//!
//! The camera position is `f64` so long walks do not jitter. The GPU only
//! sees positions relative to a *render origin* (the level 0 window min
//! corner), and matrices that are camera-centred (rotation and projection
//! only), so no large magnitude ever enters an `f32` matrix.

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, Mat4, Quat, UVec2, Vec3};

/// A free camera. Looks down -Z when `yaw == pitch == roll == 0`;
/// positive yaw turns left (counter-clockwise seen from above), positive
/// pitch looks up, positive roll banks left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// World position in metres.
    pub position: DVec3,
    /// Rotation about +Y in radians.
    pub yaw: f32,
    /// Rotation about the camera's right axis in radians, clamped to
    /// about +-89.9 degrees by [`Camera::clamp_pitch`].
    pub pitch: f32,
    /// Rotation about the view axis in radians (a glider's bank; 0
    /// walking).
    pub roll: f32,
    /// Horizontal field of view in radians (the vertical one follows
    /// from the image's aspect, [`Camera::fov_y`]; `look.toml`
    /// `[camera] fov_deg`).
    pub fov_x: f32,
    /// Near plane distance in metres (reverse-Z infinite projection).
    pub near: f32,
    /// Presentation scale of the field of view (a glider widens it with
    /// speed); 1 shows `fov_x`, which the settings own.
    pub fov_scale: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self::new(DVec3::new(0.0, 10.0, 0.0), 0.0, 0.0)
    }
}

impl Camera {
    /// A camera at `position` with a 90 degree horizontal FOV and a 5 cm
    /// near plane.
    pub fn new(position: DVec3, yaw: f32, pitch: f32) -> Self {
        Self {
            position,
            yaw,
            pitch,
            roll: 0.0,
            fov_x: 90f32.to_radians(),
            near: 0.05,
            fov_scale: 1.0,
        }
    }

    /// Vertical field of view in radians for an image `aspect` (width
    /// over height) wide.
    pub fn fov_y(&self, aspect: f32) -> f32 {
        2.0 * ((self.view_fov_x() * 0.5).tan() / aspect.max(1e-6)).atan()
    }

    /// The horizontal field of view shown: `fov_x` times `fov_scale`,
    /// radians.
    pub fn view_fov_x(&self) -> f32 {
        (self.fov_x * self.fov_scale).clamp(0.1, 3.0)
    }

    /// Orientation as a quaternion (camera space -> world space).
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw)
            * Quat::from_rotation_x(self.pitch)
            * Quat::from_rotation_z(self.roll)
    }

    /// Unit view direction.
    pub fn forward(&self) -> Vec3 {
        self.rotation() * Vec3::NEG_Z
    }

    /// Unit right vector (horizontal).
    pub fn right(&self) -> Vec3 {
        Quat::from_rotation_y(self.yaw) * Vec3::X
    }

    /// Keep pitch away from the poles.
    pub fn clamp_pitch(&mut self) {
        let lim = 89.9f32.to_radians();
        self.pitch = self.pitch.clamp(-lim, lim);
    }

    /// Camera-centred view-projection: world *offset from the camera* ->
    /// clip space, reverse-Z infinite.
    pub fn view_proj_centered(&self, aspect: f32) -> Mat4 {
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(
            self.fov_y(aspect),
            aspect,
            self.near,
        );
        proj * Mat4::from_quat(self.rotation().inverse())
    }

    /// Unit direction of the ray through the centre of `pixel` (y down)
    /// of a `size` image: the primary ray `frame.wgsl`'s `camera_ray_dir`
    /// builds from the inverse view-projection, for CPU tools.
    pub fn pixel_dir(&self, pixel: UVec2, size: UVec2) -> Vec3 {
        let size = size.max(UVec2::ONE).as_vec2();
        let ndc = (pixel.as_vec2() + 0.5) / size * 2.0 - 1.0;
        let tan = (self.view_fov_x() * 0.5).tan();
        let view = Vec3::new(ndc.x * tan, -ndc.y * tan * size.y / size.x, -1.0);
        (self.rotation() * view).normalize()
    }

    /// Position relative to `render_origin`, as `f32`.
    pub fn position_rel(&self, render_origin: DVec3) -> Vec3 {
        (self.position - render_origin).as_vec3()
    }
}

/// Per-frame camera data for the shaders.
///
/// WGSL twin: `CameraUniform` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CameraUniform {
    /// Camera-centred view-projection.
    pub view_proj: [[f32; 4]; 4],
    /// Its inverse (generates primary ray directions).
    pub inv_view_proj: [[f32; 4]; 4],
    /// Previous frame's camera-centred view-projection.
    pub prev_view_proj: [[f32; 4]; 4],
    /// Camera position relative to the render origin.
    pub position: [f32; 3],
    /// Near plane distance.
    pub near: f32,
    /// Previous camera position relative to the *current* render origin.
    pub prev_position: [f32; 3],
    /// Frame counter (RNG seed).
    pub frame: u32,
    /// Internal (traced) resolution in pixels.
    pub resolution: [f32; 2],
    /// `1 / resolution`.
    pub inv_resolution: [f32; 2],
    /// Sub-pixel jitter of this frame in uv (TAA): the pixel centre's ray
    /// is the un-jittered ray through `uv - jitter`; zero without TAA.
    /// `view_proj` and `inv_view_proj` include it.
    pub jitter: [f32; 2],
    /// Last frame's jitter in uv (`prev_view_proj` includes it).
    pub prev_jitter: [f32; 2],
}

const _: () = assert!(size_of::<CameraUniform>() == 256);

/// Sub-pixel TAA jitter of frame `frame` in pixels, in [-0.5, 0.5)^2:
/// the Halton (2, 3) sequence, eight samples.
pub fn taa_jitter(frame: u32) -> glam::Vec2 {
    fn halton(mut i: u32, base: u32) -> f32 {
        let (mut f, mut r) = (1.0, 0.0);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    }
    let i = (frame % 8) + 1;
    glam::Vec2::new(halton(i, 2), halton(i, 3)) - 0.5
}

/// `vp` with its clip space shifted so a point moves by `jitter_uv` on
/// screen (uv, y down).
fn jittered(vp: glam::Mat4, jitter_uv: glam::Vec2) -> glam::Mat4 {
    glam::Mat4::from_translation(Vec3::new(2.0 * jitter_uv.x, -2.0 * jitter_uv.y, 0.0)) * vp
}

impl CameraUniform {
    /// Build the uniform for `camera` (and the previous frame's camera, for
    /// motion vectors) at internal resolution `size`, relative to
    /// `render_origin`, with sub-pixel jitter `jitter` and last frame's
    /// `prev_jitter` (pixels; zero without TAA).
    pub fn new(
        camera: &Camera,
        prev: &Camera,
        render_origin: DVec3,
        size: UVec2,
        frame: u32,
        jitter: glam::Vec2,
        prev_jitter: glam::Vec2,
    ) -> Self {
        let res = size.max(UVec2::ONE).as_vec2();
        let aspect = res.x / res.y;
        let (j, pj) = (jitter / res, prev_jitter / res);
        let vp = jittered(camera.view_proj_centered(aspect), j);
        Self {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: vp.inverse().to_cols_array_2d(),
            prev_view_proj: jittered(prev.view_proj_centered(aspect), pj).to_cols_array_2d(),
            position: camera.position_rel(render_origin).to_array(),
            near: camera.near,
            prev_position: prev.position_rel(render_origin).to_array(),
            frame,
            resolution: res.to_array(),
            inv_resolution: (1.0 / res).to_array(),
            jitter: j.to_array(),
            prev_jitter: pj.to_array(),
        }
    }
}

impl CameraUniform {
    /// The camera of the lighting passes at lighting size `light` for this
    /// camera at internal size `full` (`passes::light_res`): lighting pixel
    /// `lp`'s centre ray is exactly the ray of internal pixel `2 * lp` (the
    /// top-left pixel of its 2x2 block), and points project to lighting uv
    /// consistently, so every lighting-side shader works unchanged at the
    /// lower resolution. An affine map from the lighting NDC to the
    /// internal one is folded into the matrices.
    pub fn for_lighting(&self, full: UVec2, light: UVec2) -> Self {
        let f = full.max(UVec2::ONE).as_vec2();
        let l = light.max(UVec2::ONE).as_vec2();
        // uv_f = uv_l * s - 0.5 / f (pixel 2 lp's centre is at
        // (2 lp + 0.5) / f; lighting pixel lp's at (lp + 0.5) / l).
        let s = 2.0 * l / f;
        let bx = s.x - 1.0 - 1.0 / f.x;
        let by = 1.0 - s.y + 1.0 / f.y;
        let m = glam::Mat4::from_cols(
            glam::Vec4::new(s.x, 0.0, 0.0, 0.0),
            glam::Vec4::new(0.0, s.y, 0.0, 0.0),
            glam::Vec4::Z,
            glam::Vec4::new(bx, by, 0.0, 1.0),
        );
        let m_inv = m.inverse();
        let mat = glam::Mat4::from_cols_array_2d;
        Self {
            view_proj: (m_inv * mat(&self.view_proj)).to_cols_array_2d(),
            inv_view_proj: (mat(&self.inv_view_proj) * m).to_cols_array_2d(),
            prev_view_proj: (m_inv * mat(&self.prev_view_proj)).to_cols_array_2d(),
            resolution: l.to_array(),
            inv_resolution: (1.0 / l).to_array(),
            jitter: (glam::Vec2::from(self.jitter) / s).to_array(),
            prev_jitter: (glam::Vec2::from(self.prev_jitter) / s).to_array(),
            ..*self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec4;

    /// `frame.wgsl` `camera_ray_dir` on the CPU.
    fn ray_dir(u: &CameraUniform, pixel: glam::Vec2) -> Vec3 {
        let uv = (pixel + 0.5) * glam::Vec2::from(u.inv_resolution);
        let ndc = Vec4::new(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 1.0, 1.0);
        let p = glam::Mat4::from_cols_array_2d(&u.inv_view_proj) * ndc;
        (p.truncate() / p.w).normalize()
    }

    #[test]
    fn lighting_pixels_trace_the_top_left_pixel_of_their_block() {
        let mut c = Camera::new(DVec3::new(3.0, 7.0, -2.0), 0.7, -0.2);
        c.clamp_pitch();
        for (full, jitter) in [
            (UVec2::new(1920, 1080), glam::Vec2::ZERO),
            (UVec2::new(1281, 721), glam::Vec2::new(0.3, -0.2)),
        ] {
            let light = UVec2::new(full.x.div_ceil(2), full.y.div_ceil(2));
            let u = CameraUniform::new(&c, &c, DVec3::ZERO, full, 5, jitter, jitter);
            let l = u.for_lighting(full, light);
            for lp in [
                glam::Vec2::ZERO,
                glam::Vec2::new(17.0, 230.0),
                light.as_vec2() - 1.0,
            ] {
                let a = ray_dir(&l, lp);
                let b = ray_dir(&u, lp * 2.0);
                assert!(a.abs_diff_eq(b, 1e-5), "{full} {lp}: {a} vs {b}");
                // The point on that ray projects back to the lighting
                // pixel's centre.
                let clip = glam::Mat4::from_cols_array_2d(&l.view_proj) * (a * 10.0).extend(1.0);
                let uv = glam::Vec2::new(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
                let back = uv * glam::Vec2::from(l.resolution) - 0.5;
                assert!(back.abs_diff_eq(lp, 2e-2), "{full} {lp}: {back}");
            }
        }
    }

    #[test]
    fn orientation_conventions() {
        let mut c = Camera::new(DVec3::ZERO, 0.0, 0.0);
        assert!(c.forward().abs_diff_eq(Vec3::NEG_Z, 1e-6));
        c.yaw = std::f32::consts::FRAC_PI_2;
        assert!(
            c.forward().abs_diff_eq(Vec3::NEG_X, 1e-6),
            "{}",
            c.forward()
        );
        c.yaw = 0.0;
        c.pitch = 0.3;
        assert!(c.forward().y > 0.0);
        c.pitch = 10.0;
        c.clamp_pitch();
        assert!(c.forward().y < 1.0 && c.forward().is_finite());
    }

    #[test]
    fn reverse_z_and_ray_reconstruction() {
        let c = Camera::new(DVec3::new(1e4, 5.0, -3e4), 0.7, -0.2);
        let vp = c.view_proj_centered(16.0 / 9.0);
        // A point straight ahead projects to the screen centre; nearer
        // points get larger depth (reverse Z).
        let near = vp * (c.forward() * 1.0).extend(1.0);
        let far = vp * (c.forward() * 100.0).extend(1.0);
        assert!((near.x / near.w).abs() < 1e-5 && (near.y / near.w).abs() < 1e-5);
        assert!(near.z / near.w > far.z / far.w);
        // The shader's reconstruction: inverse * (ndc, 1, 1) is the
        // direction scaled by `near`.
        let p = vp.inverse() * Vec4::new(0.0, 0.0, 1.0, 1.0);
        let d = (p.truncate() / p.w).normalize();
        assert!(d.abs_diff_eq(c.forward(), 1e-5));
        // pixel_dir matches the shader's reconstruction for any pixel.
        let size = UVec2::new(1920, 1080);
        for px in [UVec2::ZERO, UVec2::new(960, 540), UVec2::new(1919, 3)] {
            let uv = (px.as_vec2() + 0.5) / size.as_vec2();
            let ndc = Vec4::new(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 1.0, 1.0);
            let p = vp.inverse() * ndc;
            let expected = (p.truncate() / p.w).normalize();
            assert!(c.pixel_dir(px, size).abs_diff_eq(expected, 1e-5), "{px}");
        }
        let u = CameraUniform::new(
            &c,
            &c,
            DVec3::new(1e4, 0.0, -3e4),
            UVec2::new(1920, 1080),
            3,
            glam::Vec2::ZERO,
            glam::Vec2::ZERO,
        );
        assert_eq!(u.position, [0.0, 5.0, 0.0]);
        // Jitter moves the projection by the jitter: the ray through a
        // pixel centre is the un-jittered ray through centre - jitter.
        let size = UVec2::new(1920, 1080);
        let j = glam::Vec2::new(0.25, -0.375);
        let uj = CameraUniform::new(&c, &c, DVec3::ZERO, size, 0, j, j);
        let ivp = glam::Mat4::from_cols_array_2d(&uj.inv_view_proj);
        let px = UVec2::new(700, 300);
        let uv = (px.as_vec2() + 0.5) / size.as_vec2();
        let p = ivp * Vec4::new(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 1.0, 1.0);
        let d = (p.truncate() / p.w).normalize();
        let uv0 = uv - j / size.as_vec2();
        let p0 = vp.inverse() * Vec4::new(uv0.x * 2.0 - 1.0, 1.0 - uv0.y * 2.0, 1.0, 1.0);
        assert!(d.abs_diff_eq((p0.truncate() / p0.w).normalize(), 1e-5));
        for f in 0..16 {
            let t = taa_jitter(f);
            assert!(
                t.cmpge(glam::Vec2::splat(-0.5)).all() && t.cmplt(glam::Vec2::splat(0.5)).all()
            );
        }
    }
}
