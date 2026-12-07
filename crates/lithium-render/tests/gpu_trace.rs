//! GPU-vs-CPU traversal agreement (ARCHITECTURE §4.5, §5).
//!
//! Uploads a random two-level world, traces the same rays with
//! `trace.wgsl` (through `trace_test.wgsl`) and with
//! `World::trace_from_level`, and requires the same hit voxel, level,
//! normal and material with `t` within 1e-3 voxel. Also checks the beam
//! pre-pass machinery (ARCHITECTURE §7 step 0): traces restarted at a
//! conservative skip distance are bit-identical to full traces, and a
//! rendered frame is identical with the pre-pass on and off, and that
//! dynamic objects (ARCHITECTURE §4.8) at random transforms are hit the
//! same way by both tracers. Worlds with water and (stained) glass are
//! traced with the `TRACE_TRANSLUCENT` pipeline both stopping at
//! translucent voxels and crossing them (`World::trace_through`): the same
//! hits, the same path length inside them and the same optical depth. Needs
//! a GPU, so it is ignored by default: `cargo test -p lithium-render --
//! --ignored`.

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, Quat, UVec2, UVec3, Vec3};
use lithium_core::coords::voxel_size_m;
use lithium_core::object::{pack_dense, solid_sphere};
use lithium_core::{Edit, LevelConfig, ObjectState, PackedChunk, Ray, World, WorldConfig};
use lithium_render::accel::Accel;
use lithium_render::context::TraceBackendChoice;
use lithium_render::passes::{
    OBJECT_CONSTANT, OUTSIDE_CONSTANT, TRANSLUCENT_CONSTANT, TraceBackend, build_compute_backend,
};
use lithium_render::wgpu;
use lithium_render::{
    Camera, GpuContext, GpuWorld, MAX_GPU_OBJECTS, RenderSettings, Renderer, ShaderLoader,
};

/// Allowed `t` difference in voxels of the hit level.
const T_TOL_VOXELS: f32 = 1e-3;

/// Rust twin of `TestRay` in `trace_test.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct TestRay {
    origin: [f32; 3],
    t_max: f32,
    dir: [f32; 3],
    min_level: u32,
    t_skip: f32,
    /// Bit 0: cross translucent voxels.
    flags: u32,
    _pad: [u32; 2],
}

/// Rust twin of `TestHit` in `trace_test.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct TestHit {
    t: f32,
    material: u32,
    level: u32,
    iterations: u32,
    normal: [i32; 3],
    hit: u32,
    voxel: [i32; 3],
    object: u32,
    optical_depth: [f32; 3],
    translucent_t: f32,
}

const _: () = assert!(size_of::<TestRay>() == 48);
const _: () = assert!(size_of::<TestHit>() == 64);

/// How a test traces translucent voxels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Translucent {
    /// The pipeline without `TRACE_TRANSLUCENT`.
    Off,
    /// `TRACE_TRANSLUCENT`, rays stopping at translucent voxels (primary
    /// rays): must match the plain CPU trace.
    Stop,
    /// `TRACE_TRANSLUCENT`, rays crossing them: `World::trace_through`.
    Cross,
}

/// SplitMix64 (no dependency).
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
    fn vec3(&mut self, lo: Vec3, hi: Vec3) -> Vec3 {
        Vec3::new(
            self.range(lo.x, hi.x),
            self.range(lo.y, hi.y),
            self.range(lo.z, hi.z),
        )
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next_u64() % n as u64) as u32
    }
    fn unit(&mut self) -> Vec3 {
        loop {
            let v = self.vec3(Vec3::splat(-1.0), Vec3::splat(1.0));
            let l = v.length_squared();
            if l > 1e-4 && l <= 1.0 {
                return v / l.sqrt();
            }
        }
    }
}

/// Level 0: 4^3 chunks (-4..12 m) tracing to 5 m; level 1: 4^3 chunks of
/// 8 m (-8..24 m). Random spheres, boxes, single voxels and a uniform
/// chunk at level 0, downsampled into level 1, plus coarse-only spheres and
/// a uniform chunk at level 1; a few level 0 chunks unloaded.
fn random_world(seed: u64) -> World {
    random_world_with(seed, true)
}

/// [`random_world`], optionally with every chunk loaded.
fn random_world_with(seed: u64, unload: bool) -> World {
    let l0 = LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: 5.0,
    };
    let l1 = LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    };
    let mut cfg = WorldConfig::from_levels(vec![l0, l1]);
    cfg.brick_pool_capacity = 200_000;
    cfg.chunk_pool_capacity = 4096;
    let mut w = lithium_core::testutil::world(cfg);
    let mut d = Default::default();
    w.recenter_level(0, IVec3::ONE, &mut d).unwrap();
    w.recenter_level(1, IVec3::ONE, &mut d).unwrap();
    for c in w.levels[0].window_coords().collect::<Vec<_>>() {
        let slot = w.levels[0].slot_of(c);
        w.levels[0].table[slot] = lithium_core::ChunkRef::EMPTY;
    }
    let mut rng = Rng(seed);
    for i in 0..160 {
        let material = if i % 5 == 4 {
            0
        } else {
            1 + rng.below(6) as u8
        };
        let e = if i % 7 == 3 {
            let min = rng.vec3(Vec3::ZERO, Vec3::splat(7.0));
            Edit::Box {
                min: min.as_dvec3(),
                max: (min + rng.vec3(Vec3::splat(0.1), Vec3::splat(2.0))).as_dvec3(),
                material,
            }
        } else {
            Edit::Sphere {
                center: (rng.vec3(Vec3::ZERO, Vec3::splat(8.0))).as_dvec3(),
                radius: rng.range(0.05, 1.4),
                material,
            }
        };
        w.apply_edit(&e).unwrap();
    }
    for _ in 0..400 {
        let v = rng.vec3(Vec3::ZERO, Vec3::splat(128.0)).as_ivec3();
        w.set_voxel(0, v, 1 + rng.below(9) as u8).unwrap();
    }
    // Uniform chunk sentinel at level 0 (x -4..0, y 0..4, z 4..8 m).
    w.insert_packed(0, IVec3::new(-1, 0, 1), &PackedChunk::uniform(9))
        .unwrap();
    w.downsample_region(0, IVec3::splat(-1), IVec3::splat(2))
        .unwrap();
    // Streaming in progress: a few level 0 chunks are unloaded again, so
    // rays fall back to level 1 over them.
    let unloaded: &[IVec3] = if unload {
        &[
            IVec3::new(0, 0, 0),
            IVec3::new(1, 0, 0),
            IVec3::new(1, 1, 1),
            IVec3::new(-1, 1, 0),
        ]
    } else {
        &[]
    };
    for &c in unloaded {
        w.evict_chunk(0, c);
    }
    // Coarse-only spheres outside level 0's window.
    for _ in 0..80 {
        let c = rng.vec3(Vec3::splat(-8.0), Vec3::splat(24.0));
        let r = rng.range(0.3, 2.0);
        let (lo, hi) = (
            ((c - r) * 8.0).floor().as_ivec3(),
            ((c + r) * 8.0).floor().as_ivec3(),
        );
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let v = IVec3::new(x, y, z);
                    let p = (v.as_vec3() + 0.5) / 8.0;
                    let fine = p.cmpge(Vec3::splat(-4.0)).all() && p.cmplt(Vec3::splat(12.0)).all();
                    if !fine && p.distance(c) < r && w.levels[1].contains(v >> 6) {
                        w.set_voxel(1, v, 8).unwrap();
                    }
                }
            }
        }
    }
    // Uniform chunk at level 1 outside the fine footprint (x 16..24 m).
    w.insert_packed(1, IVec3::new(2, -1, 2), &PackedChunk::uniform(11))
        .unwrap();
    w
}

