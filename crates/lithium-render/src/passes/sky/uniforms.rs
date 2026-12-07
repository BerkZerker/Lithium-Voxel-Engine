//! The sky's uniforms: the atmosphere the tables integrate
//! ([`AtmosphereUniform`]) and what the sky readers need besides the tables
//! ([`SkyFrameUniform`]: stars).

use bytemuck::{Pod, Zeroable};
use glam::Vec3;

use super::AERIAL_MAX_KM;
use crate::settings::RenderSettings;
use crate::sun::SkyLights;

/// The atmosphere and the light it is lit by, for one frame.
///
/// WGSL twin: `AtmosphereUniform` in `atmosphere.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct AtmosphereUniform {
    /// Rayleigh scattering at the surface (1/km).
    pub rayleigh_scattering: [f32; 3],
    /// Planet radius (km).
    pub bottom_radius: f32,
    /// Mie scattering at the surface (1/km).
    pub mie_scattering: [f32; 3],
    /// Top of the atmosphere (km from the centre).
    pub top_radius: f32,
    /// Mie absorption at the surface (1/km).
    pub mie_absorption: [f32; 3],
    /// -1 / Rayleigh scale height (1/km).
    pub rayleigh_exp_scale: f32,
    /// Ozone absorption at its peak (1/km).
    pub ozone_absorption: [f32; 3],
    /// -1 / Mie scale height (1/km).
    pub mie_exp_scale: f32,
    /// Planet ground albedo.
    pub ground_albedo: [f32; 3],
    /// Mie phase asymmetry.
    pub mie_g: f32,
    /// pi * sun intensity * sun colour above the atmosphere * sky
    /// intensity.
    pub sun_illuminance: [f32; 3],
    /// Ozone peak altitude (km).
    pub ozone_center: f32,
    /// Night sky radiance times sky intensity.
    pub night_sky: [f32; 3],
    /// Ozone layer half width (km).
    pub ozone_half_width: f32,
    /// Camera distance from the planet's centre (km).
    pub camera_height: f32,
    /// km of atmosphere per metre of world distance (0: no aerial
    /// perspective).
    pub aerial_km_per_m: f32,
    /// [`AERIAL_MAX_KM`].
    pub aerial_max_km: f32,
    /// How much of the sky the camera's surroundings see (0 to 1,
    /// `fog::CameraSky`): the aerial perspective's air is lit by the sky,
    /// so a sealed cave has none (the blue-grey blotches on cave walls,
    /// the cloud shadows over the haze).
    pub aerial_open: f32,
    /// Pi times the other body's colour and intensity above the atmosphere
    /// times the sky intensity, towards `-FrameUniform::sun_dir` (the moon
    /// by day, the sun by night; zero when it cannot light the sky, and the
    /// tables then skip it).
    pub counter_illuminance: [f32; 3],
    /// Padding to 144 bytes.
    pub _pad1: f32,
}

const _: () = assert!(size_of::<AtmosphereUniform>() == 144);

/// The lowest the sky's camera stands over the atmosphere's ground, metres.
/// On the ground itself (a camera at or under the world's zero: in a wave's
/// trough, on a drained sea bed) the sky-view table's horizon is
/// degenerate: rings of ground colour through the whole sky on Metal, a
/// dark sky on NVIDIA.
const MIN_ALTITUDE_M: f32 = 0.5;

impl AtmosphereUniform {
    /// Build from settings and the frame's sky lights for a camera at
    /// world height `camera_y` (m).
    pub fn new(s: &RenderSettings, lights: &SkyLights, camera_y: f64) -> Self {
        let a = &s.atmosphere;
        let altitude_km = ((camera_y as f32 + a.world_altitude_m).max(MIN_ALTITUDE_M)) / 1000.0;
        let sky = s.sky_intensity.max(0.0);
        let sun =
            std::f32::consts::PI * lights.key_intensity.max(0.0) * lights.key_top.max(Vec3::ZERO);
        let counter = std::f32::consts::PI * lights.counter_top.max(Vec3::ZERO) * sky;
        Self {
            rayleigh_scattering: a.rayleigh_scattering.to_array(),
            bottom_radius: a.bottom_radius_km,
            mie_scattering: a.mie_scattering.to_array(),
            top_radius: a.top_radius_km.max(a.bottom_radius_km + 1.0),
            mie_absorption: a.mie_absorption.to_array(),
            rayleigh_exp_scale: -1.0 / a.rayleigh_scale_height_km.max(1e-3),
            ozone_absorption: a.ozone_absorption.to_array(),
            mie_exp_scale: -1.0 / a.mie_scale_height_km.max(1e-3),
            ground_albedo: s.ground_color.clamp(Vec3::ZERO, Vec3::ONE).to_array(),
            mie_g: a.mie_g.clamp(-0.99, 0.99),
            sun_illuminance: (sun * sky).to_array(),
            ozone_center: a.ozone_center_km,
            night_sky: (a.night_sky.max(Vec3::ZERO) * sky).to_array(),
            ozone_half_width: a.ozone_half_width_km.max(1e-3),
            camera_height: a.bottom_radius_km + altitude_km,
            aerial_km_per_m: a.aerial_distance_scale.max(0.0) / 1000.0,
            aerial_max_km: AERIAL_MAX_KM,
            aerial_open: 1.0,
            counter_illuminance: counter.to_array(),
            _pad1: 0.0,
        }
    }

