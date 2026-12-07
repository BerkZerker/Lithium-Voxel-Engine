//! The palette's look: material flags, the GPU entry and the authored `Look`
//! (split from `materials.rs`, which re-exports everything here).

use bytemuck::{Pod, Zeroable};

/// Material flag: emits light (`emission` is used).
pub const FLAG_EMISSIVE: u32 = 1 << 0;
/// Material flag: foliage (grass blades, flowers, leaves).
pub const FLAG_FOLIAGE: u32 = 1 << 1;
/// Material flag: a liquid surface (water; `"liquid"` in
/// `materials.toml`): the renderer gives it wind ripples and reads its
/// partial surface levels. Whether it flows (is non-solid to physics and
/// simulated) is [`MaterialPhysics::flows`](crate::destruct::material::MaterialPhysics::flows).
pub const FLAG_LIQUID: u32 = 1 << 2;
/// Material flag: foliage anchored at its foot, a grass blade, flower or
/// sapling (`"blade"` in `materials.toml`): the wind's shading weights it
/// by its height above the ground, 0 at the foot, and the trace bends it
/// over the first metre (`crate::sway`). Other foliage (leaves) moves as
/// a canopy.
pub const FLAG_BLADE: u32 = 1 << 3;
/// Material flag: translucent (`"translucent"` in `materials.toml`):
/// light passes through, tinted by [`GpuMaterial::tint`] and absorbed per
/// [`GpuMaterial::absorption`]; its surfaces refract by
/// [`GpuMaterial::ior`] and reflect [`GpuMaterial::reflectance`]. Water,
/// glass, ice and stained glass are members; shadow and bounce rays cross
/// them, taking their tint.
pub const FLAG_TRANSLUCENT: u32 = 1 << 4;
/// Material flag: part of a tree (`"tree"` in `materials.toml`): trunks,
/// branches and leaves bend in the wind as one, over several metres above
/// the ground (`crate::sway`). A game gives its building wood another
/// material so houses stay still.
pub const FLAG_TREE: u32 = 1 << 5;
/// Material flag: plant-coloured ground whose per-voxel and per-cluster
/// hue shift (`look.toml` `[variation] hue`, `cluster_hue`) it takes like
/// foliage does (`"hue_shift"` in `materials.toml`): a pack's
/// grass-covered turfs. Foliage takes the shift without it. (Bit 6 was
/// the flat grass tufts' flag)
pub const FLAG_HUE_SHIFT: u32 = 1 << 6;
/// Material flag: a tree material that flutters (`"flutter"` in
/// `materials.toml`): a leaf voxel moves a further voxel back and forth
/// on top of its tree's sway, in its brick column's phase
/// ([`crate::sway`]). Leaves carry it; trunks and branches do not.
pub const FLAG_FLUTTER: u32 = 1 << 7;
/// Material flag: flutter in the opposite phase (`"flutter_b"`, with
/// [`FLAG_FLUTTER`]): a species' leaf variants alternate the two phases,
/// and a leaf takes its variant by its hash, so neighbouring leaves
/// flutter against each other.
pub const FLAG_FLUTTER_B: u32 = 1 << 8;
/// Material flag: an emitter whose light flickers (`"flicker"` in
/// `materials.toml`; torches): the ReSTIR DI light it casts wavers by the
/// torch settings' `flicker` (presentation only).
pub const FLAG_FLICKER: u32 = 1 << 9;
/// Material flag: an emitter that is a flame, not a lit surface
/// (`"flame"` in `materials.toml`): its light comes from the whole voxel,
/// equally in every direction, and passes through the other flame voxels
/// of its head, so a torch lights its surroundings as a glowing volume
/// the size of its head and the stick under it throws a soft shadow.
pub const FLAG_FLAME: u32 = 1 << 10;
// Bit 11 is unused.
/// Material flag: a burning voxel that flames rise from (`"fire"` in
/// `materials.toml`): the renderer draws presentation-only
/// flames above it while its top face is open (`look.toml` `[fire]`).
pub const FLAG_FIRE: u32 = 1 << 12;
// Bit 13 is reserved.

/// Material flag: grass-covered ground that shimmers with the blades'
/// swing where the clipmap holds no blades (`"shimmer"` in
/// `materials.toml`; grass motion pass, `SwaySettings::shimmer`): far
/// meadows keep moving although levels 2 and up carry no flora.
pub const FLAG_SHIMMER: u32 = 1 << 14;

