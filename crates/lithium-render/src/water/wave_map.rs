//! The wave maps (water.md "Waves"): each frame the waves are drawn, one
//! compute pass bakes the water columns that changed ([`WaterColumns`]),
//! runs the ocean ([`Ocean`]) and writes, for each of the first
//! [`WAVE_LEVELS`] levels, every column's drawn top under the waves in that
//! level's whole voxels and a pyramid of the highest tops
//! (`wave_map.wgsl`), which the primary pass's walk descends
//! (`water_waves.wgsl` `wave_hit`). Once per column and frame instead of
//! per pixel and step: a grazing ray over a storm sea crosses hundreds of
//! columns, most of them passed a square at a time.

use super::columns::WaterColumns;
use super::ocean::Ocean;
use crate::passes::build_compute_entry;
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the pass.
const SHADER: &str = "wave_map.wgsl";
/// A map's side, columns of its level (WGSL `WAVE_MAP_SIZE`): a window
/// of at most 32 chunks fits, every column at a texel of its own.
pub const WAVE_MAP_SIZE: u32 = 2048;
/// Levels of the pyramid of highest tops (level `l`: squares of
/// `2^(l+1)` columns, down to one texel; WGSL `WAVE_PYRAMID`).
pub const WAVE_MAP_LEVELS: u32 = WAVE_MAP_SIZE.trailing_zeros();
/// Most levels with waves (a map each): past level 4's 960 m a storm's
/// crest is under one of the level's 2 m voxels. A renderer draws
/// `RenderSettings::wave_levels` of them (the maps hold that many).
pub const WAVE_LEVELS: u32 = 5;
/// A column without still water (WGSL `WAVE_MAP_NONE`): zero, as the
/// maps are made.
pub const WAVE_MAP_NONE: u32 = 0;
/// The maps' format: a column's surface, top and foam, or a square's
/// highest top's key.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;

/// The maps' textures, pipelines and groups, with the water columns and
/// the ocean they read. WGSL twin: group 2 of `wave_map.wgsl`;
/// the primary pass binds the maps and the pyramids at 14 and 15.
#[derive(Debug)]
pub struct WaveMap {
    /// Per level, per column, its surface, top and foam.
    pub columns: wgpu::TextureView,
    /// The pyramids of highest tops, a layer per level, every mip.
    pub max: wgpu::TextureView,
    /// The water columns the maps read (surface, depth, openness).
    pub water: WaterColumns,
    /// The ocean the maps sample.
    pub ocean: Ocean,
    /// The field's group layout, then the pyramid's further levels'.
    layouts: [wgpu::BindGroupLayout; 2],
    field: wgpu::ComputePipeline,
    reduce: wgpu::ComputePipeline,
    field_group: wgpu::BindGroup,
    /// One per level of the pyramid from [`FIELD_PYRAMID`] up.
    reduce_groups: Vec<wgpu::BindGroup>,
    /// The levels whose waves were drawn last frame (bit per level).
    drawn: u32,
    /// How many levels drew their waves as shape last frame.
    shaped: u32,
    /// The ocean's cascades this frame's sea has waves in, from the first.
    cascades: u32,
    /// Levels the maps hold.
    levels: u32,
}

/// Levels of the pyramid the field pass writes itself (WGSL `field`).
const FIELD_PYRAMID: u32 = 3;
/// The field pass's tile, columns a side (WGSL `FIELD_TILE`).
const FIELD_TILE: u32 = 32;

fn texture(device: &wgpu::Device, label: &str, side: u32, mips: u32, layers: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: layers,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn array_view(t: &wgpu::Texture, mip: Option<u32>) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_mip_level: mip.unwrap_or(0),
        mip_level_count: mip.map(|_| 1),
        ..Default::default()
    })
}

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

fn load(sample_type: wgpu::TextureSampleType) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type,
        view_dimension: wgpu::TextureViewDimension::D2Array,
        multisampled: false,
    }
}

/// How many of the ocean's cascades, from the first, any level shows for
/// `bands` ([`super::wave_bands`]).
fn cascades_shown(bands: u32) -> u32 {
    let any = (0..WAVE_LEVELS).fold(0, |any, l| any | ((bands >> (l * 3)) & 7));
    u32::BITS - any.leading_zeros()
}

/// [`WaveMap::frame_bands`], with `drawn` its levels drawn last frame.
fn frame_bands(drawn: &mut u32, bands: u32, rings: bool) -> u32 {
    let mut waves = 0;
    for l in 0..WAVE_LEVELS {
        if (bands >> (l * 3)) & 7 != 0 || (l == 0 && rings) {
            waves |= 1 << l;
        }
    }
    let draw = waves | (*drawn & !waves);
    *drawn = waves;
    bands | (draw << 16)
}

