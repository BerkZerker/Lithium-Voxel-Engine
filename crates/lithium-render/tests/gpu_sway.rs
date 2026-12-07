//! GPU-vs-CPU agreement with swaying foliage: after the sway passes rewrite
//! the mirror (`sway_field.wgsl`, `sway_rewrite.wgsl`), the
//! same rays traced on the GPU by the plain walk and by
//! `World::trace_skipping` with `TraceSkips::sway` hit the same voxel,
//! level, normal and material with `t` within 1e-3 voxel, at two render
//! origins, in the walk with the tight brick boxes (lighting) and with the
//! Chebyshev jumps and the restart form (primary), and again after the wind
//! moved on (only the changed bricks are rewritten) and after it stopped
//! (every brick back at rest). The CPU raycast reads the fresh field, so
//! those frames forget the hold; the pool tests compare the rewrite with
//! `World::swayed_voxel_with` over the GPU's own (held) field, and that
//! field with the CPU's `hold_amplitudes` frame by frame, and after a brick
//! across a chunk border was emptied (its neighbours' rows and classes go
//! stale unless the bricks bordering a changed chunk are reset). The meadow
//! has 20-voxel blades beside empty bricks, so the pool tests also compare
//! the receiving bricks: every empty brick of a pool chunk shows exactly
//! the swayed voxels, through a GPU-only slot linked into its chunk while
//! it holds any. The slots the check passes over hold a brick at rest's
//! state. Needs a GPU: `cargo test --release -p lithium-render --
//! --ignored`.

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_core::coords::voxel_size_m;
use lithium_core::destruct::material::MaterialPhysics;
use lithium_core::raycast::TraceSkips;
use lithium_core::sway::{SwayColumn, SwayParams, SwaySettings, hold_amplitudes};
use lithium_core::wind::{EmitterKind, WindCycle, WindEmitter, WindField, WindSettings};
use lithium_core::{ChunkRef, GpuMaterial, LevelConfig, Ray, World, WorldConfig};
use lithium_core::{
    materials::{FLAG_FLUTTER, FLAG_FLUTTER_B, FLAG_FOLIAGE, FLAG_TREE},
    testutil::mat::{GRASS, GRASS_BLADE, STONE},
};
use lithium_render::passes::sway::SwayPass;
use lithium_render::passes::{OBJECT_CONSTANT, build_compute_entry};
use lithium_render::wgpu;
use lithium_render::{GpuContext, GpuWorld, ShaderLoader};

