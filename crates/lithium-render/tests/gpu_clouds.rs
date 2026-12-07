//! The cloud field on the GPU equals the integer field in core
//! (three-dimensional): `cloud_field.wgsl` (through
//! `cloud_field_test.wgsl`) against
//! `lithium_core::clouds::CloudField` at random columns (negative and large
//! coordinates, every coverage, several seeds, periods, heights and
//! erosions), the 128 cell bits of each column. Weather/rain reads the
//! CPU field; the renderer draws the GPU twin, so they must agree bit for
//! bit. Needs a GPU, so it is ignored by default: `cargo test --release -p
//! lithium-render -- --ignored`.

use bytemuck::Zeroable;
use lithium_core::clouds::CloudField;
use lithium_render::passes::build_compute;
use lithium_render::passes::clouds::CloudFrame;
use lithium_render::{GpuContext, ShaderLoader};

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
}

fn gpu_field(ctx: &GpuContext, field: &CloudField, cells: &[[i32; 2]]) -> Vec<[u32; 4]> {
    let device = &ctx.device;
    let frame = CloudFrame {
        seed: field.seed,
        coverage: field.coverage,
        periods: field.periods,
        height: field.height_cells,
        erosion: field.erosion,
        erosion_periods: field.erosion_periods,
        base_lift: field.base_lift,
        ..CloudFrame::zeroed()
    };
    let make = |label, size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
    let f = make("cloud test field", size_of::<CloudFrame>() as u64, storage);
    ctx.queue.write_buffer(&f, 0, bytemuck::bytes_of(&frame));
    let q = make("cloud test cells", (cells.len() * 8) as u64, storage);
    ctx.queue.write_buffer(&q, 0, bytemuck::cast_slice(cells));
    let bytes = (cells.len() * 16) as u64;
    let out = make(
        "cloud test results",
        bytes,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    );
    let read = make(
        "cloud test readback",
        bytes,
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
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
        label: Some("cloud test"),
        entries: &[entry(0, true), entry(1, true), entry(2, false)],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("cloud test"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: f.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: q.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: out.as_entire_binding(),
            },
        ],
    });
    let pipeline = build_compute(
        device,
        &ShaderLoader::default(),
        "cloud_field_test.wgsl",
        &[Some(&layout)],
        &[],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups((cells.len() as u32).div_ceil(64), 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &read, 0, bytes);
    ctx.queue.submit([encoder.finish()]);
    read.map_async(wgpu::MapMode::Read, .., |r| r.expect("map results"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let v =
        bytemuck::cast_slice::<u8, [u32; 4]>(&read.slice(..).get_mapped_range().expect("mapped"))
            .to_vec();
    read.unmap();
    v
}

#[test]
#[ignore = "needs a GPU"]
fn the_gpu_cloud_field_equals_the_core_field() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut rng = Rng(20_002);
    let mut cells = Vec::new();
    for i in 0..8192 {
        let r = rng.next();
        let c = if i % 4 == 0 {
            // Anywhere in i32, the drifted cells of a long session.
            [r as i32, (r >> 32) as i32]
        } else {
            // Around the origin, both signs, lattice edges included.
            [(r % 4096) as i32 - 2048, ((r >> 20) % 4096) as i32 - 2048]
        };
        cells.push(c);
    }
    let (mut cloudy, mut eroded) = (0, 0);
    for (seed, coverage, periods, height, erosion, erosion_periods) in [
        (1, 0.45, [64, 16], 128, 0.6, [6, 2]),
        (7, 0.0, [32, 8], 64, 0.6, [6, 2]),
        (7, 1.0, [64, 16], 128, 1.0, [16, 1]),
        (0xDEAD_BEEF, 0.3, [1, 1024], 1, 0.0, [1, 1]),
        (42, 0.7, [5, 3], 100, 0.3, [3, 5]),
    ] {
        let field = CloudField::new(seed, coverage, periods, height, erosion, erosion_periods)
            .with_base_lift(seed % 9);
        let gpu = gpu_field(&ctx, &field, &cells);
        for (c, g) in cells.iter().zip(&gpu) {
            let m = field.column(*c);
            let want = [0, 1, 2, 3].map(|w| (m >> (32 * w)) as u32);
            assert_eq!(*g, want, "{field:?} at {c:?}");
            cloudy += (m != 0) as u32;
            eroded += (m.count_ones() < 128 - m.leading_zeros()) as u32;
        }
    }
    assert!(
        cloudy > 1000,
        "the cases exercise cloudy columns ({cloudy})"
    );
    assert!(eroded > 100, "and eroded ones ({eroded})");
}
