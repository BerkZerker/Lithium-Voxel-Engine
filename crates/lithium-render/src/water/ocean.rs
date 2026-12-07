//! The FFT ocean (water.md "Waves", water-math §14): still water's wind
//! waves as three cascades of [`OCEAN_SIZE`]² Fourier modes from a JONSWAP
//! spectrum spread around the wind (Tessendorf 2001), transformed each
//! frame on the GPU (`ocean.wgsl`) into height, displacement and
//! Jacobian fields the wave maps sample at every level
//! ([`super::WaveMap`]).
//!
//! It is the drawn twin of the simulation's sea ([`lithium_core::sea`]):
//! the same tiles, bands, seed, clock and spectrum parts
//! ([`SeaParams::parts`]) of the world's sea at the frame's hold, so the
//! waves a body rides are the waves on screen (`tests/gpu_ocean.rs`
//! compares the two). The first cascade (waves under 2 m) is drawn only.
//!
//! The sea is a function of the column and the wave clock alone: modes
//! from a seeded hash of their integer indices, frequencies quantised to
//! whole cycles per [`WAVE_TIME_WRAP_S`] (so the sea repeats exactly when
//! the clock wraps), tiles indexed by integer columns (exact at any
//! distance).

use glam::Vec4;
use lithium_core::sea::{
    SEA_BANDS_M, SEA_CASCADES, SEA_PERIOD_S, SEA_SEED, SEA_TILE_COLUMNS, SeaParams,
};

use super::waves::WAVE_TIME_WRAP_S;
use crate::passes::build_compute_entry;
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the passes.
const SHADER: &str = "ocean.wgsl";
/// Modes per side of a cascade (WGSL `OCEAN_SIZE`).
pub const OCEAN_SIZE: u32 = 256;
/// Cascades (WGSL `OCEAN_CASCADES`): the sea's.
pub const OCEAN_CASCADES: usize = SEA_CASCADES;
/// Each cascade's tile side, level 0 columns: the sea's (16 a metre:
/// 10 m, 67.3 m, 420.8 m; no simple ratios, so their sum does not
/// repeat).
pub const OCEAN_TILE_COLUMNS: [i32; OCEAN_CASCADES] = SEA_TILE_COLUMNS;
/// Each cascade's band of wavelengths, metres: the sea's (from the first
/// up to the second; the last cascade carries everything its tile
/// holds).
pub const OCEAN_BANDS_M: [(f32, f32); OCEAN_CASCADES] = SEA_BANDS_M;
/// Level 0 voxels per metre.
const VPM: f32 = lithium_core::consts::VOXELS_PER_METER as f32;
/// Mips of the fields (256 down to 1).
const MIPS: u32 = OCEAN_SIZE.trailing_zeros() + 1;
/// Formats: the modes and transforms, and the fields the maps sample.
const MODES: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const FIELD: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

// The drawn sea and the simulated one repeat over the same period.
const _: () = assert!(WAVE_TIME_WRAP_S == SEA_PERIOD_S as f64);

/// The ocean passes' uniform. WGSL twin: `OceanUniform` in
/// `ocean.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct OceanUniform {
    /// Per cascade: tile side (m), its band's lowest and highest
    /// wavenumber (rad/m), unused.
    pub cascades: [Vec4; OCEAN_CASCADES],
    /// Wind direction (x, z), JONSWAP's alpha with the spread's
    /// normalisation folded in (0: a flat sea), peak angular frequency.
    pub wind: Vec4,
    /// Gamma, the spread exponent, the choppiness, unused.
    pub shape: Vec4,
    /// The swell: its alpha with its spread's normalisation folded in (0:
    /// none), peak angular frequency, spread exponent and gamma.
    pub swell: Vec4,
    /// The wave clock's whole seconds (below [`WAVE_TIME_WRAP_S`]).
    pub time_s: u32,
    /// Its fraction of a second.
    pub time_frac: f32,
    /// The modes' seed.
    pub seed: u32,
    /// Padding.
    pub _pad: u32,
}

const _: () = assert!(std::mem::size_of::<OceanUniform>() == 112);

/// Each cascade's texel, metres.
pub fn texel_m(c: usize) -> f32 {
    OCEAN_TILE_COLUMNS[c] as f32 / VPM / OCEAN_SIZE as f32
}