/// Rust twin of `TestRay` in `trace_test.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct TestRay {
    origin: [f32; 3],
    t_max: f32,
    dir: [f32; 3],
    min_level: u32,
    t_skip: f32,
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

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn f32(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % n as u64) as u32
    }
    fn vec3(&mut self, lo: Vec3, hi: Vec3) -> Vec3 {
        lo + (hi - lo) * Vec3::new(self.f32(), self.f32(), self.f32())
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

/// Two levels: a meadow sloping across chunk rows and columns with blades
/// on most columns, rocks, two trees of test materials flagged `tree`,
/// and the level 1 downsampling; a few level 0 chunks unloaded.
fn meadow() -> World {
    meadow_in(4)
}

/// [`meadow`] with a level 0 window `side` chunks wide.
fn meadow_in(side: u32) -> World {
    let l0 = LevelConfig {
        dims: UVec3::splat(side),
        max_trace_distance: 2.5,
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
    for level in &mut w.levels[..2] {
        for c in level.window_coords().collect::<Vec<_>>() {
            let slot = level.slot_of(c);
            level.table[slot] = ChunkRef::EMPTY;
        }
    }
    let phys = MaterialPhysics::default();
    let trunk = w
        .materials
        .register(
            "test_trunk",
            GpuMaterial::diffuse_srgb([0.3, 0.2, 0.1]).with_flags(FLAG_TREE),
            phys,
        )
        .unwrap();
    let leaf = w
        .materials
        .register(
            "test_leaf",
            GpuMaterial::diffuse_srgb([0.2, 0.5, 0.2])
                .with_flags(FLAG_TREE | FLAG_FOLIAGE | FLAG_FLUTTER),
            phys,
        )
        .unwrap();
    // Leaves of both flutter phases.
    let leaf_b = w
        .materials
        .register(
            "test_leaf_b",
            GpuMaterial::diffuse_srgb([0.3, 0.6, 0.2])
                .with_flags(FLAG_TREE | FLAG_FOLIAGE | FLAG_FLUTTER | FLAG_FLUTTER_B),
            phys,
        )
        .unwrap();
    let mut rng = Rng(0x5A11);
    let ground = |x: i32, z: i32| 52 + (x - 24) / 4 + (z - 24) / 7;
    for z in 24..120 {
        for x in 24..120 {
            let g = ground(x, z);
            for y in g - 5..g {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
            w.set_voxel(0, IVec3::new(x, g, z), GRASS).unwrap();
            // 20-voxel blades on the edge columns of every third brick
            // column: they rise into bricks whose neighbours are empty.
            let edge = matches!(x % 8, 0 | 7) || matches!(z % 8, 0 | 7);
            if (x / 8) % 3 == 1 && (z / 8) % 3 == 1 && edge {
                for k in 1..=20 {
                    w.set_voxel(0, IVec3::new(x, g + k, z), GRASS_BLADE)
                        .unwrap();
                }
            } else if rng.below(10) < 7 {
                let h = 3 + rng.below(11) as i32;
                let lean = IVec3::new(rng.below(5) as i32 - 2, 0, rng.below(5) as i32 - 2);
                for k in 0..h {
                    let f = (k * k) as f32 / ((h - 1) * (h - 1)).max(1) as f32;
                    let v = IVec3::new(x, g + 1 + k, z) + (lean.as_vec3() * f).round().as_ivec3();
                    if w.get_voxel(0, v) == 0 {
                        w.set_voxel(0, v, GRASS_BLADE).unwrap();
                    }
                }
            }
            if rng.below(200) == 0 {
                w.set_voxel(0, IVec3::new(x, g + 1, z), STONE).unwrap();
            }
        }
    }
    for (tx, tz) in [(64, 62), (100, 40)] {
        let g = ground(tx, tz);
        for k in 1..30 {
            for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                w.set_voxel(0, IVec3::new(tx + dx, g + k, tz + dz), trunk)
                    .unwrap();
            }
        }
        let c = IVec3::new(tx, g + 32, tz);
        for z in -11..=11 {
            for y in -8..=8 {
                for x in -11..=11 {
                    let o = IVec3::new(x, y, z);
                    if o.length_squared() <= 110 && rng.below(3) != 0 {
                        // Leaf-sized patches of one phase or the other.
                        let b = (((c + o) >> 2i32).element_sum() & 1) != 0;
                        w.set_voxel(0, c + o, if b { leaf_b } else { leaf })
                            .unwrap();
                    }
                }
            }
        }
    }
    w.downsample_region(0, IVec3::splat(-1), IVec3::splat(2))
        .unwrap();
    for c in [IVec3::new(2, 0, 0), IVec3::new(-1, 1, 1)] {
        w.evict_chunk(0, c);
    }
    w
}

/// The tests' sway at `time_s`: a gusty wind with its slow cycle on, a
/// blast fading out over the meadow's east and a vortex at full strength in
/// its west (the gust tool's local wind in the field).
fn params(time_s: f64) -> SwayParams {
    let mut wind = WindField::new(WindSettings {
        seed: 5,
        direction_deg: 20.0,
        gust: 6.0,
        turbulence: 2.0,
        cycle: WindCycle {
            period_s: 20.0,
            strength: 0.45,
            veer_deg: 15.0,
            ..WindCycle::default()
        },
        ..Default::default()
    });
    let emitter = |id, kind, x, z| WindEmitter {
        id,
        kind,
        centre: DVec3::new(x, 2.0, z),
        radius: 5.0,
        strength: 6.0,
        start_step: 0,
        attack: 100,
        hold: 2000,
        release: 400,
    };
    wind.emitters = vec![
        emitter(1, EmitterKind::Blast, 6.0, 6.0),
        emitter(2, EmitterKind::Vortex, -6.0, 4.0),
    ];
    wind.emitters[1].hold = 4000;
    let p = SwayParams::new(&wind, &SwaySettings::default(), time_s);
    assert_eq!(p.emitter_count, 2, "both emitters bend the meadow");
    p
}

fn rays(n: usize, seed: u64) -> Vec<(Ray, f32, u32)> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|i| {
            let o = rng.vec3(Vec3::new(0.0, 3.0, 0.0), Vec3::new(8.5, 7.0, 8.5));
            let mut d = rng.unit();
            if i % 3 != 0 {
                d.y = -d.y.abs() * 0.6;
            }
            let t_max = [4.0, 30.0, 100.0][i % 3];
            (Ray::new(o, d), t_max, (i % 5 == 4) as u32)
        })
        .collect()
}

/// The world on the GPU with the sway passes, at one render origin.
struct Gpu {
    gw: GpuWorld,
    sway: SwayPass,
    dims: [UVec3; 2],
    /// Built for the second brick binding once the slots pass it.
    loader: ShaderLoader,
}

impl Gpu {
    fn new(ctx: &GpuContext, world: &mut World, render_origin: DVec3) -> Self {
        let mut gw = GpuWorld::new(&ctx.device, &ctx.limits, world).expect("GPU world fits");
        gw.upload_all(&ctx.queue, world);
        gw.update_objects(&ctx.queue, world, render_origin, render_origin);
        gw.update_levels(&ctx.queue, world, render_origin, |_, d| d);
        assert!(gw.has_sway());
        let loader = ShaderLoader::default();
        let sway = SwayPass::new(&ctx.device, &loader, &gw).expect("sway pass");
        let dims = [world.levels[0].dims, world.levels[1].dims];
        Self {
            gw,
            sway,
            dims,
            loader,
        }
    }