/// Thickness (metres) that [`GpuMaterial::tint`] is the transmittance
/// of: one level 0 voxel.
pub const TINT_THICKNESS_M: f32 = 1.0 / 16.0;

/// One palette entry as the GPU sees it. Albedo is linear RGB.
///
/// WGSL twin: `GpuMaterial` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct GpuMaterial {
    /// Linear albedo (for a translucent material: the colour of the light
    /// it scatters, the deep blue-green of water).
    pub albedo: [f32; 3],
    /// Perceptual roughness 0..1.
    pub roughness: f32,
    /// Emitted radiance (linear, may exceed 1).
    pub emission: [f32; 3],
    /// Metalness 0..1.
    pub metallic: f32,
    /// Translucent class ([`FLAG_TRANSLUCENT`]): linear transmittance of
    /// one level 0 voxel ([`TINT_THICKNESS_M`]) of the material, the
    /// colour stained glass gives the light (1 for clear materials).
    pub tint: [f32; 3],
    /// Index of refraction (1 for opaque materials).
    pub ior: f32,
    /// Absorption per metre per channel (Beer-Lambert `sigma_a`), on top
    /// of the tint: the depth colour of water.
    pub absorption: [f32; 3],
    /// Reflectance at normal incidence (Schlick `F0`).
    pub reflectance: f32,
    /// Scattering per metre per channel (`sigma_s`): light the medium
    /// scatters out of a ray (part of the extinction) and back towards
    /// the eye as its body colour (water-math §15). 0 for clear glass.
    pub scattering: [f32; 3],
    /// `FLAG_*` bits.
    pub flags: u32,
    /// Linear body colour: the colour of the light the medium scatters
    /// (milky blue-teal for water; unused without scattering).
    pub body: [f32; 3],
    /// Scale of the per-voxel colour variation (1: the renderer's
    /// default of +-8 % value; 2.5: +-20 % for grass and foliage;
    /// `variation` in `materials.toml`).
    pub variation: f32,
    /// Linear colour of foam on a flowing liquid's moving surface.
    pub foam: [f32; 3],
    /// Shallow-bed gain of a liquid: the bed seen through `d` metres of
    /// it is lit `1 + shallow e^(-d / 1.4 m)` times (the sunlight its
    /// rippled surface focuses on a shallow bed, brightening pale
    /// shallows). 0: none.
    pub shallow: f32,
    /// Linear colour of the sunlight a back-lit face lets through
    /// ([`GpuMaterial::transmission`]), on top of the albedo the
    /// composite multiplies every light by (white: the albedo's colour).
    pub transmission_tint: [f32; 3],
    /// Share 0..1 of the sun that an opaque face facing away from the sun
    /// passes through to its lit side for backlit leaves: the shadow ray
    /// starts past the voxel on the sun's side. 0: none.
    pub transmission: f32,
}

const _: () = assert!(size_of::<GpuMaterial>() == 128);

impl GpuMaterial {
    /// Whether the material is translucent ([`FLAG_TRANSLUCENT`]).
    pub const fn is_translucent(&self) -> bool {
        self.flags & FLAG_TRANSLUCENT != 0
    }

    /// Extinction per metre per channel of light crossing the material:
    /// the absorption, the scattering and the tint's share, `16 ln(1 / tint)`
    /// (presentation only; `libm` so the CPU tracer is bit-exact across
    /// platforms). Zero for opaque materials.
    pub fn extinction(&self) -> [f32; 3] {
        if !self.is_translucent() {
            return [0.0; 3];
        }
        std::array::from_fn(|i| {
            self.absorption[i] + self.scattering[i]
                - libm::logf(self.tint[i].max(TINT_FLOOR)) / TINT_THICKNESS_M
        })
    }
}

/// Smallest tint the extinction uses (an opaque-looking tint of 0 would
/// give an infinite extinction). WGSL twin: `TINT_FLOOR` in
/// `common.wgsl`.
pub const TINT_FLOOR: f32 = 1e-4;

/// Schlick reflectance at normal incidence between air and a medium of
/// index of refraction `ior`: `((n - 1) / (n + 1))^2`.
pub fn reflectance_of_ior(ior: f32) -> f32 {
    let r = (ior - 1.0) / (ior + 1.0);
    r * r
}