/// The sea's significant height from which a level past the first draws
/// its waves as shape, the level's voxels: at the level's near edge a
/// lower sea stands a few pixels high at most, and flat water shaded as
/// its waves would be (`water_waves.wgsl` `wave_far`) shows the same for
/// neither the level's map nor its walk.
const SHAPE_MIN_VOXELS: f32 = 2.0;
/// The share of [`SHAPE_MIN_VOXELS`] a level that draws its waves keeps
/// drawing them to: a sea at the height itself does not flicker.
const SHAPE_KEEP: f32 = 0.8;

/// [`WaveMap::frame_levels`], with `before` the levels last frame.
fn shape_levels(hs: f32, levels: u32, before: u32) -> u32 {
    let mut n = levels.min(1);
    while n < levels {
        let keep = if n < before { SHAPE_KEEP } else { 1.0 };
        if hs < SHAPE_MIN_VOXELS * keep * (1u32 << n) as f32 {
            break;
        }
        n += 1;
    }
    n
}

fn storage(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    entry(
        binding,
        wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    )
}

fn store(binding: u32) -> wgpu::BindGroupLayoutEntry {
    entry(
        binding,
        wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: FORMAT,
            view_dimension: wgpu::TextureViewDimension::D2Array,
        },
    )
}

impl WaveMap {
    /// Group 2's layouts (WGSL twin: `wave_map.wgsl`): the field's, then
    /// the pyramid's further levels'.
    fn create_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 2] {
        let field = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("wave map field"),
            entries: &[
                store(0),
                entry(2, load(wgpu::TextureSampleType::Uint)),
                entry(3, load(wgpu::TextureSampleType::Float { filterable: true })),
                entry(
                    4,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                store(5),
                store(6),
                entry(
                    7,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                store(8),
                storage(9, false),
            ],
        });
        let reduce = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("wave map reduce"),
            entries: &[store(0), entry(1, load(wgpu::TextureSampleType::Uint))],
        });
        [field, reduce]
    }

    fn pipelines(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        layouts: &[wgpu::BindGroupLayout; 2],
    ) -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
        let groups = |l| [Some(world), Some(frame), Some(l)];
        Ok([
            build_compute_entry(device, loader, SHADER, "field", &groups(&layouts[0]), &[])?,
            build_compute_entry(device, loader, SHADER, "reduce", &groups(&layouts[1]), &[])?,
        ])
    }

    /// The textures, pipelines and groups for `levels` levels (at most
    /// [`WAVE_LEVELS`]); `uniform`: the water uniform.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        uniform: &wgpu::Buffer,
        levels: u32,
    ) -> Result<Self, ShaderError> {
        let levels = levels.clamp(1, WAVE_LEVELS);
        let layouts = Self::create_layouts(device);
        let [field, reduce] = Self::pipelines(device, loader, world, frame, &layouts)?;
        // Every level with waves has its water columns: past the maps the
        // flat water takes the ocean's slope by them.
        let water = WaterColumns::new(device, loader, world, frame, WAVE_LEVELS)?;
        let ocean = Ocean::new(device, loader)?;
        let columns = texture(device, "wave maps", WAVE_MAP_SIZE, 1, levels);
        let max = texture(
            device,
            "wave map max",
            WAVE_MAP_SIZE / 2,
            WAVE_MAP_LEVELS,
            levels,
        );
        let columns0 = array_view(&columns, Some(0));
        let mips: Vec<wgpu::TextureView> = (0..WAVE_MAP_LEVELS)
            .map(|l| array_view(&max, Some(l)))
            .collect();
        let view = |binding, v| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(v),
        };
        let field_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("wave map field"),
            layout: &layouts[0],
            entries: &[
                view(0, &columns0),
                view(2, &water.view),
                view(3, &ocean.field),
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&ocean.sampler),
                },
                view(5, &mips[0]),
                view(6, &mips[1]),
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: uniform.as_entire_binding(),
                },
                view(8, &mips[2]),
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: water.wet_tiles.as_entire_binding(),
                },
            ],
        });
        let reduce_groups = (FIELD_PYRAMID as usize..WAVE_MAP_LEVELS as usize)
            .map(|l| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("wave map reduce"),
                    layout: &layouts[1],
                    entries: &[view(0, &mips[l]), view(1, &mips[l - 1])],
                })
            })
            .collect();
        Ok(Self {
            columns: columns0,
            max: array_view(&max, None),
            water,
            ocean,
            layouts,
            field,
            reduce,
            field_group,
            reduce_groups,
            drawn: 0,
            shaped: 0,
            cascades: 0,
            levels,
        })
    }

    /// The water uniform's `wave_bands` for this frame, from the cascades
    /// each level draws (`bands`, [`super::wave_bands`]) and whether ripple
    /// rings are drawn (level 0): bits 16-20 mark the levels whose tiles
    /// are drawn again, those with waves and those whose waves just went
    /// flat (the maps keep a flat level's tiles until their water
    /// changes). Call once per frame the maps are recorded.
    pub fn frame_bands(&mut self, bands: u32, rings: bool) -> u32 {
        self.cascades = cascades_shown(bands);
        frame_bands(&mut self.drawn, bands, rings)
    }

    /// How many of the first `levels` levels draw their waves as shape
    /// this frame for a sea of significant height `hs` (level 0 voxels):
    /// the first always (the bodies' levels, the ripple rings), each
    /// further one from [`SHAPE_MIN_VOXELS`] of its own. Call once per
    /// frame the maps are recorded.
    pub fn frame_levels(&mut self, hs: f32, levels: u32) -> u32 {
        self.shaped = shape_levels(hs, levels.min(self.levels), self.shaped);
        self.shaped
    }

    /// Levels the maps hold (`RenderSettings::wave_levels`).
    pub fn levels(&self) -> u32 {
        self.levels
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        [self.field, self.reduce] = Self::pipelines(device, loader, world, frame, &self.layouts)?;
        self.water.rebuild(device, loader, world, frame)?;
        self.ocean.rebuild(device, loader)?;
        Ok(())
    }

    /// Record the water columns' bakes, the ocean, and the maps and their
    /// pyramids of the first `levels` levels (one compute pass).
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        levels: u32,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("wave map"),
            timestamp_writes: timestamps,
        });
        self.ocean.record(&mut pass, self.cascades);
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        self.water.record(&mut pass);
        let levels = levels.min(self.levels);
        pass.set_pipeline(&self.field);
        pass.set_bind_group(2, &self.field_group, &[]);
        let n = WAVE_MAP_SIZE / FIELD_TILE;
        pass.dispatch_workgroups(n, n, levels);
        pass.set_pipeline(&self.reduce);
        for (l, group) in (FIELD_PYRAMID..).zip(&self.reduce_groups) {
            pass.set_bind_group(2, group, &[]);
            let n = ((WAVE_MAP_SIZE / 2) >> l).div_ceil(8);
            pass.dispatch_workgroups(n, n, levels);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_whose_waves_go_flat_is_drawn_once_more() {
        let mut drawn = 0;
        // Level 0's short cascade and level 1's swell, then level 1 flat.
        assert_eq!(frame_bands(&mut drawn, 0b001_001, false) >> 16, 0b11);
        assert_eq!(frame_bands(&mut drawn, 0b000_001, false) >> 16, 0b11);
        assert_eq!(frame_bands(&mut drawn, 0b000_001, false) >> 16, 0b01);
        // Ripple rings alone draw level 0.
        assert_eq!(frame_bands(&mut drawn, 0, true) >> 16, 0b01);
        assert_eq!(frame_bands(&mut drawn, 0, false) >> 16, 0b01);
        assert_eq!(frame_bands(&mut drawn, 0, false), 0);
    }

    #[test]
    fn the_ocean_runs_the_cascades_a_level_shows() {
        assert_eq!(cascades_shown(0), 0);
        assert_eq!(cascades_shown(0b001), 1);
        // Level 0 the short waves, level 1 the middle ones.
        assert_eq!(cascades_shown(0b010_001), 2);
        assert_eq!(cascades_shown(0b100 << 12), 3);
    }

    #[test]
    fn a_level_draws_its_waves_as_shape_from_two_of_its_voxels() {
        // Still and calm water: the first level alone.
        assert_eq!(shape_levels(0.0, 2, 0), 1);
        assert_eq!(shape_levels(2.3, 2, 1), 1);
        assert_eq!(shape_levels(0.0, 0, 0), 0);
        // Level 1 from 4 level 0 voxels, level 2 from 8.
        assert_eq!(shape_levels(4.0, 5, 1), 2);
        assert_eq!(shape_levels(26.0, 5, 1), 4);
        assert_eq!(shape_levels(26.0, 2, 1), 2);
        // A level that draws keeps drawing a little under that.
        assert_eq!(shape_levels(3.5, 2, 2), 2);
        assert_eq!(shape_levels(3.5, 2, 1), 1);
        assert_eq!(shape_levels(3.0, 2, 2), 1);
    }
}