    /// Run the sway passes for `p` (off: back to rest).
    fn sway(&mut self, ctx: &GpuContext, p: &SwayParams) {
        self.gw.set_sway(&ctx.queue, p);
        self.sway
            .prepare(&ctx.queue, &self.gw, self.dims, p.is_on());
        let mut encoder = ctx.device.create_command_encoder(&Default::default());
        self.sway
            .record(&mut encoder, &self.gw, self.dims, p.is_on(), None);
        ctx.queue.submit([encoder.finish()]);
        self.gw.sway_packed();
    }
}

/// Trace `rays` on the GPU through `trace_test.wgsl` with `constants`.
fn gpu_trace(
    ctx: &GpuContext,
    gpu: &Gpu,
    rays: &[(Ray, f32, u32)],
    render_origin: DVec3,
    constants: &[(&str, f64)],
) -> Vec<TestHit> {
    let device = &ctx.device;
    let gw = &gpu.gw;
    let loader = &gpu.loader;
    let input: Vec<TestRay> = rays
        .iter()
        .map(|(r, t_max, min_level)| TestRay {
            origin: (r.origin.as_dvec3() - render_origin).as_vec3().to_array(),
            t_max: *t_max,
            dir: r.dir.to_array(),
            min_level: *min_level,
            t_skip: 0.0,
            flags: 0,
            _pad: [0; 2],
        })
        .collect();
    let storage = |label, size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    use wgpu::BufferUsages as U;
    let ray_buf = storage(
        "rays",
        size_of_val(input.as_slice()) as u64,
        U::STORAGE | U::COPY_DST,
    );
    ctx.queue
        .write_buffer(&ray_buf, 0, bytemuck::cast_slice(&input));
    let bytes = (input.len() * size_of::<TestHit>()) as u64;
    let hit_buf = storage("hits", bytes, U::STORAGE | U::COPY_SRC);
    let read_buf = storage("read", bytes, U::MAP_READ | U::COPY_DST);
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
        label: Some("io"),
        entries: &[entry(0, true), entry(1, false)],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("io"),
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
    let pipeline = build_compute_entry(
        device,
        loader,
        "trace_test.wgsl",
        "main",
        &[Some(gw.layout()), Some(&layout)],
        constants,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, gw.bind_group(), &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups((input.len() as u32).div_ceil(64), 1, 1);
    }
    encoder.copy_buffer_to_buffer(&hit_buf, 0, &read_buf, 0, bytes);
    ctx.queue.submit([encoder.finish()]);
    read_buf.map_async(wgpu::MapMode::Read, .., |r| r.expect("map"));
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

/// Whether the hit's entry point lies within float noise of a voxel edge.
fn near_tie(ray: &Ray, t: f32, vs: f32) -> bool {
    let p = ray.at(t) / vs;
    let frac = (p - p.round()).abs();
    let near = frac.cmplt(Vec3::splat(1e-3)).bitmask().count_ones();
    near >= 2 || (t == 0.0 && near >= 1)
}

/// Compare the GPU hits with the CPU's under `p` (None: no sway);
/// returns (hits, swayed hits).
fn compare(
    world: &World,
    rays: &[(Ray, f32, u32)],
    gpu: &[TestHit],
    p: Option<&SwayParams>,
    what: &str,
) -> (usize, usize) {
    let skips = TraceSkips {
        sway: p,
        ..TraceSkips::DEFAULT
    };
    let (mut hits, mut swayed, mut ties) = (0, 0, 0);
    let mut failures = Vec::new();
    for (i, ((ray, t_max, l), g)) in rays.iter().zip(gpu).enumerate() {
        let c = world
            .trace_skipping(*ray, 0.0, *t_max, *l as usize, skips)
            .hit;
        match (c, g.hit != 0) {
            (None, false) => {}
            (Some(c), true) => {
                hits += 1;
                swayed += (world.get_voxel(c.level as usize, c.voxel) != c.material) as usize;
                let vs = voxel_size_m(c.level);
                let grazing = ray.dir.dot(c.normal.as_vec3()).abs().clamp(0.1, 1.0);
                let t_err = (c.t - g.t).abs() / vs * grazing;
                let same = c.voxel.to_array() == g.voxel
                    && c.level as u32 == g.level
                    && c.normal.to_array() == g.normal
                    && c.material as u32 == g.material;
                if same && t_err <= 1e-3 {
                } else if t_err <= 1e-3 && c.level as u32 == g.level && near_tie(ray, c.t, vs) {
                    ties += 1;
                } else {
                    failures.push(format!("ray {i} {ray:?}: cpu {c:?} gpu {g:?}"));
                }
            }
            (c, _) => failures.push(format!("ray {i} {ray:?}: cpu {c:?} gpu {g:?}")),
        }
    }
    eprintln!(
        "{what}: {} rays, {hits} hits, {swayed} swayed, {ties} ties, {} failures",
        rays.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{what}: {} failures, first:\n{}",
        failures.len(),
        failures[..failures.len().min(10)].join("\n")
    );
    assert!(ties <= rays.len() / 1000, "{ties} ties");
    (hits, swayed)
}

#[test]
#[ignore = "needs a GPU"]
fn gpu_trace_matches_cpu_raycast_with_sway() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut world = meadow();
    let rays = rays(50_000, 3);
    let origin_l0 = GpuWorld::render_origin(&world);
    let configs: [&[(&str, f64)]; 2] = [
        &[("TRACE_BOXES", 1.0), OBJECT_CONSTANT],
        &[
            ("TRACE_JUMPS", 1.0),
            ("TRACE_RESTART", 1.0),
            OBJECT_CONSTANT,
        ],
    ];
    for render_origin in [DVec3::ZERO, origin_l0] {
        let mut gpu = Gpu::new(&ctx, &mut world, render_origin);
        for (step, time) in [(0, Some(17.5)), (1, Some(18.25)), (2, None)] {
            let p = time.map(params);
            // The CPU raycast reads the fresh field.
            gpu.sway.forget_hold();
            gpu.sway(&ctx, &p.unwrap_or(SwayParams::OFF));
            for constants in configs {
                let g = gpu_trace(&ctx, &gpu, &rays, render_origin, constants);
                let what = format!("origin {render_origin} step {step} {constants:?}");
                let (_, swayed) = compare(&world, &rays, &g, p.as_ref(), &what);
                if p.is_some() {
                    assert!(swayed > 500, "{what}: only {swayed} swayed hits");
                } else {
                    assert_eq!(swayed, 0);
                }
            }
        }
    }
}