/// The mip level 0 samples cascade `c` at: waves shorter than about four
/// level 0 voxels average out (each level up adds one mip).
pub fn level0_mip(c: usize) -> f32 {
    ((2.0 / VPM) / texel_m(c)).log2() - 0.5
}

/// Sea `sea` (the world's at the frame's hold,
/// [`lithium_core::sea::SeaSettings::params`]) at wave time `t` (seconds,
/// wrapped, [`super::wave_clock`]): the spectrum parts the simulation's
/// modes are made from.
pub fn ocean_uniform(sea: &SeaParams, t: f32) -> OceanUniform {
    let tau = std::f32::consts::TAU;
    let cascades = std::array::from_fn(|c| {
        let (lo, hi) = OCEAN_BANDS_M[c];
        Vec4::new(texel_m(c) * OCEAN_SIZE as f32, tau / hi, tau / lo, 0.0)
    });
    let [wind_sea, swell] = sea.parts();
    let whole = t.max(0.0).floor();
    OceanUniform {
        cascades,
        wind: Vec4::new(sea.wind[0], sea.wind[1], wind_sea.alpha, wind_sea.peak),
        shape: Vec4::new(wind_sea.gamma, wind_sea.spread, sea.choppiness, 0.0),
        swell: Vec4::new(swell.alpha, swell.peak, swell.spread, swell.gamma),
        time_s: (whole as u32) % WAVE_TIME_WRAP_S as u32,
        time_frac: t - whole,
        seed: SEA_SEED,
        _pad: 0,
    }
}

/// A cascade's significant height under which a level leaves it out, the
/// level's voxels: a ripple a sixteenth of a column high.
const BAND_MIN_VOXELS: f32 = 1.0 / 16.0;
/// The columns of a level a cascade's longest wave must span for the
/// level to sample it: shorter ones average out in the level's mip.
const BAND_MIN_COLUMNS: f32 = 4.0;

/// Per level, three bits: the cascades a level's water shows for sea
/// `sea`: those whose own significant height
/// ([`SeaParams::band_height_m`]) is at least [`BAND_MIN_VOXELS`] of the
/// level's voxels (level `l`'s are `2^l` level 0 voxels) and whose
/// longest wave spans [`BAND_MIN_COLUMNS`] of its columns. The wave maps
/// and the far water's shading skip the others.
pub fn wave_bands(sea: &SeaParams, levels: u32) -> u32 {
    if sea.height_m <= 0.0 {
        return 0;
    }
    let mut bits = 0;
    for (c, &(lo, hi)) in OCEAN_BANDS_M.iter().enumerate() {
        let band = sea.band_height_m(lo, hi) * VPM;
        for l in 0..levels {
            let voxels = (1u32 << l) as f32;
            if band >= BAND_MIN_VOXELS * voxels && hi * VPM >= BAND_MIN_COLUMNS * voxels {
                bits |= 1 << (l * OCEAN_CASCADES as u32 + c as u32);
            }
        }
    }
    bits
}

/// The ocean's textures, pipelines and groups. WGSL twin: group 0 of
/// `ocean.wgsl`.
#[derive(Debug)]
pub struct Ocean {
    /// The fields the wave maps sample: per cascade height, displacement
    /// x, z and the Jacobian less one, level 0 voxels, with mips.
    pub field: wgpu::TextureView,
    /// Their sampler: linear, repeating, between mips.
    pub sampler: wgpu::Sampler,
    transform: wgpu::Texture,
    texture: wgpu::Texture,
    uniform: wgpu::Buffer,
    sent: Option<OceanUniform>,
    layouts: [wgpu::BindGroupLayout; 4],
    pipelines: [wgpu::ComputePipeline; 5],
    /// spectrum, rows, columns, assemble, then one per mip.
    groups: Vec<wgpu::BindGroup>,
}

const ENTRIES: [&str; 5] = ["spectrum", "fft_rows", "fft_cols", "assemble", "mip"];

fn array_texture(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    layers: u32,
    mips: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: OCEAN_SIZE,
            height: OCEAN_SIZE,
            depth_or_array_layers: layers,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        // Copied out only by the test against the simulation's sea
        // (tests/gpu_ocean.rs).
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn array_view(t: &wgpu::Texture, mip: u32) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_mip_level: mip,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn load_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

fn store_entry(binding: u32, format: wgpu::TextureFormat) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2Array,
        },
        count: None,
    }
}