impl GpuMaterial {
    /// A rough, non-metallic, non-emissive material of linear `albedo`.
    pub const fn diffuse(albedo: [f32; 3]) -> Self {
        Self {
            albedo,
            roughness: 0.9,
            emission: [0.0; 3],
            metallic: 0.0,
            tint: [1.0; 3],
            ior: 1.0,
            absorption: [0.0; 3],
            reflectance: 0.0,
            scattering: [0.0; 3],
            flags: 0,
            body: [0.0; 3],
            variation: 1.0,
            foam: [0.0; 3],
            shallow: 0.0,
            transmission_tint: [1.0; 3],
            transmission: 0.0,
        }
    }

    /// Whether the material lets the sun through its back faces
    /// ([`GpuMaterial::transmission`]).
    pub fn transmits_light(&self) -> bool {
        self.transmission > 0.0
    }

    /// A rough, non-metallic material whose albedo is given in sRGB (as a
    /// colour picker shows it) and stored linear.
    pub fn diffuse_srgb(srgb: [f32; 3]) -> Self {
        Self::diffuse(srgb.map(srgb_to_linear))
    }

    /// The same material with `flags` set.
    pub const fn with_flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    /// The same material emitting linear radiance `emission`, flagged
    /// [`FLAG_EMISSIVE`].
    pub const fn with_emission(mut self, emission: [f32; 3]) -> Self {
        self.emission = emission;
        self.flags |= FLAG_EMISSIVE;
        self
    }

    /// The same material with `roughness` set.
    pub const fn with_roughness(mut self, roughness: f32) -> Self {
        self.roughness = roughness;
        self
    }

    /// The same material as a translucent one ([`FLAG_TRANSLUCENT`]):
    /// linear `tint` per voxel, `absorption` per metre, index of
    /// refraction `ior` and normal reflectance `reflectance`.
    pub const fn with_translucency(
        mut self,
        tint: [f32; 3],
        absorption: [f32; 3],
        ior: f32,
        reflectance: f32,
    ) -> Self {
        self.tint = tint;
        self.absorption = absorption;
        self.ior = ior;
        self.reflectance = reflectance;
        self.flags |= FLAG_TRANSLUCENT;
        self
    }

    /// The same translucent material scattering `scattering` per metre
    /// with linear body colour `body`.
    pub const fn with_scattering(mut self, scattering: [f32; 3], body: [f32; 3]) -> Self {
        self.scattering = scattering;
        self.body = body;
        self
    }
}

/// Convert one sRGB-encoded channel in `0..=1` to linear.
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        // reason: palette colours are presentation, never world state.
        #[allow(clippy::disallowed_methods)]
        let linear = ((c + 0.055) / 1.055).powf(2.4);
        linear
    }
}

/// A material's look as authored: sRGB albedo (as a colour picker shows
/// it), an optional linear shade factor, roughness, metalness, emission
/// and flags.
/// [`Look::gpu`] gives the linear [`GpuMaterial`] the GPU uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// Albedo in sRGB, `0..=1`.
    pub albedo: [f32; 3],
    /// Linear factor applied after the sRGB conversion (1 for most).
    pub shade: f32,
    /// Perceptual roughness 0..1.
    pub roughness: f32,
    /// Metalness 0..1.
    pub metallic: f32,
    /// Emitted linear radiance.
    pub emission: [f32; 3],
    /// `FLAG_*` bits.
    pub flags: u32,
    /// Translucent class: the tint in sRGB as authored (transmittance of
    /// one voxel), absorption per metre, index of refraction and normal
    /// reflectance ([`GpuMaterial`]'s fields).
    pub tint: [f32; 3],
    /// Absorption per metre per channel.
    pub absorption: [f32; 3],
    /// Index of refraction.
    pub ior: f32,
    /// Reflectance at normal incidence.
    pub reflectance: f32,
    /// Scattering per metre per channel.
    pub scattering: [f32; 3],
    /// Body colour in sRGB (the colour the medium scatters).
    pub body: [f32; 3],
    /// Foam colour in sRGB (flowing liquids).
    pub foam: [f32; 3],
    /// Shallow-bed gain ([`GpuMaterial::shallow`]).
    pub shallow: f32,
    /// Scale of the per-voxel colour variation ([`GpuMaterial::variation`]).
    pub variation: f32,
    /// Share of the sun a back face lets through ([`GpuMaterial::transmission`]).
    pub transmission: f32,
    /// Colour of that light in sRGB ([`GpuMaterial::transmission_tint`]).
    pub transmission_tint: [f32; 3],
}