/// The bytes of GPU buffer `buf`.
fn read_buffer(ctx: &GpuContext, buf: &wgpu::Buffer) -> Vec<u8> {
    let device = &ctx.device;
    let size = buf.size();
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut e = device.create_command_encoder(&Default::default());
    e.copy_buffer_to_buffer(buf, 0, &read, 0, size);
    ctx.queue.submit([e.finish()]);
    read.map_async(wgpu::MapMode::Read, .., |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    read.slice(..).get_mapped_range().expect("mapped").to_vec()
}

/// The slots the check marks live (`SwayBuffers::live`), after asserting
/// that every other slot holds a brick at rest's state (key `SWAY_NONE`,
/// signature and flutter zero): the slots the check passes over would store
/// just that.
fn live_slots(ctx: &GpuContext, gpu: &Gpu) -> usize {
    let s = &gpu.gw.sway;
    let live = read_buffer(ctx, &s.live);
    let key: Vec<u32> = bytemuck::cast_slice(&read_buffer(ctx, &s.key)).to_vec();
    let sig: Vec<[u32; 4]> = bytemuck::cast_slice(&read_buffer(ctx, &s.sig)).to_vec();
    let flutter: Vec<i32> = bytemuck::cast_slice(&read_buffer(ctx, &s.flutter_sig)).to_vec();
    let slots = gpu.gw.sway_slots() as usize;
    let mut n = 0;
    for slot in 0..slots {
        if live[slot] != 0 {
            n += 1;
            continue;
        }
        assert_eq!(
            (key[slot], sig[slot], flutter[slot]),
            (u32::MAX, [0; 4], 0),
            "slot {slot} passed over away from rest"
        );
    }
    n
}

/// The GPU's sway field of levels 0 and 1 as last computed, by absolute
/// brick column (`sway_field.wgsl` `field_out`).
struct Field {
    entries: Vec<[u32; 2]>,
    /// Per entry its `column_state` (the flutter + 1 in bits 0-1).
    states: Vec<u32>,
    /// Per level: first entry, width in columns, origin in brick columns,
    /// size in brick columns.
    levels: [(usize, i32, IVec3, IVec3); 2],
}

impl Field {
    fn read(ctx: &GpuContext, gpu: &Gpu, world: &World) -> Self {
        let entries = bytemuck::cast_slice(&read_buffer(ctx, &gpu.gw.sway.field)).to_vec();
        let states = bytemuck::cast_slice(&read_buffer(ctx, &gpu.gw.sway.column_state)).to_vec();
        let d = gpu.dims.map(|d| d.as_ivec3() * 8);
        let first = [0, (d[0].x * d[0].z) as usize];
        let levels =
            std::array::from_fn(|li| (first[li], d[li].x, world.levels[li].origin * 8, d[li]));
        Self {
            entries,
            states,
            levels,
        }
    }

    /// The field of level `li`'s absolute brick column `(bx, bz)` if in
    /// the window: ground, amplitudes and leaf flutter as the GPU holds
    /// them.
    fn column(&self, li: usize, bx: i32, bz: i32) -> Option<SwayColumn> {
        let (first, w, o, d) = self.levels[li];
        let (x, z) = (bx - o.x, bz - o.z);
        if x < 0 || z < 0 || x >= d.x || z >= d.z {
            return None;
        }
        let i = first + (z * w + x) as usize;
        let [g, amps] = self.entries[i];
        Some(SwayColumn {
            amps,
            // Level-local on the GPU.
            ground: g as i32 + o.y * 8,
            flutter: (self.states[i] & 3) as i32 - 1,
        })
    }
}

/// The CPU's twin of the GPU's held field: last frame's amplitudes and
/// leaf flutter per level and absolute brick column of its windows.
#[derive(Default)]
struct Held {
    columns: std::collections::BTreeMap<(usize, i32, i32), (u32, i32)>,
}

impl Held {
    /// This frame's held amplitudes and flutter from the fresh field of
    /// `world` under `p` (none held after a frame without sway); returns
    /// how many columns differ from the fresh field.
    fn step(&mut self, world: &World, dims: [UVec3; 2], p: &SwayParams) -> u32 {
        let mut next = std::collections::BTreeMap::new();
        let mut held = 0;
        for (li, dims) in dims.iter().enumerate() {
            let o = world.levels[li].origin * 8;
            let d = dims.as_ivec3() * 8;
            for bz in o.z..o.z + d.z {
                for bx in o.x..o.x + d.x {
                    let amps = world.sway_column(li, p, bx, bz).amps;
                    let flutter = if li == 0 && p.is_on() {
                        p.flutter(bx, bz)
                    } else {
                        0
                    };
                    let a = match self.columns.get(&(li, bx, bz)) {
                        Some(&prev) if p.is_on() => (hold_amplitudes(prev.0, amps), flutter),
                        _ => (amps, flutter),
                    };
                    held += (a != (amps, flutter)) as u32;
                    if p.is_on() {
                        next.insert((li, bx, bz), a);
                    }
                }
            }
        }
        self.columns = next;
        held
    }

    /// Columns where `field` differs from the held amplitudes or flutter,
    /// and (with `ground`) from the CPU's ground.
    fn diffs(&self, world: &World, field: &Field, p: &SwayParams, ground: bool) -> u32 {
        let mut n = 0;
        for (&(li, bx, bz), &(a, f)) in &self.columns {
            let c = field.column(li, bx, bz).expect("in the window");
            n += (c.amps != a) as u32 + (c.flutter != f) as u32;
            if ground {
                n += (c.ground != world.sway_column(li, p, bx, bz).ground) as u32;
            }
        }
        n
    }
}

/// Whether a horizontal neighbour of level `li`'s brick `b` (absolute
/// brick coordinates) can hold a sway voxel: a pool brick, or a uniform
/// brick of a sway class.
fn sway_source_beside(world: &World, li: usize, b: IVec3) -> bool {
    (-1..=1).any(|dz| {
        (-1..=1).any(|dx| {
            let n = b + IVec3::new(dx, 0, dz);
            let q = n & 7;
            let r = world.brick_ref(li, n >> 3i32, (q.x + q.y * 8 + q.z * 64) as usize);
            match r.kind() {
                lithium_core::BrickRefKind::Pool(_) => true,
                lithium_core::BrickRefKind::Uniform(m) => world.sway_class(m).is_some(),
                lithium_core::BrickRefKind::Empty => false,
            }
        })
    })
}

/// What the pool comparison found ([`pool_diffs`]).
struct PoolDiffs {
    /// Voxels (and links, occupancy bits, boxes) where the GPU differs.
    diff: u32,
    /// Voxels the sway moved.
    moved: u32,
    /// Voxels shown in receiving bricks (empty on the CPU).
    received: u32,
}

/// Where the GPU pool differs from `World::swayed_voxel_with` over the
/// GPU's own field under `p` in every pool and empty brick of the pool
/// chunks of both levels: a pool brick's content, and an empty brick's
/// through its receiving brick, linked into the GPU's chunk (the reference
/// to a slot past the pool, the occupancy bit, inside the chunk's brick
/// box) exactly when it shows a voxel.
fn pool_diffs(ctx: &GpuContext, gpu: &Gpu, world: &World, p: &SwayParams) -> PoolDiffs {
    let bytes = read_buffer(ctx, &gpu.gw.bricks);
    let chunk_bytes = read_buffer(ctx, &gpu.gw.chunks);
    let boxes: Vec<u32> = bytemuck::cast_slice(&read_buffer(ctx, &gpu.gw.chunk_boxes)).to_vec();
    let field = Field::read(ctx, gpu, world);
    let brick = |pi: u32| -> lithium_core::Brick {
        let n = size_of::<lithium_core::Brick>();
        bytemuck::pod_read_unaligned(&bytes[pi as usize * n..(pi as usize + 1) * n])
    };
    let gpu_chunk = |ci: u32| -> lithium_core::ChunkData {
        let n = size_of::<lithium_core::ChunkData>();
        bytemuck::pod_read_unaligned(&chunk_bytes[ci as usize * n..(ci as usize + 1) * n])
    };
    let cap = gpu.gw.brick_capacity();
    let mut d = PoolDiffs {
        diff: 0,
        moved: 0,
        received: 0,
    };
    for li in 0..2 {
        for c in world.levels[li].window_coords().collect::<Vec<_>>() {
            let lithium_core::ChunkRefKind::Pool(ci) = world.chunk_ref(li, c).kind() else {
                continue;
            };
            let gc = gpu_chunk(ci);
            let bx = boxes[ci as usize];
            let (lo, hi) = (
                IVec3::new((bx & 7) as i32, (bx >> 3 & 7) as i32, (bx >> 6 & 7) as i32),
                IVec3::new(
                    (bx >> 9 & 7) as i32,
                    (bx >> 12 & 7) as i32,
                    (bx >> 15 & 7) as i32,
                ),
            );
            for (bi, r) in world.chunks.get(ci).bricks.iter().enumerate() {
                let g_ref = gc.bricks[bi].0;
                let b = lithium_core::consts::brick_coord(bi).as_ivec3();
                let pi = match r.kind() {
                    lithium_core::BrickRefKind::Pool(pi) => {
                        d.diff += (g_ref != pi) as u32;
                        pi
                    }
                    lithium_core::BrickRefKind::Uniform(_) => {
                        d.diff += (g_ref != r.0) as u32;
                        continue;
                    }
                    lithium_core::BrickRefKind::Empty => {
                        let linked = g_ref != lithium_core::BrickRef::EMPTY.0;
                        d.diff += (linked && g_ref < cap) as u32;
                        d.diff += (linked != gc.is_occupied(bi)) as u32;
                        d.diff += (linked && (b.cmplt(lo).any() || b.cmpgt(hi).any())) as u32;
                        if !sway_source_beside(world, li, c * 8 + b) {
                            d.diff += linked as u32;
                            continue;
                        }
                        if !linked {
                            // Shows nothing: compared with air below.
                            u32::MAX
                        } else {
                            g_ref
                        }
                    }
                };
                let g = if pi == u32::MAX {
                    lithium_core::Brick::EMPTY
                } else {
                    brick(pi)
                };
                let mut shown = 0;
                for z in 0..8 {
                    for y in 0..8 {
                        for x in 0..8 {
                            let v = c * 64 + b * 8 + IVec3::new(x, y, z);
                            let cpu = world.swayed_voxel_with(li, v, p, |bx, bz| {
                                field
                                    .column(li, bx, bz)
                                    .unwrap_or_else(|| world.sway_column(li, p, bx, bz))
                            });
                            let (x, y, z) = (x as u32, y as u32, z as u32);
                            d.moved += (cpu != world.get_voxel(li, v)) as u32;
                            d.diff += (cpu != g.get(x, y, z)) as u32;
                            d.diff += ((cpu != 0)
                                != g.is_solid_index((x + y * 8 + z * 64) as usize))
                                as u32;
                            shown += (cpu != 0) as u32;
                        }
                    }
                }
                if r.kind() == lithium_core::BrickRefKind::Empty {
                    d.received += shown;
                    // Linked exactly while it shows a voxel.
                    d.diff += ((shown > 0) != (pi != u32::MAX)) as u32;
                }
            }
        }
    }
    d
}

/// The rewritten pool holds exactly what `World::swayed_voxel` shows in
/// every pool brick of both levels.
#[test]
#[ignore = "needs a GPU"]
fn rewritten_pool_is_the_swayed_world() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut world = meadow();
    let p = params(17.5);
    let mut gpu = Gpu::new(&ctx, &mut world, DVec3::ZERO);
    gpu.sway(&ctx, &p);
    // The first frame holds nothing: the fresh field, World::swayed_voxel.
    let mut held = Held::default();
    assert_eq!(held.step(&world, gpu.dims, &p), 0);
    let field = Field::read(&ctx, &gpu, &world);
    assert_eq!(held.diffs(&world, &field, &p, true), 0, "first frame");
    let PoolDiffs {
        diff,
        moved,
        received,
    } = pool_diffs(&ctx, &gpu, &world, &p);
    eprintln!("{diff} differences, {moved} voxels moved, {received} in receiving bricks");
    assert_eq!(diff, 0);
    assert!(moved > 5000);
    assert!(received > 100, "only {received} voxels in receiving bricks");
    // A few frames later, held: the field is the CPU's hold of the fresh
    // fields, and the pool is the swayed world over it.
    for (k, t) in [17.55, 17.6, 17.62, 17.7, 17.8, 18.1]
        .into_iter()
        .enumerate()
    {
        let p = params(t);
        gpu.sway(&ctx, &p);
        let n = held.step(&world, gpu.dims, &p);
        let field = Field::read(&ctx, &gpu, &world);
        assert_eq!(held.diffs(&world, &field, &p, true), 0, "frame {k}");
        let PoolDiffs {
            diff,
            moved,
            received,
        } = pool_diffs(&ctx, &gpu, &world, &p);
        eprintln!(
            "frame {k}: {n} columns held, {diff} differences, {moved} voxels moved, {received} in receiving bricks"
        );
        assert!(n > 50, "frame {k}: only {n} columns held");
        assert_eq!(diff, 0, "frame {k}");
        // The check reads the state of the slots that sway or are not at
        // rest, a part of the pool.
        let live = live_slots(&ctx, &gpu);
        let slots = gpu.gw.sway_slots() as usize;
        eprintln!("frame {k}: {live} of {slots} slots live");
        assert!(
            live > 0 && live < slots,
            "frame {k}: {live} of {slots} live"
        );
    }
}