    /// Whether the transmittance and multiple scattering tables built for
    /// `other` are valid for `self` (only the medium and ground matter).
    pub(super) fn same_medium(&self, other: &Self) -> bool {
        let medium = |u: &Self| {
            let mut m = *u;
            m.sun_illuminance = [0.0; 3];
            m.counter_illuminance = [0.0; 3];
            m.night_sky = [0.0; 3];
            m.camera_height = 0.0;
            m.aerial_km_per_m = 0.0;
            m.aerial_open = 0.0;
            m
        };
        medium(self) == medium(other)
    }
}

/// [`SkyFrameUniform::flags`] bit: draw the stars. WGSL twin:
/// `SKY_FLAG_STARS` in `sky.wgsl`.
pub const SKY_FLAG_STARS: u32 = 1;
/// [`SkyFrameUniform::flags`] bit: draw the voxel clouds and apply the
/// cloud shadow map. WGSL twin: `SKY_FLAG_CLOUDS` in `sky.wgsl`.
pub const SKY_FLAG_CLOUDS: u32 = 2;

/// [`SkyFrameUniform::flags`] bit: the camera is where no level has loaded
/// the world (every level's chunk there is unloaded: the pool full, a
/// teleport before streaming catches up). The coarsest level reads unloaded
/// chunks as air, so the composite draws primary misses black instead of
/// sky. WGSL twin: `SKY_FLAG_UNKNOWN` in `sky.wgsl`.
pub const SKY_FLAG_UNKNOWN: u32 = 4;

/// [`SkyFrameUniform::flags`] bit: fire's smoke is drawn and its light
/// fields hold the last step (`passes::smoke`). WGSL twin:
/// `SKY_FLAG_SMOKE` in `sky.wgsl`.
pub const SKY_FLAG_SMOKE: u32 = 8;

/// What the sky's readers need each frame besides the tables (group 3,
/// binding 7): the star field's rotation and brightness, where the voxel
/// cloud layer is and fire's smoke.
///
/// WGSL twin: `SkyFrame` in `sky.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct SkyFrameUniform {
    /// Rows of the world-to-star-sphere rotation (w unused).
    pub star_rows: [[f32; 4]; 3],
    /// Star brightness (0: none drawn).
    pub star_intensity: f32,
    /// Share of star cells that hold a star.
    pub star_density: f32,
    /// Angle one internal pixel spans vertically (radians): the star
    /// point spread.
    pub pixel_angle: f32,
    /// `SKY_FLAG_*` bits.
    pub flags: u32,
    /// The cloud layer (meaningful with [`SKY_FLAG_CLOUDS`]).
    pub clouds: crate::passes::clouds::CloudFrame,
    /// The cloud levels' windows.
    pub cloud_levels: crate::passes::clouds::CloudLevels,
    /// Fire's smoke (meaningful with [`SKY_FLAG_SMOKE`]).
    pub smoke: crate::passes::smoke::SmokeFrame,
}

const _: () = assert!(size_of::<SkyFrameUniform>() == 688);

impl SkyFrameUniform {
    /// Build from settings and the frame's lights for a camera with
    /// vertical field of view `fov_y` (radians) at `internal_height`
    /// traced pixels, without clouds (`passes::clouds::CloudPass::prepare`
    /// adds them).
    pub fn new(s: &RenderSettings, lights: &SkyLights, fov_y: f32, internal_height: u32) -> Self {
        let r = lights.star_rotation;
        let row = |i: usize| {
            let v = r.row(i);
            [v.x, v.y, v.z, 0.0]
        };
        let mut flags = 0;
        if lights.star_intensity > 0.0 && s.sky.stars.density > 0.0 {
            flags |= SKY_FLAG_STARS;
        }
        Self {
            star_rows: [row(0), row(1), row(2)],
            star_intensity: lights.star_intensity * s.sky_intensity.max(0.0),
            star_density: s.sky.stars.density.clamp(0.0, 1.0),
            pixel_angle: 2.0 * (fov_y * 0.5).tan() / internal_height.max(1) as f32,
            flags,
            clouds: Zeroable::zeroed(),
            cloud_levels: Zeroable::zeroed(),
            smoke: Zeroable::zeroed(),
        }
    }
}

/// Whether no level has loaded the world at `camera` (world metres): every
/// level's chunk there is unloaded.
pub fn camera_in_unknown_space(world: &lithium_core::World, camera: glam::DVec3) -> bool {
    let p = camera.as_vec3();
    !world.levels.is_empty()
        && world.levels.iter().enumerate().all(|(li, l)| {
            let c = lithium_core::coords::world_to_chunk(p, l.lod);
            world.chunk_ref(li, c) == lithium_core::ChunkRef::UNLOADED
        })
}

#[cfg(test)]
mod unknown_tests {
    use super::*;
    use glam::{DVec3, UVec3};
    use lithium_core::{LevelConfig, WorldConfig};

    #[test]
    fn the_camera_is_in_unknown_space_until_a_level_loads_its_chunk() {
        let l = LevelConfig {
            dims: UVec3::new(4, 4, 4),
            max_trace_distance: f32::INFINITY,
        };
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![l, l]));
        let cam = DVec3::new(1.0, -40.0, 1.0);
        let mut deltas = Vec::new();
        w.recenter_all(cam, &mut deltas);
        assert!(camera_in_unknown_space(&w, cam));
        // The coarse level's chunk under the camera (8 m chunks), uniform.
        let c = lithium_core::coords::world_to_chunk(cam.as_vec3(), 1);
        w.insert_packed(1, c, &lithium_core::PackedChunk::uniform(1))
            .expect("in the window");
        assert!(!camera_in_unknown_space(&w, cam));
    }
}