/// [`random_world`] with every chunk in the top row of both windows (L0
/// 8..12 m, L1 16..24 m) empty, so upward rays leave the levels' solid
/// rows: exercises the tracer's solid-top clip (`LevelInfo::solid_top_m`).
fn open_sky_world(seed: u64) -> World {
    let mut w = random_world(seed);
    for li in 0..2 {
        let top = w.levels[li].max_chunk().y - 1;
        let coords: Vec<IVec3> = w.levels[li]
            .window_coords()
            .filter(|c| c.y == top)
            .collect();
        for c in coords {
            w.evict_chunk(li, c);
            let slot = w.levels[li].slot_of(c);
            w.levels[li].table[slot] = lithium_core::ChunkRef::EMPTY;
        }
    }
    w
}

fn random_rays(n: usize, seed: u64) -> Vec<(Ray, f32, u32)> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|_| {
            // Most origins in the dense level 0 region, the rest anywhere
            // in the level 1 window.
            let o = if rng.below(5) < 3 {
                rng.vec3(Vec3::splat(-1.0), Vec3::splat(9.0))
            } else {
                rng.vec3(Vec3::splat(-7.0), Vec3::splat(23.0))
            };
            let mut d = rng.unit();
            match rng.below(12) {
                0 => d.x = 0.0,
                1 => {
                    d.y = 0.0;
                    d.z = 0.0;
                }
                2 => d = Vec3::new(0.0, -1.0, 0.0),
                _ => {}
            }
            let t_max = [2.0, 30.0, 100.0][rng.below(3) as usize];
            let min_level = u32::from(rng.below(5) == 0);
            (Ray::new(o, d), t_max, min_level)
        })
        .collect()
}

/// Dispatch `rays` through trace_test.wgsl with positions relative to
/// `render_origin`; with `skips` the pipeline is built with `TRACE_RESTART`
/// and ray `i` starts at beam distance `skips[i]`.
fn gpu_trace_with(
    ctx: &GpuContext,
    world: &mut World,
    rays: &[(Ray, f32, u32)],
    render_origin: DVec3,
    skips: Option<&[f32]>,
) -> Vec<TestHit> {
    gpu_trace_opts(ctx, world, rays, render_origin, skips, ALL_SKIPS)
}

/// [`gpu_trace_with`] (no beam skips) in translucency mode `mode`.
fn gpu_trace_mode(
    ctx: &GpuContext,
    world: &mut World,
    rays: &[(Ray, f32, u32)],
    render_origin: DVec3,
    mode: Translucent,
) -> Vec<TestHit> {
    gpu_trace_full(ctx, world, rays, render_origin, None, ALL_SKIPS, mode)
}

/// Both exact traversal skips (tight brick boxes, Chebyshev jumps).
const ALL_SKIPS: &[(&str, f64)] = &[("TRACE_BOXES", 1.0), ("TRACE_JUMPS", 1.0)];

/// [`gpu_trace_with`] with the given skip overrides (`TRACE_BOXES`,
/// `TRACE_JUMPS`; none: the plain walk).
fn gpu_trace_opts(
    ctx: &GpuContext,
    world: &mut World,
    rays: &[(Ray, f32, u32)],
    render_origin: DVec3,
    skips: Option<&[f32]>,
    skip_constants: &[(&str, f64)],
) -> Vec<TestHit> {
    gpu_trace_full(
        ctx,
        world,
        rays,
        render_origin,
        skips,
        skip_constants,
        Translucent::Off,
    )
}

/// [`gpu_trace_opts`] in translucency mode `mode`.
fn gpu_trace_full(
    ctx: &GpuContext,
    world: &mut World,
    rays: &[(Ray, f32, u32)],
    render_origin: DVec3,
    skips: Option<&[f32]>,
    skip_constants: &[(&str, f64)],
    mode: Translucent,
) -> Vec<TestHit> {
    let device = &ctx.device;
    let mut gw = GpuWorld::new(device, &ctx.limits, world).expect("GPU world fits");
    gw.upload_all(&ctx.queue, world);
    gw.update_objects(&ctx.queue, world, render_origin, render_origin);
    gw.update_levels(&ctx.queue, world, render_origin, |_, d| d);
    let input = test_rays(rays, render_origin, skips, mode);
    // The object-tracing variant (objects or not): what renders whenever
    // a world has objects.
    let mut constants = vec![
        ("TRACE_RESTART", f64::from(u8::from(skips.is_some()))),
        OBJECT_CONSTANT,
        OUTSIDE_CONSTANT,
    ];
    constants.extend_from_slice(skip_constants);
    if mode != Translucent::Off {
        constants.push(TRANSLUCENT_CONSTANT);
    }
    run_test_rays(
        ctx,
        gw.layout(),
        gw.bind_group(),
        &input,
        &constants,
        TraceBackend::Compute,
        None,
    )
}

/// The GPU rays of `rays` relative to `render_origin`.
fn test_rays(
    rays: &[(Ray, f32, u32)],
    render_origin: DVec3,
    skips: Option<&[f32]>,
    mode: Translucent,
) -> Vec<TestRay> {
    rays.iter()
        .enumerate()
        .map(|(i, (r, t_max, min_level))| TestRay {
            origin: (r.origin.as_dvec3() - render_origin).as_vec3().to_array(),
            t_max: *t_max,
            dir: r.dir.to_array(),
            min_level: *min_level,
            t_skip: skips.map_or(0.0, |s| s[i]),
            flags: u32::from(mode == Translucent::Cross),
            _pad: [0; 2],
        })
        .collect()
}