/// Upload the world's changes and run the sway under `p` frame by frame
/// until nothing is deferred, stepping the CPU's twin of the held field
/// `held` with it; returns the frames taken. No time budget: with the
/// default 4 ms a slow first upload on a busy machine deferred bricks at
/// random and the pool was compared before they arrived. `trickle` caps
/// each frame at a chunk and three bricks, so the deferred path is taken
/// every time.
fn upload_frames(
    ctx: &GpuContext,
    gpu: &mut Gpu,
    world: &mut World,
    p: &SwayParams,
    trickle: bool,
    held: &mut Held,
) -> u32 {
    let full = gpu.gw.budget_bytes;
    gpu.gw.budget_ms = 0.0;
    if trickle {
        gpu.gw.budget_bytes =
            (size_of::<lithium_core::ChunkData>() + 3 * size_of::<lithium_core::Brick>()) as u64;
    }
    let mut frames = 0;
    loop {
        let st = gpu.gw.upload_dirty(&ctx.queue, world);
        gpu.gw
            .update_levels(&ctx.queue, world, DVec3::ZERO, |_, d| d);
        gpu.sway.world_changed();
        gpu.sway(ctx, p);
        held.step(world, gpu.dims, p);
        frames += 1;
        if st.pending_bricks == 0 && st.pending_chunks == 0 {
            gpu.gw.budget_bytes = full;
            return frames;
        }
        assert!(frames < 10_000, "the upload makes no progress");
    }
}