impl Look {
    /// A rough, non-metallic look of sRGB `albedo`.
    pub const fn srgb(albedo: [f32; 3]) -> Self {
        Self {
            albedo,
            shade: 1.0,
            roughness: 0.9,
            metallic: 0.0,
            emission: [0.0; 3],
            flags: 0,
            tint: [1.0; 3],
            absorption: [0.0; 3],
            ior: 1.0,
            reflectance: 0.0,
            scattering: [0.0; 3],
            body: [0.0; 3],
            foam: [0.0; 3],
            shallow: 0.0,
            variation: 1.0,
            transmission: 0.0,
            transmission_tint: [1.0; 3],
        }
    }

    /// The same with `flags` set.
    pub const fn with_flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    /// The same with `metallic` (a metal's albedo is its specular colour).
    pub const fn with_metallic(mut self, metallic: f32) -> Self {
        self.metallic = metallic;
        self
    }

    /// The same with `roughness`.
    pub const fn with_roughness(mut self, roughness: f32) -> Self {
        self.roughness = roughness;
        self
    }

    /// The same with the per-voxel colour variation scaled by `variation`.
    pub const fn with_variation(mut self, variation: f32) -> Self {
        self.variation = variation;
        self
    }

    /// The same emitting `emission`, flagged [`FLAG_EMISSIVE`].
    pub const fn with_emission(mut self, emission: [f32; 3]) -> Self {
        self.emission = emission;
        self.flags |= FLAG_EMISSIVE;
        self
    }

    /// The same as a translucent look ([`FLAG_TRANSLUCENT`]): sRGB
    /// `tint` per voxel, `absorption` per metre, index of refraction
    /// `ior`, normal reflectance from it ([`reflectance_of_ior`]).
    pub fn translucent(mut self, tint: [f32; 3], absorption: [f32; 3], ior: f32) -> Self {
        self.tint = tint;
        self.absorption = absorption;
        self.ior = ior;
        self.reflectance = reflectance_of_ior(ior);
        self.flags |= FLAG_TRANSLUCENT;
        self
    }

    /// The same scattering `scattering` per metre with sRGB body colour
    /// `body` (translucent looks; water-math §15).
    pub const fn scattering(mut self, scattering: [f32; 3], body: [f32; 3]) -> Self {
        self.scattering = scattering;
        self.body = body;
        self
    }

    /// The same with sRGB foam colour `foam` (flowing liquids).
    pub const fn with_foam(mut self, foam: [f32; 3]) -> Self {
        self.foam = foam;
        self
    }

    /// The same letting share `transmission` of the sun through its back
    /// faces, tinted by sRGB `tint` ([`GpuMaterial::transmission`]).
    pub const fn with_transmission(mut self, transmission: f32, tint: [f32; 3]) -> Self {
        self.transmission = transmission;
        self.transmission_tint = tint;
        self
    }

    /// The same with shallow-bed gain `shallow` ([`GpuMaterial::shallow`]).
    pub const fn with_shallow(mut self, shallow: f32) -> Self {
        self.shallow = shallow;
        self
    }

    /// The GPU entry: linear albedo times `shade`.
    pub fn gpu(&self) -> GpuMaterial {
        GpuMaterial {
            albedo: self.albedo.map(|c| srgb_to_linear(c) * self.shade),
            roughness: self.roughness,
            emission: self.emission,
            metallic: self.metallic,
            tint: self.tint.map(srgb_to_linear),
            ior: self.ior,
            absorption: self.absorption,
            reflectance: self.reflectance,
            scattering: self.scattering,
            flags: self.flags,
            body: self.body.map(srgb_to_linear),
            variation: self.variation,
            foam: self.foam.map(srgb_to_linear),
            shallow: self.shallow,
            transmission_tint: self.transmission_tint.map(srgb_to_linear),
            transmission: self.transmission,
        }
    }
}