/// Trace `input` through trace_test.wgsl on `backend` with group 0 =
/// `world_group` (layout `world_layout`); `accel` records its builds
/// before the dispatch.
fn run_test_rays(
    ctx: &GpuContext,
    world_layout: &wgpu::BindGroupLayout,
    world_group: &wgpu::BindGroup,
    input: &[TestRay],
    constants: &[(&str, f64)],
    backend: TraceBackend,
    accel: Option<&mut Accel>,
) -> Vec<TestHit> {
    let device = &ctx.device;
    let ray_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test rays"),
        size: size_of_val(input) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    ctx.queue
        .write_buffer(&ray_buf, 0, bytemuck::cast_slice(input));
    let hit_bytes = (input.len() * size_of::<TestHit>()) as u64;
    let hit_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test hits"),
        size: hit_bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test readback"),
        size: hit_bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let entry = |binding, read_only| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("test io"),
        entries: &[entry(0, true), entry(1, false)],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("test io"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ray_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: hit_buf.as_entire_binding(),
            },
        ],
    });
    let pipeline = build_compute_backend(
        device,
        &ShaderLoader::default(),
        "trace_test.wgsl",
        "main",
        &[Some(world_layout), Some(&layout)],
        constants,
        backend,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let mut encoder = device.create_command_encoder(&Default::default());
    if let Some(a) = accel {
        a.record(&mut encoder);
    }
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, world_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.dispatch_workgroups((input.len() as u32).div_ceil(64), 1, 1);
    }
    encoder.copy_buffer_to_buffer(&hit_buf, 0, &read_buf, 0, hit_bytes);
    ctx.queue.submit([encoder.finish()]);
    read_buf.map_async(wgpu::MapMode::Read, .., |r| r.expect("map hits"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let out = bytemuck::cast_slice::<u8, TestHit>(
        &read_buf.slice(..).get_mapped_range().expect("mapped"),
    )
    .to_vec();
    read_buf.unmap();
    out
}

#[derive(Default, Debug)]
struct Tally {
    hits: usize,
    misses: usize,
    exact: usize,
    ties: usize,
    failures: Vec<String>,
    max_t_err_voxels: f32,
    gpu_iterations: u64,
    cpu_iterations: u64,
    object_hits: usize,
    /// Rays that crossed translucent voxels.
    crossed: usize,
}

/// `TestHit::object` of a world hit (`OBJECT_NONE` in `common.wgsl`).
const OBJECT_NONE: u32 = u32::MAX;

fn compare(world: &World, rays: &[(Ray, f32, u32)], gpu: &[TestHit]) -> Tally {
    compare_mode(world, rays, gpu, Translucent::Off)
}

/// Whether the GPU's translucent path and optical depth match the CPU's.
/// The path is a sum of the same `t` differences, so it may differ by
/// the hits' `t` tolerance per boundary, widened for grazing rays as the
/// hits' is (a crossing ends on the plane a grazing ray barely leaves);
/// the optical depth by that length error times the densest extinction
/// crossed (stained glass: about 60 per metre), plus 1e-4 relative (the
/// GPU's `log` and fused multiply-adds differ from libm's in the last
/// bits).
fn same_transmission(
    world: &World,
    ray: &Ray,
    cpu: &lithium_core::raycast::Transmission,
    g: &TestHit,
) -> bool {
    same_transmission_within(world, ray, cpu, g, T_TOL_VOXELS)
}

/// [`same_transmission`] with `tol` voxels per boundary.
fn same_transmission_within(
    world: &World,
    ray: &Ray,
    cpu: &lithium_core::raycast::Transmission,
    g: &TestHit,
    tol: f32,
) -> bool {
    let grazing = ray.dir.abs().max(Vec3::splat(1e-6));
    let grazing = grazing.x.min(grazing.y).min(grazing.z).clamp(0.1, 1.0);
    let t_tol = 2.0 * tol * voxel_size_m(0) / grazing;
    let densest = (0..=255u8)
        .map(|m| Vec3::from_array(world.materials.extinction(m)).max_element())
        .fold(0.0f32, f32::max);
    let od = Vec3::from_array(g.optical_depth);
    let od_tol = 1e-4 * cpu.optical_depth.max_element() + densest * t_tol;
    (cpu.translucent_t - g.translucent_t).abs() <= t_tol
        && (cpu.optical_depth - od).abs().max_element() <= od_tol
}

/// [`compare`] in translucency mode `mode`: the CPU traces through
/// translucent voxels for [`Translucent::Cross`] and the transmission must
/// match too.
fn compare_mode(
    world: &World,
    rays: &[(Ray, f32, u32)],
    gpu: &[TestHit],
    mode: Translucent,
) -> Tally {
    let mut tally = Tally::default();
    for (i, ((ray, t_max, min_level), g)) in rays.iter().zip(gpu).enumerate() {
        let cpu = if mode == Translucent::Cross {
            world.trace_through(*ray, 0.0, *t_max, *min_level as usize)
        } else {
            world.trace_from_level(*ray, 0.0, *t_max, *min_level as usize)
        };
        if mode == Translucent::Cross {
            if cpu.transmission.translucent_t > 0.0 {
                tally.crossed += 1;
            }
            if !same_transmission(world, ray, &cpu.transmission, g) {
                tally.failures.push(format!(
                    "ray {i} {ray:?}: transmission cpu {:?} gpu {:?} {}",
                    cpu.transmission, g.optical_depth, g.translucent_t
                ));
                continue;
            }
        }
        tally.gpu_iterations += g.iterations as u64;
        tally.cpu_iterations += cpu.iterations as u64;
        match (cpu.hit, g.hit != 0) {
            (None, false) => {
                tally.misses += 1;
                tally.exact += 1;
            }
            (Some(c), true) => {
                tally.hits += 1;
                let vs = voxel_size_m(c.level);
                // The entry plane's rounding, seen along the ray: a ray
                // grazing the entered face turns a 1e-4 voxel difference
                // of the plane into a larger one of t.
                let grazing = ray.dir.dot(c.normal.as_vec3()).abs().clamp(0.1, 1.0);
                let t_err = (c.t - g.t).abs() / vs * grazing;
                // GPU object indices are buffer slots: id order here.
                let g_object = (g.object != OBJECT_NONE).then(|| {
                    let id = world.objects.ids()[g.object as usize];
                    world.objects.get(id).map_or(u64::MAX, |o| o.serial)
                });
                let same = c.voxel.to_array() == g.voxel
                    && c.level as u32 == g.level
                    && c.normal.to_array() == g.normal
                    && c.material as u32 == g.material
                    && c.object == g_object;
                if c.object.is_some() {
                    tally.object_hits += 1;
                }
                if same && t_err <= T_TOL_VOXELS {
                    tally.exact += 1;
                    tally.max_t_err_voxels = tally.max_t_err_voxels.max(t_err);
                } else if t_err <= T_TOL_VOXELS
                    && c.level as u32 == g.level
                    && c.object == g_object
                    && near_tie(world, ray, &c, vs)
                {
                    // Both entered at the same t through an edge or corner of
                    // several voxels; float rounding picked a different one.
                    tally.ties += 1;
                } else {
                    tally.failures.push(format!(
                        "ray {i} {ray:?} t_max {t_max} min_level {min_level}: cpu {c:?} gpu {g:?}"
                    ));
                }
            }
            (c, _) => {
                tally.failures.push(format!(
                    "ray {i} {ray:?} t_max {t_max} min_level {min_level}: cpu {c:?} gpu {g:?}"
                ));
            }
        }
    }
    tally
}

/// Whether the ray's entry point at the hit lies within float noise of a
/// voxel edge (two or more boundary planes at once), in object voxel space
/// for an object hit.
fn near_tie(world: &World, ray: &Ray, hit: &lithium_core::Hit, vs: f32) -> bool {
    let p = match hit.object.and_then(|serial| world.object(serial)) {
        Some(o) => o.world_to_local(ray.at(hit.t).as_dvec3()),
        None => ray.at(hit.t) / vs,
    };
    let frac = (p - p.round()).abs();
    let near = frac.cmplt(Vec3::splat(1e-3)).bitmask().count_ones();
    // A ray starting inside a voxel within float noise of a face: either
    // voxel is right.
    near >= 2 || (hit.t == 0.0 && near >= 1)
}

#[test]
#[ignore = "needs a GPU"]
fn gpu_trace_matches_cpu_raycast() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let rays = random_rays(50_000, 7);
    for (name, mut world) in [
        ("random", random_world(0x5EED)),
        ("open sky", open_sky_world(0x5EED)),
    ] {
        check_world(&ctx, name, &mut world, &rays);
    }
    // Water and glass, with the translucent pipeline stopping at them
    // (primary rays) and crossing them (shadow, bounce, refracted rays),
    // and the world without them in the translucent pipeline.
    let mut wet = wet_world(0x5EED);
    for mode in [Translucent::Off, Translucent::Stop, Translucent::Cross] {
        check_world_mode(&ctx, "water and glass", &mut wet, &rays, mode);
    }
    check_world_mode(
        &ctx,
        "random",
        &mut random_world(0x5EED),
        &rays,
        Translucent::Stop,
    );
}