/// Streaming keeps the rewrite exact: the windows move (chunks leave,
/// tables shift), bricks are edited and uploaded incrementally between
/// swayed frames (once trickled over many frames by a small budget), and
/// the pool still equals the swayed world.
#[test]
#[ignore = "needs a GPU"]
fn moved_windows_and_edits_keep_the_rewrite_exact() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut world = meadow();
    let mut gpu = Gpu::new(&ctx, &mut world, DVec3::ZERO);
    gpu.sway(&ctx, &params(17.5));
    let mut held = Held::default();
    held.step(&world, gpu.dims, &params(17.5));
    let mut d = Default::default();
    for (step, (centre, time)) in [
        (IVec3::new(2, 1, 1), 18.0),
        (IVec3::new(2, 1, 2), 18.5),
        (IVec3::ONE, 19.0),
    ]
    .into_iter()
    .enumerate()
    {
        world.recenter_level(0, centre, &mut d).unwrap();
        // Blades planted and cut where the window kept its chunks.
        for k in 0..40 {
            let v = IVec3::new(70 + k, 60 + (k % 5), 70 + (k * 7) % 30);
            let m = if (k + step as i32) % 3 == 0 {
                0
            } else {
                GRASS_BLADE
            };
            if world.levels[0].contains(v >> 6) {
                world.set_voxel(0, v, m).unwrap();
            }
        }
        let p = params(time);
        // Step 1 trickles its changes in a few bricks a frame, swaying
        // every frame, as a fast flight does.
        let frames = upload_frames(&ctx, &mut gpu, &mut world, &p, step == 1, &mut held);
        assert_eq!(frames > 1, step == 1, "step {step}: {frames} frames");
        // The field moved with the windows: held where last frame's
        // window covered a column, fresh elsewhere.
        let field = Field::read(&ctx, &gpu, &world);
        assert_eq!(held.diffs(&world, &field, &p, true), 0, "step {step} field");
        let PoolDiffs {
            diff,
            moved,
            received,
        } = pool_diffs(&ctx, &gpu, &world, &p);
        eprintln!(
            "step {step}: {diff} differences, {moved} voxels moved, {received} in receiving bricks, {frames} frames"
        );
        assert_eq!(diff, 0, "step {step}");
        assert!(moved > 2000, "step {step}");
        assert!(received > 0, "step {step}: none in receiving bricks");
        live_slots(&ctx, &gpu);
    }
}