impl Ocean {
    fn create_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 4] {
        let layout = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        [
            layout("ocean spectrum", &[uniform_entry(0), store_entry(2, MODES)]),
            layout("ocean fft", &[load_entry(1), store_entry(2, MODES)]),
            layout(
                "ocean assemble",
                &[uniform_entry(0), load_entry(1), store_entry(3, FIELD)],
            ),
            layout("ocean mip", &[store_entry(3, FIELD), load_entry(4)]),
        ]
    }

    fn pipelines(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[wgpu::BindGroupLayout; 4],
    ) -> Result<[wgpu::ComputePipeline; 5], ShaderError> {
        let which = [0, 1, 1, 2, 3];
        let mut out = Vec::with_capacity(5);
        for (entry, l) in ENTRIES.iter().zip(which) {
            out.push(build_compute_entry(
                device,
                loader,
                SHADER,
                entry,
                &[Some(&layouts[l])],
                &[],
            )?);
        }
        Ok(out.try_into().expect("five ocean pipelines"))
    }

    /// The textures, pipelines and groups.
    pub fn new(device: &wgpu::Device, loader: &ShaderLoader) -> Result<Self, ShaderError> {
        let layouts = Self::create_layouts(device);
        let pipelines = Self::pipelines(device, loader, &layouts)?;
        let layers = 2 * OCEAN_CASCADES as u32;
        let modes = array_texture(device, "ocean modes", MODES, layers, 1);
        let rows = array_texture(device, "ocean rows", MODES, layers, 1);
        let field = array_texture(device, "ocean field", FIELD, OCEAN_CASCADES as u32, MIPS);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ocean uniform"),
            size: std::mem::size_of::<OceanUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let modes_v = array_view(&modes, 0);
        let rows_v = array_view(&rows, 0);
        let field_v: Vec<wgpu::TextureView> = (0..MIPS).map(|m| array_view(&field, m)).collect();
        let group = |layout: &wgpu::BindGroupLayout,
                     entries: &[(u32, wgpu::BindingResource<'_>)]| {
            let entries: Vec<wgpu::BindGroupEntry<'_>> = entries
                .iter()
                .map(|(binding, resource)| wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: resource.clone(),
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ocean"),
                layout,
                entries: &entries,
            })
        };
        let tex = wgpu::BindingResource::TextureView;
        let mut groups = vec![
            group(
                &layouts[0],
                &[(0, uniform.as_entire_binding()), (2, tex(&modes_v))],
            ),
            group(&layouts[1], &[(1, tex(&modes_v)), (2, tex(&rows_v))]),
            group(&layouts[1], &[(1, tex(&rows_v)), (2, tex(&modes_v))]),
            group(
                &layouts[2],
                &[
                    (0, uniform.as_entire_binding()),
                    (1, tex(&modes_v)),
                    (3, tex(&field_v[0])),
                ],
            ),
        ];
        for m in 1..MIPS as usize {
            groups.push(group(
                &layouts[3],
                &[(3, tex(&field_v[m])), (4, tex(&field_v[m - 1]))],
            ));
        }
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ocean field"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            field: field.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            }),
            sampler,
            transform: modes,
            texture: field,
            uniform,
            sent: None,
            layouts,
            pipelines,
            groups,
        })
    }

    /// The transforms once recorded passes have run, metres: layer `2c`
    /// holds cascade `c`'s height, displacement x and z and the
    /// derivative of the displacement x along x. Read back to prove the
    /// drawn sea is the simulation's (`tests/gpu_ocean.rs`).
    pub fn transform(&self) -> &wgpu::Texture {
        &self.transform
    }

    /// The texture of [`Ocean::field`], for the same proof.
    pub fn field_texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
    ) -> Result<(), ShaderError> {
        self.pipelines = Self::pipelines(device, loader, &self.layouts)?;
        Ok(())
    }

    /// Set this frame's sea (written when it changed).
    pub fn set(&mut self, queue: &wgpu::Queue, u: &OceanUniform) {
        if self.sent.as_ref() != Some(u) {
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(u));
            self.sent = Some(*u);
        }
    }

    /// Record the modes, the transforms, the fields and their mips of
    /// the first `cascades` cascades (a calm sea has no long waves, still
    /// water none: nothing reads the fields of the others).
    pub fn record(&self, pass: &mut wgpu::ComputePass<'_>, cascades: u32) {
        let n = OCEAN_SIZE / 8;
        let cascades = cascades.min(OCEAN_CASCADES as u32);
        if cascades == 0 {
            return;
        }
        let dispatch = [
            (n, n, cascades),
            (1, OCEAN_SIZE, 2 * cascades),
            (1, OCEAN_SIZE, 2 * cascades),
            (n, n, cascades),
        ];
        for (i, (x, y, z)) in dispatch.into_iter().enumerate() {
            pass.set_pipeline(&self.pipelines[i]);
            pass.set_bind_group(0, &self.groups[i], &[]);
            pass.dispatch_workgroups(x, y, z);
        }
        pass.set_pipeline(&self.pipelines[4]);
        for m in 1..MIPS {
            pass.set_bind_group(0, &self.groups[3 + m as usize], &[]);
            let side = (OCEAN_SIZE >> m).div_ceil(8);
            pass.dispatch_workgroups(side, side, cascades);
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::Vec2;
    use lithium_core::sea::SEA_GRAVITY as GRAVITY;

    use super::*;

    /// A sea `hs` level 0 voxels high along `wind`, the engine's shape.
    fn sea(hs: f32, wind: [f32; 2]) -> SeaParams {
        SeaParams {
            height_m: hs / VPM,
            wind,
            ..SeaParams::default()
        }
    }

    /// WGSL `jonswap`: JONSWAP's frequency spectrum (alpha 1) at `w` for
    /// peak `wp` and peak enhancement `gamma`.
    fn jonswap(w: f32, wp: f32, gamma: f32) -> f32 {
        let sigma = if w <= wp { 0.07 } else { 0.09 };
        let r = (-(w - wp) * (w - wp) / (2.0 * sigma * sigma * wp * wp)).exp();
        let x = wp / w;
        GRAVITY * GRAVITY / w.powi(5) * (-1.25 * x.powi(4)).exp() * gamma.powf(r)
    }

    /// WGSL `ocean_spectrum`: the directional wavenumber spectrum at `k`
    /// (rad/m) of sea `u`.
    fn spectrum(u: &OceanUniform, k: Vec2) -> f32 {
        let kl = k.length();
        if kl < 1e-6 {
            return 0.0;
        }
        let w = (GRAVITY * kl).sqrt();
        let c = (k / kl).dot(Vec2::new(u.wind.x, u.wind.y));
        let lobe = |s: f32| (0.5 + 0.5 * c).max(0.0).powf(s);
        let sea = u.wind.z * jonswap(w, u.wind.w, u.shape.x) * lobe(u.shape.y);
        let swell = if u.swell.x > 0.0 {
            u.swell.x * jonswap(w, u.swell.y, u.swell.w) * lobe(u.swell.z)
        } else {
            0.0
        };
        (sea + swell) * GRAVITY / (2.0 * w * kl)
    }

    /// The variance the shader's modes hold: each mode's h(k) and conj
    /// h0(-k) carry a quarter of its cell's variance times E|g|^2 = 2.
    fn variance(u: &OceanUniform) -> f32 {
        let mut sum = 0.0f64;
        for c in u.cascades {
            let dk = std::f32::consts::TAU / c.x;
            for i in 0..OCEAN_SIZE as i32 {
                for j in 0..OCEAN_SIZE as i32 {
                    let mode = |i: i32| if i >= 128 { i - 256 } else { i };
                    let k = Vec2::new(mode(i) as f32, mode(j) as f32) * dk;
                    let kl = k.length();
                    if kl < c.y || kl >= c.z {
                        continue;
                    }
                    sum += (spectrum(u, k) + spectrum(u, -k)) as f64 * 0.5 * (dk * dk) as f64;
                }
            }
        }
        sum as f32
    }

    #[test]
    fn the_modes_hold_the_drawn_significant_height() {
        let dir = [0.6, 0.8];
        for hs in [2.3f32, 8.0, 20.0] {
            let u = ocean_uniform(&sea(hs, dir), 12.0);
            let drawn = 4.0 * variance(&u).sqrt() * VPM;
            assert!((drawn - hs).abs() < 0.15 * hs, "{hs}: {drawn}");
        }
        let flat = ocean_uniform(&sea(0.0, dir), 12.0);
        assert_eq!(flat.wind.z, 0.0);
        assert_eq!(flat.swell.x, 0.0);
        // A sea that is mostly swell holds the same height, and its swell
        // peaks longer than its wind sea.
        let swell = |hs: f32| SeaParams {
            swell: 0.8,
            swell_steepness: 0.05,
            swell_spread: 48.0,
            steepness: 0.06,
            ..sea(hs, dir)
        };
        for hs in [8.0f32, 30.0] {
            let u = ocean_uniform(&swell(hs), 12.0);
            let drawn = 4.0 * variance(&u).sqrt() * VPM;
            assert!((drawn - hs).abs() < 0.15 * hs, "swell {hs}: {drawn}");
            assert!(u.swell.y < u.wind.w);
        }
    }

    /// WGSL `ocean_hash`.
    fn hash(v: u32) -> u32 {
        let state = v.wrapping_mul(747796405).wrapping_add(2891336453);
        let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277803737);
        (word >> 22) ^ word
    }

    /// WGSL `ocean_h0`: mode (n, m) of cascade `c`.
    fn h0(u: &OceanUniform, c: usize, n: i32, m: i32) -> Vec2 {
        let cc = u.cascades[c];
        let dk = std::f32::consts::TAU / cc.x;
        let k = Vec2::new(n as f32, m as f32) * dk;
        if k.length() < cc.y || k.length() >= cc.z {
            return Vec2::ZERO;
        }
        let h1 = hash(u.seed ^ hash(c as u32 ^ hash(n as u32 ^ hash(m as u32))));
        let h2 = hash(h1 ^ 0x9E37_79B9);
        let u1 = ((h1 >> 8) as f32 + 1.0) / 16777217.0;
        let u2 = (h2 >> 8) as f32 / 16777216.0;
        let r = (-2.0 * u1.ln()).sqrt();
        let a = std::f32::consts::TAU * u2;
        Vec2::new(a.cos(), a.sin()) * r * (0.25 * spectrum(u, k) * dk * dk).sqrt()
    }

    /// The crest-to-trough heights (level 0 voxels) between up-crossings
    /// along lines with the wind (x) over the swell's tile, of sea `u` at
    /// clock 0 (the cascades longer than 2 m; the shader's modes summed
    /// directly, row by row), highest first.
    fn wave_heights(u: &OceanUniform) -> Vec<f32> {
        let (step_m, line_m) = (0.5f32, 8.0f32);
        let side = u.cascades[2].x;
        let points = (side / step_m) as usize;
        let mode = |i: usize| if i >= 128 { i as i32 - 256 } else { i as i32 };
        // h(k, 0) = h0(k) + conj h0(-k), per cascade, the modes with any.
        let modes: Vec<Vec<(usize, i32, Vec2)>> = (0..OCEAN_CASCADES)
            .map(|c| {
                let mut v = Vec::new();
                for i in 0..OCEAN_SIZE as usize {
                    for j in 0..OCEAN_SIZE as usize {
                        let (n, m) = (mode(i), mode(j));
                        let (p, q) = (h0(u, c, n, m), h0(u, c, -n, -m));
                        if p != Vec2::ZERO || q != Vec2::ZERO {
                            v.push((i, m, Vec2::new(p.x + q.x, p.y - q.y)));
                        }
                    }
                }
                v
            })
            .collect();
        let mut heights = Vec::new();
        let mut z = 0.0;
        while z < side {
            let mut h = vec![0.0f32; points];
            for (cascade, modes) in u.cascades.iter().zip(&modes).skip(1) {
                let dk = std::f32::consts::TAU / cascade.x;
                // Per column of modes n, the sum over m at this z.
                let mut row = vec![Vec2::ZERO; OCEAN_SIZE as usize];
                for &(i, m, hk) in modes {
                    let r = &mut row[i];
                    {
                        let a = m as f32 * dk * z;
                        let e = Vec2::new(a.cos(), a.sin());
                        *r += Vec2::new(hk.x * e.x - hk.y * e.y, hk.x * e.y + hk.y * e.x);
                    }
                }
                for (xi, hx) in h.iter_mut().enumerate() {
                    let x = xi as f32 * step_m;
                    for (i, r) in row.iter().enumerate() {
                        if *r == Vec2::ZERO {
                            continue;
                        }
                        let a = mode(i) as f32 * dk * x;
                        *hx += r.x * a.cos() - r.y * a.sin();
                    }
                }
            }
            let (mut lo, mut hi, mut started) = (0.0f32, 0.0f32, false);
            for i in 1..points {
                if h[i - 1] < 0.0 && h[i] >= 0.0 {
                    if started {
                        heights.push((hi - lo) * VPM);
                    }
                    (lo, hi, started) = (h[i], h[i], true);
                }
                lo = lo.min(h[i]);
                hi = hi.max(h[i]);
            }
            z += line_m;
        }
        heights.sort_by(|a, b| b.total_cmp(a));
        heights
    }

    #[test]
    fn a_storms_biggest_swells_stand_over_five_metres() {
        let storm = SeaParams {
            swell: 0.8,
            swell_steepness: 0.05,
            swell_spread: 48.0,
            steepness: 0.06,
            ..sea(60.0, [1.0, 0.0])
        };
        let u = ocean_uniform(&storm, 0.0);
        let h = wave_heights(&u);
        // The highest hundredth's mean (Rayleigh: 1.67 Hs): the biggest
        // of the hundred or so swells in a view.
        let top = h[..h.len() / 100].iter().sum::<f32>() / (h.len() / 100) as f32;
        eprintln!("{} waves, highest {}, top hundredth {top}", h.len(), h[0]);
        assert!((80.0..=92.0).contains(&top), "{top}");
    }

    #[test]
    fn a_level_shows_the_cascades_its_columns_can() {
        let sea = |hs: f32| sea(hs, [1.0, 0.0]);
        let has = |bits: u32, l: u32, c: u32| (bits >> (l * 3 + c)) & 1 == 1;
        // A calm 2.3 voxel chop (2.4 m peak): nothing in the swell's
        // cascade, and level 4's 1 m columns leave out the waves under
        // 2 m.
        let calm = wave_bands(&sea(2.3), 5);
        assert!(has(calm, 0, 0) && has(calm, 0, 1));
        assert!((0..5).all(|l| !has(calm, l, 2)));
        assert!(has(calm, 3, 0) && !has(calm, 4, 0));
        // A storm's 20 voxels: the swell at every level.
        let storm = wave_bands(&sea(20.0), 5);
        assert!((0..5).all(|l| has(storm, l, 2)));
        assert!(!has(storm, 4, 0));
        assert_eq!(wave_bands(&sea(0.0), 5), 0);
        assert_eq!(wave_bands(&sea(20.0), 2) >> 6, 0);
    }

    #[test]
    fn a_storm_is_a_longer_sea_of_the_same_steepness() {
        let calm = ocean_uniform(&sea(2.3, [1.0, 0.0]), 0.0);
        let storm = ocean_uniform(&sea(20.0, [1.0, 0.0]), 0.0);
        // Peak wavelength g 2 pi / wp^2 scales with the height.
        let lp = |u: &OceanUniform| GRAVITY * std::f32::consts::TAU / (u.wind.w * u.wind.w);
        let ratio = lp(&storm) / lp(&calm);
        assert!((ratio - 20.0 / 2.3).abs() < 0.05, "{ratio}");
        assert!((lp(&storm) - 20.0 / VPM / SeaParams::default().steepness).abs() < 0.01);
    }

    #[test]
    fn the_clock_splits_into_whole_seconds_and_the_bands_fit_their_tiles() {
        let u = ocean_uniform(&sea(2.0, [1.0, 0.0]), 3599.75);
        assert_eq!(u.time_s, 3599);
        assert!((u.time_frac - 0.75).abs() < 1e-4);
        for c in 0..OCEAN_CASCADES {
            // The band's shortest wave spans at least two texels (no
            // aliasing) and the next band starts where this one ends.
            assert!(OCEAN_BANDS_M[c].0 >= 2.0 * texel_m(c), "cascade {c}");
            if c + 1 < OCEAN_CASCADES {
                assert_eq!(OCEAN_BANDS_M[c].1, OCEAN_BANDS_M[c + 1].0);
            }
        }
    }
}