/// [`random_world`] with pools of water, glass and stained glass at both
/// levels, a uniform water brick and a uniform water chunk at level 0 and
/// one at level 1.
fn wet_world(seed: u64) -> World {
    let mut w = random_world(seed);
    add_pools(&mut w, seed);
    w
}

/// Add [`wet_world`]'s pools to `w`.
fn add_pools(w: &mut World, seed: u64) {
    use lithium_core::testutil::mat::{GLASS, ICE, STAINED_GLASS_BLUE, WATER};
    let mut rng = Rng(seed ^ 0x3E7);
    for i in 0..30 {
        let material = [WATER, GLASS, STAINED_GLASS_BLUE, ICE][i % 4];
        let min = rng.vec3(Vec3::ZERO, Vec3::splat(7.0));
        w.apply_edit(&Edit::Box {
            min: min.as_dvec3(),
            max: (min + rng.vec3(Vec3::splat(0.2), Vec3::splat(3.0))).as_dvec3(),
            material,
        })
        .unwrap();
    }
    w.apply_edit(&Edit::Box {
        min: DVec3::new(4.0, 2.0, 2.0),
        max: DVec3::new(4.5, 2.5, 2.5),
        material: WATER,
    })
    .unwrap();
    w.insert_packed(0, IVec3::new(2, -1, 0), &PackedChunk::uniform(WATER))
        .unwrap();
    w.downsample_region(0, IVec3::splat(-1), IVec3::splat(2))
        .unwrap();
    w.insert_packed(1, IVec3::new(-1, -1, 2), &PackedChunk::uniform(WATER))
        .unwrap();
}

/// Trace `rays` on the GPU and the CPU with two render origins and assert
/// that they agree.
fn check_world(ctx: &GpuContext, name: &str, world: &mut World, rays: &[(Ray, f32, u32)]) {
    check_world_mode(ctx, name, world, rays, Translucent::Off);
}

/// [`check_world`] in translucency mode `mode`.
fn check_world_mode(
    ctx: &GpuContext,
    name: &str,
    world: &mut World,
    rays: &[(Ray, f32, u32)],
    mode: Translucent,
) {
    let origin_l0 = GpuWorld::render_origin(world);
    for render_origin in [DVec3::ZERO, origin_l0] {
        let gpu = gpu_trace_mode(ctx, world, rays, render_origin, mode);
        let t = compare_mode(world, rays, &gpu, mode);
        eprintln!(
            "{name} world ({mode:?}), render origin {render_origin}: {} rays, {} hits, {} misses, {} exact, {} edge ties, {} crossed translucent, {} failures, max t error {:.2e} voxels, iterations gpu {} cpu {}",
            rays.len(),
            t.hits,
            t.misses,
            t.exact,
            t.ties,
            t.crossed,
            t.failures.len(),
            t.max_t_err_voxels,
            t.gpu_iterations,
            t.cpu_iterations
        );
        assert!(t.hits > rays.len() / 4, "world too sparse: {} hits", t.hits);
        if mode == Translucent::Cross {
            assert!(
                t.crossed > rays.len() / 20,
                "too few crossings: {}",
                t.crossed
            );
        }
        let levels: Vec<usize> = (0..2)
            .map(|l| gpu.iter().filter(|h| h.hit != 0 && h.level == l).count())
            .collect();
        eprintln!("  GPU hits per level: {levels:?}");
        assert!(levels[1] > rays.len() / 50, "need level 1 hits: {levels:?}");
        assert!(
            t.failures.is_empty(),
            "{} mismatches, first ones:\n{}",
            t.failures.len(),
            t.failures
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            t.ties * 1000 <= rays.len(),
            "too many edge ties: {}",
            t.ties
        );
    }
}