/// A brick emptied across a chunk border, the windows still: the bricks
/// beside it in the next chunk drew voxels from it, and no brick of theirs
/// was uploaded, yet the pool is the swayed world right after the upload
/// with the wind still (nothing else would rewrite them) and frame by frame
/// as it moves on (they keep rows a rewrite does not redo, and the classes
/// around them, only while their sources stay).
#[test]
#[ignore = "needs a GPU"]
fn an_emptied_neighbour_keeps_the_rewrite_exact() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut world = meadow();
    let mut gpu = Gpu::new(&ctx, &mut world, DVec3::ZERO);
    let mut held = Held::default();
    for t in [17.5, 17.52, 17.54] {
        let p = params(t);
        gpu.sway(&ctx, &p);
        held.step(&world, gpu.dims, &p);
    }
    // The bricks at x = 7, z = 4 hold 20-voxel blades on their east
    // edge (x = 63), west of the chunk border at x = 64; the wind leans
    // them into the bricks at x = 8 of the next chunk. Each emptied in
    // one write, so its freed slot is never uploaded: only the chunk
    // goes up, and no brick of the next chunk's.
    let mut before = 0;
    for y in 6..=12 {
        for z in 3..=5 {
            let gone = IVec3::new(7, y, z);
            before += (0..512)
                .filter(|i| {
                    let v = gone * 8 + IVec3::new(i & 7, (i >> 3) & 7, i >> 6);
                    world.get_voxel(0, v) != 0
                })
                .count();
            let (c, b) = (gone >> 3, gone & 7);
            world
                .edit_brick(0, c, (b.x + b.y * 8 + b.z * 64) as usize, |brick| {
                    *brick = lithium_core::Brick::EMPTY
                })
                .unwrap();
        }
    }
    assert!(before > 100, "only {before} voxels in the bricks");
    // The wind held still: nothing else rewrites the bricks beside it.
    let p = params(17.54);
    upload_frames(&ctx, &mut gpu, &mut world, &p, false, &mut held);
    let PoolDiffs { diff, .. } = pool_diffs(&ctx, &gpu, &world, &p);
    eprintln!("after the upload: {diff} differences");
    assert_eq!(diff, 0, "after the upload");
    for (k, t) in [17.58, 17.6, 17.65, 17.7, 17.8, 18.0, 18.3]
        .into_iter()
        .enumerate()
    {
        let p = params(t);
        gpu.sway(&ctx, &p);
        held.step(&world, gpu.dims, &p);
        let field = Field::read(&ctx, &gpu, &world);
        assert_eq!(held.diffs(&world, &field, &p, true), 0, "frame {k}");
        let PoolDiffs { diff, .. } = pool_diffs(&ctx, &gpu, &world, &p);
        eprintln!("frame {k}: {diff} differences");
        assert_eq!(diff, 0, "frame {k}");
    }
}

