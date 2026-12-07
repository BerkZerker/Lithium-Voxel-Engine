//! The sea the renderer draws is the sea the simulation pushes with:
//! `ocean.wgsl`'s transforms against `lithium_core::sea::Sea` for
//! the same `SeaParams` and clock time, and `ocean_sample.wgsl`
//! (through `ocean_sample_test.wgsl`) against `Sea::sample` at
//! points of the world.
//!
//! The simulation holds cascades 1 and 2 on a grid of 128 a side, the
//! renderer on 256: every second texel of the renderer's lies where one
//! of the simulation's does, so the simulation's own reading (a
//! Catmull-Rom curve through its texels) of those texels must give
//! `Sea::sample`'s height everywhere, the two cascades summed. The
//! heights compared carry no horizontal displacement: the transforms and
//! the fields hold it in channels of their own. Needs a GPU, so it is
//! ignored by default:
//! `cargo test --release -p lithium-render -- --ignored`.

use bytemuck::Zeroable;
use lithium_core::sea::{SEA_HOLD_STEPS, SEA_TILE_COLUMNS, Sea, SeaParams};
use lithium_render::passes::build_compute;
use lithium_render::water::{
    OCEAN_SIZE, OCEAN_TILE_COLUMNS, Ocean, WaterUniform, level0_mip, ocean_uniform, wave_clock,
};
use lithium_render::{GpuContext, ShaderLoader};

/// The renderer's grid and the simulation's, texels a side.
const N: usize = OCEAN_SIZE as usize;
const HALF: usize = N / 2;
const VPM: f64 = lithium_core::consts::VOXELS_PER_METER as f64;
const STEPS_PER_SECOND: f64 = lithium_core::clock::STEPS_PER_SECOND as f64;
/// The cascades the simulation holds.
const HELD: [usize; 2] = [1, 2];

/// A small deterministic generator (splitmix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in [-1, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
}

/// A cascade's tile side, metres.
fn tile_m(c: usize) -> f64 {
    SEA_TILE_COLUMNS[c] as f64 / VPM
}

/// A point of the world for `ocean_sample`. WGSL twin: `OceanQuery` in
/// `ocean_sample_test.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct OceanQuery {
    p: [i32; 2],
    f: [f32; 2],
}

const _: () = assert!(size_of::<OceanQuery>() == 16);

/// The ocean and the pass that reads its fields as the wave maps do.
struct Gpu<'a> {
    ctx: &'a GpuContext,
    ocean: Ocean,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    water: wgpu::Buffer,
}

