//! Attribute layer readback (ARCHITECTURE §4.7, §6.1): attribute values
//! written on the CPU, keyed by brick coordinate, read back on the GPU
//! through `attr_value` / `attr_lookup` in `world.wgsl` (via
//! `attr_test.wgsl`), before and after evicting a chunk, recycling
//! its pool slots for another chunk and reallocating bricks with edits.
//! Needs a GPU, so it is ignored by default: `cargo test -p lithium-render
//! -- --ignored`.

use glam::{IVec3, UVec3};
use lithium_core::attr::{ATTR_NONE, AttrLayerId};
use lithium_core::consts::brick_index_v;
use lithium_core::coords::split_voxel;
use lithium_core::refs::BrickRefKind;
use lithium_core::testutil::mat::{DIRT, STONE};
use lithium_core::{LevelConfig, PackedChunk, World, WorldConfig};
use lithium_render::passes::build_compute;
use lithium_render::{GpuContext, GpuWorld, ShaderLoader};

/// One level of 4^3 chunks: stone below y = 0, a striped mixed layer in
/// the chunk row just below the surface, air above.
fn world() -> World {
    let mut cfg = WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]);
    cfg.brick_pool_capacity = 50_000;
    cfg.attribute_page_capacity = 256;
    let mut w = lithium_core::testutil::world(cfg);
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < -1 {
            PackedChunk::uniform(STONE)
        } else if c.y == -1 {
            lithium_core::object::pack_dense(|v| if (v.x + v.z) % 3 == 0 { DIRT } else { STONE })
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    w
}

/// The pool slot of voxel `v`'s brick, if it has one.
fn slot(w: &World, v: IVec3) -> Option<u32> {
    let (c, b, _) = split_voxel(v);
    match w.brick_ref(0, c, brick_index_v(b)).kind() {
        BrickRefKind::Pool(i) => Some(i),
        _ => None,
    }
}

/// Read layer values at `(slot, voxel index, layer)` on the GPU.
fn gpu_read(ctx: &GpuContext, gw: &GpuWorld, queries: &[[u32; 2]]) -> Vec<u32> {
    let device = &ctx.device;
    let make = |label, size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let q = make(
        "attr queries",
        (queries.len() * 8) as u64,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    );
    ctx.queue.write_buffer(&q, 0, bytemuck::cast_slice(queries));
    let bytes = (queries.len() * 4) as u64;
    let out = make(
        "attr results",
        bytes,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    );
    let read = make(
        "attr readback",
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
        label: Some("attr test io"),
        entries: &[entry(0, true), entry(1, false)],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("attr test io"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: q.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: out.as_entire_binding(),
            },
        ],
    });
    let pipeline = build_compute(
        device,
        &ShaderLoader::default(),
        "attr_test.wgsl",
        &[Some(gw.layout()), Some(&layout)],
        &[],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, gw.bind_group(), &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.dispatch_workgroups((queries.len() as u32).div_ceil(64), 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &read, 0, bytes);
    ctx.queue.submit([encoder.finish()]);
    read.map_async(wgpu::MapMode::Read, .., |r| r.expect("map results"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let v = bytemuck::cast_slice::<u8, u32>(&read.slice(..).get_mapped_range().expect("mapped"))
        .to_vec();
    read.unmap();
    v
}

/// What the GPU must read at every written voxel (and, for voxels whose
/// brick has a slot but no page, `ATTR_NONE`), compared with `gpu_read`.
fn check(ctx: &GpuContext, gw: &GpuWorld, w: &World, probes: &[(AttrLayerId, IVec3)]) -> usize {
    let mut queries = Vec::new();
    let mut want = Vec::new();
    for &(layer, v) in probes {
        let Some(s) = slot(w, v) else {
            continue;
        };
        let vi = brick_index_v((v & 7).as_uvec3()) as u32;
        queries.push([s, vi | (layer.0 as u32) << 16]);
        // A page holds every layer: a layer without data reads 0 there.
        let has_page = w.attributes.page_of(v >> 3i32).is_some();
        want.push(match (w.attribute(layer, v), has_page) {
            (Some(x), _) => x,
            (None, true) => 0,
            (None, false) => ATTR_NONE,
        });
    }
    let got = gpu_read(ctx, gw, &queries);
    for (i, (g, e)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g, e, "probe {i}: query {:?}", queries[i]);
    }
    want.iter().filter(|&&v| v != ATTR_NONE && v != 0).count()
}

#[test]
#[ignore = "needs a GPU"]
fn gpu_reads_attribute_pages_through_attr_lookup() {
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut w = world();
    let heat = w.register_attribute_layer("heat").unwrap();
    let wet = w.register_attribute_layer("wet").unwrap();
    // Voxels in uniform stone (materialised on write) and in mixed bricks.
    let mut probes = Vec::new();
    for i in 0..48 {
        let v = IVec3::new(-60 + i * 2, -3 - (i * 3) % 100, -20 + (i * 7) % 40);
        let layer = if i % 2 == 0 { heat } else { wet };
        w.set_attribute(layer, v, 100 + i as u32).unwrap();
        probes.push((layer, v));
        // The neighbour in the other layer has no value written (0 if
        // the brick has a page in either layer).
        probes.push((if i % 2 == 0 { wet } else { heat }, v));
    }
    // Pool bricks without pages read ATTR_NONE.
    probes.push((heat, IVec3::new(5, -70, 9)));
    let mut gw = GpuWorld::new(&ctx.device, &ctx.limits, &w).expect("GPU world fits");
    gw.upload_all(&ctx.queue, &mut w);
    let before = check(&ctx, &gw, &w, &probes);
    assert!(before >= 48, "{before} values read back");

    // Evict a chunk that holds pages, insert another whose bricks reuse
    // the freed slots, edit bricks so they move to new slots, and write
    // new values; then upload the dirty state only.
    let evicted = probes[0].1 >> 6i32;
    w.evict_chunk(0, evicted);
    w.insert_packed(
        0,
        evicted,
        &lithium_core::object::pack_dense(|v| (v.y < 40) as u8 * DIRT),
    )
    .unwrap();
    for (i, &(layer, v)) in probes.iter().enumerate().step_by(6) {
        if w.get_voxel(0, v) != 0 && i % 12 == 0 {
            w.set_voxel(0, v + IVec3::Y, 0).unwrap();
            w.set_attribute(layer, v, 9000 + i as u32).unwrap();
        }
    }
    for i in 0..8 {
        let v = IVec3::new(i * 3, -40, 30);
        w.set_attribute(heat, v, 777).unwrap();
        probes.push((heat, v));
    }
    // No time budget: a slow upload must not defer pages or bricks past the
    // readback.
    gw.budget_ms = 0.0;
    let st = gw.upload_dirty(&ctx.queue, &mut w);
    assert_eq!((st.pending_bricks, st.pending_chunks), (0, 0));
    let after = check(&ctx, &gw, &w, &probes);
    assert!(after > 8, "{after} values read back");
    // The evicted chunk's old values are gone on both sides.
    assert!(
        probes
            .iter()
            .any(|&(l, v)| v >> 6i32 == evicted && w.attribute(l, v).is_none())
    );
}