/// The ray-query backend's tolerance (traversal-math.md §17
/// "Tolerance"): `t` may differ from the CPU's by this many voxels of the
/// hit level (seen along the entered face's normal, as [`T_TOL_VOXELS`]):
/// the brick entry comes from a slab test, not the accumulated chunk walk.
const RQ_T_TOL_VOXELS: f32 = 1e-2;

/// Fraction of rays whose ray-query result must match the CPU (both miss,
/// or the same voxel, level and material within [`RQ_T_TOL_VOXELS`], or an
/// edge tie); the rest (grazing contacts that the hardware box test drops)
/// are listed.
const RQ_MIN_MATCH: f64 = 0.999;

/// [`gpu_trace_mode`] on the ray-query backend: the acceleration
/// structures built in full, then trace_test.wgsl with trace_rq.wgsl.
fn gpu_trace_rq(
    ctx: &GpuContext,
    world: &mut World,
    rays: &[(Ray, f32, u32)],
    render_origin: DVec3,
    mode: Translucent,
) -> Vec<TestHit> {
    let (device, queue) = (&ctx.device, &ctx.queue);
    let mut gw = GpuWorld::new(device, &ctx.limits, world).expect("GPU world fits");
    gw.upload_all(queue, world);
    gw.update_objects(queue, world, render_origin, render_origin);
    gw.update_levels(queue, world, render_origin, |_, d| d);
    let mut accel = Accel::new(device, queue, world, &mut gw, render_origin);
    accel.update(device, queue, world, &mut gw, render_origin);
    let input = test_rays(rays, render_origin, None, mode);
    let mut constants = vec![OBJECT_CONSTANT, OUTSIDE_CONSTANT];
    if mode != Translucent::Off {
        constants.push(TRANSLUCENT_CONSTANT);
    }
    let (layout, group) = (accel.layout().clone(), accel.bind_group().clone());
    run_test_rays(
        ctx,
        &layout,
        &group,
        &input,
        &constants,
        TraceBackend::RayQuery,
        Some(&mut accel),
    )
}

/// How the ray-query backend compares with the CPU.
#[derive(Debug, Default)]
struct RqTally {
    both_miss: usize,
    hits: usize,
    /// Same voxel, level, material and normal, `t` within [`T_TOL_VOXELS`].
    exact: usize,
    /// Same voxel, level and material, `t` within [`RQ_T_TOL_VOXELS`].
    within: usize,
    ties: usize,
    crossed: usize,
    max_t_err_voxels: f32,
    failures: Vec<String>,
}

fn compare_rq(
    world: &World,
    rays: &[(Ray, f32, u32)],
    gpu: &[TestHit],
    mode: Translucent,
) -> RqTally {
    let mut t = RqTally::default();
    for (i, ((ray, t_max, min_level), g)) in rays.iter().zip(gpu).enumerate() {
        let cpu = if mode == Translucent::Cross {
            world.trace_through(*ray, 0.0, *t_max, *min_level as usize)
        } else {
            world.trace_from_level(*ray, 0.0, *t_max, *min_level as usize)
        };
        let fail = |what: &str| {
            format!(
                "ray {i} {ray:?} t_max {t_max} min_level {min_level}: {what}: cpu {:?} gpu {g:?}",
                cpu.hit
            )
        };
        if mode == Translucent::Cross {
            if cpu.transmission.translucent_t > 0.0 {
                t.crossed += 1;
            }
            if !same_transmission_within(world, ray, &cpu.transmission, g, RQ_T_TOL_VOXELS) {
                t.failures
                    .push(fail(&format!("transmission {:?}", cpu.transmission)));
                continue;
            }
        }
        match (cpu.hit, g.hit != 0) {
            (None, false) => t.both_miss += 1,
            (Some(c), true) => {
                // GPU object indices are buffer slots: id order here.
                let g_object = (g.object != OBJECT_NONE).then(|| {
                    let id = world.objects.ids()[g.object as usize];
                    world.objects.get(id).map_or(u64::MAX, |o| o.serial)
                });
                t.hits += 1;
                let vs = voxel_size_m(c.level);
                let grazing = ray.dir.dot(c.normal.as_vec3()).abs().clamp(0.1, 1.0);
                let err = (c.t - g.t).abs() / vs * grazing;
                let same = c.voxel.to_array() == g.voxel
                    && c.level as u32 == g.level
                    && c.material as u32 == g.material
                    && c.object == g_object;
                if same && err <= RQ_T_TOL_VOXELS {
                    t.max_t_err_voxels = t.max_t_err_voxels.max(err);
                    if err <= T_TOL_VOXELS && c.normal.to_array() == g.normal {
                        t.exact += 1;
                    } else {
                        t.within += 1;
                    }
                } else if err <= RQ_T_TOL_VOXELS
                    && c.level as u32 == g.level
                    && c.object == g_object
                    && near_tie(world, ray, &c, vs)
                {
                    t.ties += 1;
                } else {
                    t.failures.push(fail("hit differs"));
                }
            }
            _ => t.failures.push(fail("visibility differs")),
        }
    }
    t
}