impl<'a> Gpu<'a> {
    fn new(ctx: &'a GpuContext) -> Self {
        let device = &ctx.device;
        let loader = ShaderLoader::default();
        let ocean = Ocean::new(device, &loader).unwrap_or_else(|e| panic!("{e}"));
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ocean test"),
            entries: &[
                entry(
                    3,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                ),
                entry(
                    4,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(7, buffer(wgpu::BufferBindingType::Uniform)),
                entry(
                    10,
                    buffer(wgpu::BufferBindingType::Storage { read_only: true }),
                ),
                entry(
                    11,
                    buffer(wgpu::BufferBindingType::Storage { read_only: false }),
                ),
            ],
        });
        let pipeline = build_compute(
            device,
            &loader,
            "ocean_sample_test.wgsl",
            &[None, None, Some(&layout)],
            &[],
        )
        .unwrap_or_else(|e| panic!("{e}"));
        // The water uniform's ocean fields, as the renderer sets them.
        let mut u = WaterUniform::zeroed();
        for c in 0..3 {
            u.ocean_cols[c] = OCEAN_TILE_COLUMNS[c];
            u.ocean_mip[c] = level0_mip(c);
        }
        let water = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ocean test water"),
            size: size_of::<WaterUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(&water, 0, bytemuck::bytes_of(&u));
        Self {
            ctx,
            ocean,
            layout,
            pipeline,
            water,
        }
    }

    /// Run the ocean's passes for `sea` at clock step `step`, at the
    /// wave time the renderer would give it.
    fn run(&mut self, sea: &SeaParams, step: u64) {
        let (t, _) = wave_clock(step as f64 / STEPS_PER_SECOND);
        self.ocean.set(&self.ctx.queue, &ocean_uniform(sea, t));
        let mut encoder = self.ctx.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            self.ocean.record(&mut pass, 3);
        }
        self.ctx.queue.submit([encoder.finish()]);
    }

    fn read_buffer(&self, buffer: &wgpu::Buffer) -> Vec<u8> {
        buffer.map_async(wgpu::MapMode::Read, .., |r| r.expect("map results"));
        self.ctx
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let v = buffer
            .slice(..)
            .get_mapped_range()
            .expect("mapped")
            .to_vec();
        buffer.unmap();
        v
    }

    /// Mip 0 of a layer of one of the ocean's textures.
    fn read_layer(&self, texture: &wgpu::Texture, layer: u32) -> Vec<u8> {
        let texel = match texture.format() {
            wgpu::TextureFormat::Rgba32Float => 16,
            wgpu::TextureFormat::Rgba16Float => 8,
            f => panic!("no ocean texture is {f:?}"),
        };
        let row = OCEAN_SIZE * texel;
        let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ocean test readback"),
            size: (row * OCEAN_SIZE) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.ctx.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(OCEAN_SIZE),
                },
            },
            wgpu::Extent3d {
                width: OCEAN_SIZE,
                height: OCEAN_SIZE,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit([encoder.finish()]);
        self.read_buffer(&buffer)
    }

    /// Cascade `c`'s transform, metres: per texel its height,
    /// displacement x and z and the displacement x's derivative along x.
    fn transform(&self, c: usize) -> Vec<[f32; 4]> {
        bytemuck::pod_collect_to_vec(&self.read_layer(self.ocean.transform(), 2 * c as u32))
    }

    /// Cascade `c`'s field as the wave maps sample it, level 0 voxels:
    /// per texel its height and displacement x and z.
    fn field(&self, c: usize) -> Vec<[f32; 4]> {
        let halves: Vec<[u16; 4]> =
            bytemuck::pod_collect_to_vec(&self.read_layer(self.ocean.field_texture(), c as u32));
        halves.into_iter().map(|t| t.map(half)).collect()
    }

    /// `ocean_sample` of the held cascades at `points` (metres), level 0
    /// voxels.
    fn sample(&self, points: &[[f64; 2]]) -> Vec<[f32; 4]> {
        let device = &self.ctx.device;
        let queries: Vec<OceanQuery> = points
            .iter()
            .map(|p| {
                let c = [p[0] * VPM, p[1] * VPM];
                OceanQuery {
                    p: c.map(|v| v.floor() as i32),
                    f: c.map(|v| (v - v.floor()) as f32),
                }
            })
            .collect();
        let make = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let bytes = (queries.len() * 16) as u64;
        let q = make(
            "ocean test queries",
            bytes,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        self.ctx
            .queue
            .write_buffer(&q, 0, bytemuck::cast_slice(&queries));
        let out = make(
            "ocean test results",
            bytes,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let read = make(
            "ocean test readback",
            bytes,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ocean test"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&self.ocean.field),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.ocean.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: self.water.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: q.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(2, &group, &[]);
            pass.dispatch_workgroups((queries.len() as u32).div_ceil(64), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, bytes);
        self.ctx.queue.submit([encoder.finish()]);
        bytemuck::pod_collect_to_vec(&self.read_buffer(&read))
    }
}

/// A half float's value.
fn half(h: u16) -> f32 {
    let (e, m) = ((h >> 10) & 31, (h & 1023) as f32);
    let v = match e {
        0 => m * 2f32.powi(-24),
        31 => f32::NAN,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e as i32 - 15),
    };
    if h >> 15 == 1 { -v } else { v }
}

/// The Catmull-Rom weights of the four texels around a point `f` of the
/// way from the second to the third: how `lithium_core::sea` reads its
/// grid (`sea/field.rs` `cubic`).
fn cubic(f: f32) -> [f32; 4] {
    let (f2, f3) = (f * f, f * f * f);
    [
        -0.5 * f3 + f2 - 0.5 * f,
        1.5 * f3 - 2.5 * f2 + 1.0,
        -1.5 * f3 + 2.0 * f2 + 0.5 * f,
        0.5 * f3 - 0.5 * f2,
    ]
}

/// The height at `(x, z)` metres of the renderer's transforms of the
/// held cascades, read as the simulation reads its own grid: through
/// every second texel, the ones the two grids share.
fn shared_height(transforms: &[Vec<[f32; 4]>; 2], x: f64, z: f64) -> f32 {
    let mut sum = 0.0;
    for (h, c) in transforms.iter().zip(HELD) {
        let texel = tile_m(c) / HALF as f64;
        let (gx, gz) = (
            (x / texel).rem_euclid(HALF as f64),
            (z / texel).rem_euclid(HALF as f64),
        );
        let (x1, z1) = (gx as usize % HALF, gz as usize % HALF);
        let wx = cubic((gx - gx.floor()) as f32);
        let wz = cubic((gz - gz.floor()) as f32);
        for (j, wz) in wz.into_iter().enumerate() {
            let row = 2 * ((z1 + HALF - 1 + j) % HALF) * N;
            for (k, wx) in wx.into_iter().enumerate() {
                sum += h[row + 2 * ((x1 + HALF - 1 + k) % HALF)][0] * wx * wz;
            }
        }
    }
    sum
}

/// The worst and the root mean square of differences, metres.
#[derive(Default)]
struct Diff {
    worst: f32,
    squares: f64,
    count: u32,
}

impl Diff {
    fn add(&mut self, a: f32, b: f32) {
        let d = (a - b).abs();
        self.worst = self.worst.max(d);
        self.squares += (d as f64) * (d as f64);
        self.count += 1;
    }

    fn rms(&self) -> f32 {
        (self.squares / self.count.max(1) as f64).sqrt() as f32
    }

    fn mm(&self) -> String {
        format!(
            "worst {:.3} mm, rms {:.3} mm over {} points",
            self.worst * 1e3,
            self.rms() * 1e3,
            self.count
        )
    }
}

/// The texel positions of cascade `c`'s shared grid (`whole` tiles from
/// the origin), then `random` points of a wide world.
fn points(c: usize, whole: [f64; 2], random: usize, rng: &mut Rng) -> Vec<[f64; 2]> {
    let tile = tile_m(c);
    let mut out = Vec::with_capacity(HALF * HALF + random);
    for j in 0..HALF {
        for i in 0..HALF {
            out.push([
                (whole[0] + i as f64 / HALF as f64) * tile,
                (whole[1] + j as f64 / HALF as f64) * tile,
            ]);
        }
    }
    for _ in 0..random {
        out.push([rng.unit() * 20_000.0, rng.unit() * 20_000.0]);
    }
    out
}

/// A storm's sea in the default pack (`crates/lithium-content/pack/wind.toml`
/// `[sea]` at its highest), running along `wind`.
fn storm(wind: [f32; 2]) -> SeaParams {
    SeaParams {
        height_m: 3.75,
        steepness: 0.06,
        spread: 6.0,
        swell: 0.8,
        swell_steepness: 0.05,
        swell_spread: 48.0,
        choppiness: 1.3,
        shoal_ratio: 0.45,
        shoal_depth_m: 3.0,
        push: 1.0,
        wind,
    }
}

/// A sea of waves about six metres long and no swell: nearly all of it
/// in cascade 1.
fn short_sea() -> SeaParams {
    SeaParams {
        height_m: 0.5,
        steepness: 0.5 / 6.0,
        swell: 0.0,
        ..storm([-0.6, 0.8])
    }
}

#[test]
#[ignore = "needs a GPU"]
fn the_drawn_sea_is_the_simulated_sea() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut gpu = Gpu::new(&ctx);
    let mut rng = Rng(23_007);
    let mut sea = Sea::default();
    let period = 3600 * STEPS_PER_SECOND as u64;
    // Middles of holds, where the simulation's fields are taken: the
    // first, ones a minute and twenty minutes in, the period's last and
    // one in the clock's second hour.
    let (mut held, mut half_float) = (Diff::default(), Diff::default());
    for (params, step) in [
        (storm([0.8, 0.6]), 3),
        (storm([0.8, 0.6]), 6_003),
        (storm([-1.0, 0.0]), 148_143),
        (storm([0.0, -1.0]), period - 3),
        (storm([0.6, -0.8]), period + 72_603),
        (short_sea(), 6_003),
        (
            SeaParams {
                height_m: 0.14,
                ..storm([0.8, 0.6])
            },
            7_203,
        ),
    ] {
        assert_eq!(Sea::hold_of(step), step, "a hold's middle");
        sea.prepare_for(&params, step);
        gpu.run(&params, step);
        let transforms = HELD.map(|c| gpu.transform(c));
        let mut case = Diff::default();
        for c in HELD {
            for p in points(c, [-3.0, 5.0], 2048, &mut rng) {
                case.add(
                    shared_height(&transforms, p[0], p[1]),
                    sea.sample(p[0], p[1]).height,
                );
            }
        }
        println!("{params:?} at step {step}: {}", case.mm());
        // The same sea to a millimetre (measured: under 0.01 mm early
        // in the hour, 0.46 mm at its end, where the wave clock's f32
        // seconds are coarsest).
        assert!(case.worst < 1e-3, "{params:?} at step {step}");
        held.worst = held.worst.max(case.worst);
        held.squares += case.squares;
        held.count += case.count;
        for (i, c) in HELD.into_iter().enumerate() {
            // The height is the surface's own: where a texel's water
            // has moved to lies in the channels beside it, in the
            // transform and in the field the wave maps sample.
            let rms = |ch: usize| {
                let s: f64 = transforms[i].iter().map(|t| (t[ch] as f64).powi(2)).sum();
                (s / (N * N) as f64).sqrt()
            };
            assert!(
                rms(0) == 0.0 || rms(1).max(rms(2)) > 0.2 * rms(0),
                "cascade {c} of {params:?} is displaced: {} {} {}",
                rms(0),
                rms(1),
                rms(2)
            );
            let field = gpu.field(c);
            for (f, t) in field.iter().zip(&transforms[i]) {
                half_float.add(f[0] / VPM as f32, t[0]);
                let d = params.choppiness * t[1] - f[1] / VPM as f32;
                assert!(
                    d.abs() < 1e-2,
                    "the field's displacement is the transform's"
                );
            }
        }
    }
    println!("holds: {}", held.mm());
    println!("the fields' half floats: {}", half_float.mm());
    // A half float holds a storm's 6 m crest (96 voxels) to 1/32 voxel.
    assert!(half_float.worst < 2.5e-3);

    // Between a hold's middles the simulation carries its height by the
    // surface's rate: the clock's start (the first hold's middle is step
    // 3) and steps either side of a middle.
    let mut carried = Diff::default();
    for step in [0, 1_001, 1_004, period + 8] {
        let params = storm([0.8, 0.6]);
        sea.prepare_for(&params, step);
        gpu.run(&params, step);
        let transforms = HELD.map(|c| gpu.transform(c));
        for c in HELD {
            for p in points(c, [2.0, -1.0], 2048, &mut rng) {
                carried.add(
                    shared_height(&transforms, p[0], p[1]),
                    sea.sample(p[0], p[1]).height,
                );
            }
        }
    }
    println!(
        "carried up to {} steps: {}",
        SEA_HOLD_STEPS / 2,
        carried.mm()
    );
    assert!(carried.worst < 5e-3);
}