/// The CPU marks the bricks that draw from a changed chunk across its
/// border, though none of theirs was uploaded and their chunk's receive
/// masks stayed: the bricks of the next chunk beside an emptied slab of a
/// tree's crown hold leaves of their own (so they still receive), and must
/// be rewritten whole (their rows and the classes around them are kept
/// only while their sources stay).
#[test]
#[ignore = "needs a GPU"]
fn a_changed_chunk_marks_the_bricks_bordering_it() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut world = meadow();
    let mut gpu = Gpu::new(&ctx, &mut world, DVec3::ZERO);
    gpu.sway(&ctx, &params(17.5));
    let pool = |world: &World, b: IVec3| {
        let q = b & 7;
        match world
            .brick_ref(0, b >> 3i32, (q.x + q.y * 8 + q.z * 64) as usize)
            .kind()
        {
            lithium_core::BrickRefKind::Pool(p) => Some(p),
            _ => None,
        }
    };
    // The bricks at (7, y, 7) hold the first tree's crown west of the chunk
    // border at x = 64, each emptied in one write (its freed slot is never
    // uploaded: only the chunk goes up). The crown bricks beside them at
    // z = 6 and 8 stay, so no chunk's receive masks change: only the
    // border marks reach the bricks east of the border.
    for y in 11..=13 {
        for z in [6, 8] {
            assert!(
                pool(&world, IVec3::new(7, y, z)).is_some(),
                "no crown at (7, {y}, {z})"
            );
        }
        let gone = IVec3::new(7, y, 7);
        let (c, b) = (gone >> 3, gone & 7);
        let changed = world
            .edit_brick(0, c, (b.x + b.y * 8 + b.z * 64) as usize, |brick| {
                *brick = lithium_core::Brick::EMPTY
            })
            .unwrap();
        assert!(changed, "brick (7, {y}, 7) held nothing");
    }
    gpu.gw.budget_ms = 0.0;
    gpu.gw.upload_dirty(&ctx.queue, &mut world);
    gpu.gw
        .update_levels(&ctx.queue, &world, DVec3::ZERO, |_, d| d);
    let sig: Vec<[u32; 4]> = bytemuck::cast_slice(&read_buffer(&ctx, &gpu.gw.sway.sig)).to_vec();
    let mut marked = 0;
    for y in 11..=13 {
        for z in 6..=7 {
            if let Some(p) = pool(&world, IVec3::new(8, y, z)) {
                assert_eq!(
                    sig[p as usize], [0x8888_8888; 4],
                    "brick (8, {y}, {z}) not marked"
                );
                marked += 1;
            }
        }
    }
    assert!(marked > 2, "only {marked} bricks beside the emptied ones");
}