#[test]
#[ignore = "needs a GPU"]
fn ray_query_backend_matches_cpu_within_tolerance() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless_with(TraceBackendChoice::RayQuery).expect("a GPU adapter");
    if ctx.trace_backends.lighting != TraceBackend::RayQuery {
        eprintln!(
            "skipped: {} offers no hardware ray queries",
            ctx.adapter_summary()
        );
        return;
    }
    let rays = random_rays(50_000, 7);
    let mut worlds = vec![
        ("random", random_world(0x5EED), Translucent::Off),
        ("open sky", open_sky_world(0x5EED), Translucent::Off),
    ];
    for mode in [Translucent::Stop, Translucent::Cross] {
        worlds.push(("water and glass", wet_world(0x5EED), mode));
    }
    worlds.push(("objects", object_world(0x5EED), Translucent::Off));
    let mut failures = 0;
    for (name, mut world, mode) in worlds {
        let origin_l0 = GpuWorld::render_origin(&world);
        for render_origin in [DVec3::ZERO, origin_l0] {
            let gpu = gpu_trace_rq(&ctx, &mut world, &rays, render_origin, mode);
            let t = compare_rq(&world, &rays, &gpu, mode);
            let matched = rays.len() - t.failures.len();
            eprintln!(
                "rq {name} ({mode:?}), render origin {render_origin}: {} rays, {} both miss, {} hits: {} exact, {} within {RQ_T_TOL_VOXELS} voxel, {} edge ties; {} crossed; {} differ ({:.4} % match), max t error {:.2e} voxels",
                rays.len(),
                t.both_miss,
                t.hits,
                t.exact,
                t.within,
                t.ties,
                t.crossed,
                t.failures.len(),
                100.0 * matched as f64 / rays.len() as f64,
                t.max_t_err_voxels
            );
            for f in t.failures.iter().take(5) {
                eprintln!("  {f}");
            }
            assert!(t.hits > rays.len() / 4, "world too sparse: {} hits", t.hits);
            assert!(
                matched as f64 >= RQ_MIN_MATCH * rays.len() as f64,
                "{} of {} rays differ beyond the tolerance",
                t.failures.len(),
                rays.len()
            );
            failures += t.failures.len();
        }
    }
    eprintln!("rq tolerance: {failures} rays differ in all");
}

/// [`random_world`] with three objects at random transforms: one cut out
/// of the level 0 voxels (mixed materials), a ball with uniform interior
/// bricks, and a striped slab; all turned and moved inside the level 0
/// window, overlapping world geometry.
fn object_world(seed: u64) -> World {
    let mut w = random_world(seed);
    let mut rng = Rng(seed ^ 0x0B1E);
    let cut = w
        .cut_to_object(&Edit::Sphere {
            // In loaded chunks (0, 0, 1) and (0, 1, 1).
            center: DVec3::new(2.0, 5.0, 6.0),
            radius: 1.3,
            material: 0,
        })
        .expect("cut")
        .expect("solid voxels to cut");
    let ball = w
        .add_object(
            &solid_sphere(1.1, 7),
            ObjectState::at(DVec3::ZERO, IVec3::ZERO),
        )
        .expect("ball");
    let slab = pack_dense(|v| {
        let c = v - IVec3::new(8, 26, 12);
        let inside = c.cmpge(IVec3::ZERO).all() && c.cmplt(IVec3::new(48, 11, 40)).all();
        if inside && (c.x / 3 + c.z / 5) % 4 != 3 {
            1 + ((c.x + c.y) % 9) as u8
        } else {
            0
        }
    });
    let slab = w
        .add_object(&slab, ObjectState::at(DVec3::ZERO, IVec3::new(-30, 40, 5)))
        .expect("slab");
    for id in [cut, ball, slab] {
        let o = w.objects.get_mut(id).expect("object");
        let axis = rng.unit();
        o.state.rotation = Quat::from_axis_angle(axis, rng.range(0.0, std::f32::consts::TAU));
        o.state.position = rng.vec3(Vec3::splat(1.0), Vec3::splat(7.0)).as_dvec3();
    }
    w
}

/// Rays aimed at the objects of `world` from random origins around them.
fn object_rays(world: &World, n: usize, seed: u64) -> Vec<(Ray, f32, u32)> {
    let mut rng = Rng(seed);
    let centres: Vec<Vec3> = world
        .objects
        .iter()
        .map(|(_, o)| o.state.position.as_vec3())
        .collect();
    (0..n)
        .map(|_| {
            let c = centres[rng.below(centres.len() as u32) as usize];
            let o = c + rng.unit() * rng.range(0.3, 9.0);
            let target = c + rng.vec3(Vec3::splat(-1.5), Vec3::splat(1.5));
            let t_max = [3.0, 30.0][rng.below(2) as usize];
            (Ray::new(o, target - o), t_max, u32::from(rng.below(4) == 0))
        })
        .collect()
}

#[test]
#[ignore = "needs a GPU"]
fn gpu_traces_objects_like_the_cpu() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    // A world with water and glass pools (the ball object is water:
    // translucent object voxels are always hits), stopping at and crossing
    // translucent world voxels.
    let modes = [
        (0x0B1, Translucent::Off),
        (0x0B2, Translucent::Off),
        (0x0B3, Translucent::Off),
        (0x0B3, Translucent::Stop),
        (0x0B3, Translucent::Cross),
    ];
    for (seed, mode) in modes {
        let mut world = object_world(seed);
        if seed == 0x0B3 {
            add_pools(&mut world, seed);
        }
        assert_eq!(world.objects.len(), 3);
        let mut rays = object_rays(&world, 40_000, seed + 5);
        rays.extend(random_rays(10_000, seed + 6));
        let origin_l0 = GpuWorld::render_origin(&world);
        for render_origin in [DVec3::ZERO, origin_l0] {
            let gpu = gpu_trace_mode(&ctx, &mut world, &rays, render_origin, mode);
            let t = compare_mode(&world, &rays, &gpu, mode);
            eprintln!(
                "objects world {seed:#x} ({mode:?}), render origin {render_origin}: {} rays, {} hits ({} on objects), {} misses, {} exact, {} edge ties, {} failures, max t error {:.2e} voxels",
                rays.len(),
                t.hits,
                t.object_hits,
                t.misses,
                t.exact,
                t.ties,
                t.failures.len(),
                t.max_t_err_voxels,
            );
            for (i, _) in world.objects.iter().enumerate() {
                let n = gpu
                    .iter()
                    .filter(|h| h.hit != 0 && h.object == i as u32)
                    .count();
                assert!(n > rays.len() / 200, "object {i}: only {n} GPU hits");
            }
            assert!(
                t.failures.is_empty(),
                "{} mismatches, first ones:\n{}",
                t.failures.len(),
                t.failures
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            assert!(
                t.ties * 1000 <= rays.len(),
                "too many edge ties: {}",
                t.ties
            );
        }
    }
}

/// [`random_world`] with `n` masonry bricks (8x4x4 voxels, striped
/// materials) turned and scattered through a 10 m cube, overlapping each
/// other and the world: many cells of the object grid.
fn brick_pile_world(seed: u64, n: usize) -> World {
    let mut w = random_world(seed);
    let mut rng = Rng(seed ^ 0xB21C);
    let brick = pack_dense(|v| {
        let c = v - IVec3::new(28, 30, 30);
        let inside = c.cmpge(IVec3::ZERO).all() && c.cmplt(IVec3::new(8, 4, 4)).all();
        if inside {
            1 + ((c.x + c.z) % 9) as u8
        } else {
            0
        }
    });
    for _ in 0..n {
        let id = w
            .add_object(&brick, ObjectState::at(DVec3::ZERO, IVec3::ZERO))
            .expect("brick");
        let o = w.objects.get_mut(id).expect("object");
        o.state.rotation = Quat::from_axis_angle(rng.unit(), rng.range(0.0, std::f32::consts::TAU));
        o.state.position = rng.vec3(Vec3::splat(-1.0), Vec3::splat(9.0)).as_dvec3();
    }
    w
}