#[test]
#[ignore = "needs a GPU"]
fn the_wave_maps_read_the_sea_where_it_is() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut gpu = Gpu::new(&ctx);
    let mut rng = Rng(23_008);
    let mut sea = Sea::default();
    let step = 6_003;
    let mut compare = |params: &SeaParams, points: &[[f64; 2]]| {
        sea.prepare_for(params, step);
        gpu.run(params, step);
        let mut d = Diff::default();
        for (p, s) in points.iter().zip(gpu.sample(points)) {
            d.add(s[0] / VPM as f32, sea.sample(p[0], p[1]).height);
        }
        d
    };
    // At the texels the grids share, a sampler must return the texel
    // itself: a sea in cascade 1 alone at cascade 1's texels (half a
    // texel off, 0.13 m, it would differ by centimetres).
    let short = compare(&short_sea(), &points(1, [-7.0, 2.0], 0, &mut rng));
    println!("cascade 1's texels, a short sea: {}", short.mm());
    // A storm at cascade 2's texels (half a texel off: 0.82 m): what is
    // left is cascade 1 between its texels, the sampler's straight line
    // against the simulation's curve.
    let long = compare(&storm([0.8, 0.6]), &points(2, [3.0, -4.0], 0, &mut rng));
    println!("cascade 2's texels, a storm: {}", long.mm());
    // And anywhere: both cascades between their texels.
    let any: Vec<[f64; 2]> = (0..16_384)
        .map(|_| [rng.unit() * 20_000.0, rng.unit() * 20_000.0])
        .collect();
    let between = compare(&storm([0.8, 0.6]), &any);
    println!("anywhere, a storm: {}", between.mm());
    assert!(short.worst < 2e-3, "{}", short.mm());
    assert!(long.rms() < 1e-2, "{}", long.mm());
    assert!(between.rms() < 2e-2, "{}", between.mm());
}