#[test]
#[ignore = "needs a GPU"]
fn gpu_traces_a_brick_pile_like_the_cpu() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    // Below the traced cap, so GPU indices are id order.
    let n = MAX_GPU_OBJECTS.min(1000);
    let mut world = brick_pile_world(0x0B4, n);
    let mut rays = object_rays(&world, 40_000, 0x0B9);
    rays.extend(random_rays(10_000, 0x0BA));
    let origin_l0 = GpuWorld::render_origin(&world);
    for render_origin in [DVec3::ZERO, origin_l0] {
        let gpu = gpu_trace_mode(&ctx, &mut world, &rays, render_origin, Translucent::Off);
        let t = compare_mode(&world, &rays, &gpu, Translucent::Off);
        eprintln!(
            "brick pile of {n}, render origin {render_origin}: {} rays, {} hits ({} on objects), {} exact, {} edge ties, {} failures",
            rays.len(),
            t.hits,
            t.object_hits,
            t.exact,
            t.ties,
            t.failures.len(),
        );
        assert!(
            t.object_hits > rays.len() / 10,
            "{} object hits",
            t.object_hits
        );
        assert!(
            t.failures.is_empty(),
            "{} mismatches, first ones:\n{}",
            t.failures.len(),
            t.failures
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(
            t.ties * 1000 <= rays.len(),
            "too many edge ties: {}",
            t.ties
        );
    }
}

#[test]
#[ignore = "needs a GPU"]
fn offscreen_frame_renders_sky_and_ground() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut world = random_world(1);
    let mut renderer =
        Renderer::new_offscreen(ctx, &mut world, ShaderLoader::default(), UVec2::new(96, 64))
            .expect("renderer");
    let camera = Camera::new(DVec3::new(4.0, 6.0, 20.0), 0.0, -0.3);
    let settings = RenderSettings::default();
    for _ in 0..3 {
        renderer.render_frame(
            &mut world,
            &camera,
            &settings,
            lithium_render::RenderTarget::Offscreen,
        );
    }
    let dir = std::env::temp_dir().join(format!("lithium-render-test-{}.png", std::process::id()));
    renderer.read_back_png(&dir).expect("png");
    let img = image::open(&dir).expect("read png").to_rgba8();
    std::fs::remove_file(&dir).ok();
    let top = img.get_pixel(48, 1);
    assert!(top[2] > top[0], "sky should be blue, got {top:?}");
    let lit = img
        .pixels()
        .filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 30)
        .count();
    assert!(lit > img.pixels().len() / 2, "image mostly black");
}

#[test]
#[ignore = "needs a GPU"]
fn restarted_traces_are_bit_identical() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    // Every chunk loaded: the beam pre-pass never lets a ray skip past an
    // unloaded chunk (it counts as solid), so restarts never jump over
    // the fallback to a coarser level.
    let mut world = random_world_with(0xBEA4, false);
    let rays = random_rays(50_000, 11);
    let origin = GpuWorld::render_origin(&world);
    let none = vec![0.0; rays.len()];
    let full = gpu_trace_with(&ctx, &mut world, &rays, origin, Some(&none));
    // A conservative skip: just short of the hit (or of t_max for misses),
    // with the same margin the primary pass applies to the beam distance.
    let skips: Vec<f32> = rays
        .iter()
        .zip(&full)
        .map(|((_, t_max, _), h)| {
            let s = if h.hit != 0 { h.t } else { *t_max };
            (s * (1.0 - 1e-4) - 2e-3).max(0.0)
        })
        .collect();
    let skipped = gpu_trace_with(&ctx, &mut world, &rays, origin, Some(&skips));
    let mut differ = Vec::new();
    let mut saved = 0i64;
    for (i, (a, b)) in full.iter().zip(&skipped).enumerate() {
        saved += a.iterations as i64 - b.iterations as i64;
        let same = a.hit == b.hit
            && (a.hit == 0
                || (a.t.to_bits() == b.t.to_bits()
                    && a.voxel == b.voxel
                    && a.normal == b.normal
                    && a.material == b.material
                    && a.level == b.level));
        if !same {
            differ.push(format!(
                "ray {i} {:?} skip {}: full {a:?} restarted {b:?}",
                rays[i], skips[i]
            ));
        }
    }
    eprintln!(
        "restart: {} rays, {} hits, {} differ, iterations saved {saved}",
        rays.len(),
        full.iter().filter(|h| h.hit != 0).count(),
        differ.len()
    );
    assert!(saved > 0, "restarts should save iterations");
    assert!(
        differ.is_empty(),
        "first differences:\n{}",
        differ[..differ.len().min(10)].join("\n")
    );
    // The restart pipeline without a skip agrees with the CPU like the
    // default (accumulating) one.
    let t = compare(&world, &rays, &full);
    assert!(
        t.failures.is_empty(),
        "restart pipeline vs CPU: {:?}",
        &t.failures[..t.failures.len().min(5)]
    );
}

#[test]
#[ignore = "needs a GPU"]
fn beam_prepass_keeps_frames_identical() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut world = random_world(3);
    let mut renderer = Renderer::new_offscreen(
        ctx,
        &mut world,
        ShaderLoader::default(),
        UVec2::new(160, 96),
    )
    .expect("renderer");
    let mut iterations = Vec::new();
    for (camera, label) in [
        (
            Camera::new(DVec3::new(4.0, 6.0, 20.0), 0.0, -0.3),
            "outside",
        ),
        (Camera::new(DVec3::new(3.0, 3.0, 3.0), 0.8, -0.2), "inside"),
        (
            Camera::new(DVec3::new(-6.0, 22.0, -6.0), 3.9, -0.7),
            "above",
        ),
    ] {
        let mut runs = Vec::new();
        for beam in [true, false] {
            let settings = RenderSettings {
                beam,
                ..Default::default()
            };
            renderer.restart();
            renderer.keep_iterations(true);
            for _ in 0..3 {
                renderer.render_frame(
                    &mut world,
                    &camera,
                    &settings,
                    lithium_render::RenderTarget::Offscreen,
                );
            }
            renderer.wait_idle();
            let (depth, normal) = renderer.read_gbuffer().expect("g-buffer");
            let rgba = renderer.read_back_rgba().expect("image");
            let it: u64 = renderer
                .read_iterations()
                .expect("iterations")
                .iter()
                .map(|&x| x as u64)
                .sum();
            runs.push((depth, normal, rgba, it));
        }
        let (on, off) = (&runs[0], &runs[1]);
        assert!(
            on.0 == off.0,
            "{label}: depth differs with the beam pre-pass"
        );
        assert!(on.1 == off.1, "{label}: normal/material/level differ");
        assert!(on.2 == off.2, "{label}: final image differs");
        iterations.push((label, on.3, off.3));
    }
    eprintln!("primary iterations (beam on, off): {iterations:?}");
    assert!(
        iterations.iter().map(|x| x.1).sum::<u64>() < iterations.iter().map(|x| x.2).sum::<u64>(),
        "the pre-pass should save iterations"
    );
}

/// Whether two GPU hits are the same, bit for bit (iterations aside).
fn same_bits(a: &TestHit, b: &TestHit) -> bool {
    a.hit == b.hit
        && (a.hit == 0
            || (a.t.to_bits() == b.t.to_bits()
                && a.voxel == b.voxel
                && a.normal == b.normal
                && a.material == b.material
                && a.level == b.level
                && a.object == b.object))
}

#[test]
#[ignore = "needs a GPU"]
fn exact_skips_keep_traces_bit_identical() {
    // The tight brick boxes (and the chunk distance jumps) change which
    // cells are read, never the cells, t values or hits of the walk. Both
    // the accumulating DDA (lighting) and the restart form (primary,
    // TRACE_RESTART) are compared with the plain walk.
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut rays = random_rays(50_000, 13);
    for (name, mut world) in [
        ("random", random_world(0x5EED)),
        ("open sky", open_sky_world(0x5EEE)),
        ("objects", object_world(0x0B3)),
        ("sparse", sparse_world()),
    ] {
        if name == "objects" {
            rays.extend(object_rays(&world, 20_000, 17));
        }
        if name == "sparse" {
            // Origins anywhere in the level 0 window, long rays.
            let mut rng = Rng(0x5A26);
            rays = (0..50_000)
                .map(|_| {
                    let o = rng.vec3(Vec3::new(-30.0, -7.0, -30.0), Vec3::new(30.0, 15.0, 30.0));
                    let t_max = [30.0, 400.0][rng.below(2) as usize];
                    (Ray::new(o, rng.unit()), t_max, u32::from(rng.below(5) == 0))
                })
                .collect();
        }
        let origin = GpuWorld::render_origin(&world);
        let it = |h: &[TestHit]| h.iter().map(|h| h.iterations as u64).sum::<u64>();
        for restart in [false, true] {
            let zero = vec![0.0; rays.len()];
            let skip = restart.then_some(zero.as_slice());
            let plain = gpu_trace_opts(&ctx, &mut world, &rays, origin, skip, &[]);
            let mut counts = vec![it(&plain)];
            for (label, constants) in [
                ("boxes", &[("TRACE_BOXES", 1.0)][..]),
                ("jumps", &[("TRACE_JUMPS", 1.0)][..]),
                ("both", ALL_SKIPS),
            ] {
                let fast = gpu_trace_opts(&ctx, &mut world, &rays, origin, skip, constants);
                let differ: Vec<String> = (0..rays.len())
                    .filter(|&i| !same_bits(&fast[i], &plain[i]))
                    .take(10)
                    .map(|i| {
                        format!(
                            "ray {i} {:?}: {label} {:?} plain {:?}",
                            rays[i], fast[i], plain[i]
                        )
                    })
                    .collect();
                assert!(
                    differ.is_empty(),
                    "{name}, restart {restart}, first differences:\n{}",
                    differ.join("\n")
                );
                counts.push(it(&fast));
            }
            eprintln!(
                "{name} world, restart {restart}: {} rays, iterations plain / boxes / jumps / both {counts:?}",
                rays.len()
            );
            assert!(counts[3] < counts[0], "the skips should save iterations");
        }
    }
}

/// Two levels of 16x6x16 chunk windows with a hilly floor, floating blobs
/// and a few unloaded chunks: wide empty regions, so the chunk walk jumps
/// over cubes of several chunks (Chebyshev jumps).
fn sparse_world() -> World {
    let l = |d| LevelConfig {
        dims: UVec3::new(16, 6, 16),
        max_trace_distance: d,
    };
    let mut cfg = WorldConfig::from_levels(vec![l(20.0), l(f32::INFINITY)]);
    cfg.brick_pool_capacity = 200_000;
    cfg.chunk_pool_capacity = 8192;
    let mut w = lithium_core::testutil::world(cfg);
    let mut d = Default::default();
    w.recenter_level(0, IVec3::new(0, 1, 0), &mut d).unwrap();
    w.recenter_level(1, IVec3::new(0, 1, 0), &mut d).unwrap();
    let mut rng = Rng(0x5A25);
    for li in 0..2 {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            let slot = w.levels[li].slot_of(c);
            w.levels[li].table[slot] = lithium_core::ChunkRef::EMPTY;
        }
        let vs = voxel_size_m(li as u8);
        let (o, e) = (w.levels[li].window_min_m(), w.levels[li].window_max_m());
        let ball = |w: &mut World, c: Vec3, r: f32, material: u8| {
            let lo = ((c - r) / vs).floor().as_ivec3();
            let hi = ((c + r) / vs).floor().as_ivec3();
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        let v = IVec3::new(x, y, z);
                        if ((v.as_vec3() + 0.5) * vs).distance(c) < r
                            && w.levels[li].contains(v >> 6)
                        {
                            w.set_voxel(li, v, material).unwrap();
                        }
                    }
                }
            }
        };
        for _ in 0..60 {
            let c = Vec3::new(
                rng.range(o.x, e.x),
                rng.range(-6.0, -3.0),
                rng.range(o.z, e.z),
            );
            let r = rng.range(1.0, 4.0);
            ball(&mut w, c, r, 2);
        }
        for _ in 0..12 {
            let c = rng.vec3(o, e);
            let r = rng.range(0.5, 2.0);
            ball(&mut w, c, r, 5);
        }
    }
    for c in [IVec3::new(-3, 0, 2), IVec3::new(4, 2, -5)] {
        w.evict_chunk(0, c);
    }
    w
}
