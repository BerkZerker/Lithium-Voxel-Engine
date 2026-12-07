# Lighting

How Lithium turns a G-buffer of voxel hits into a lit, denoised, tone-mapped
image: one jittered sun ray and one diffuse bounce per pixel per frame,
baked per-face light pages, a temporal accumulator, an edge-aware à-trous
filter, and a graded AgX tone curve.

The equations behind every step are on the maths page,
[lighting-math.md](lighting-math.md). This page has none. The shaders are in
`crates/lithium-render/shaders/` and the Rust passes in
`crates/lithium-render/src/passes/`.

## Where lighting sits in the frame

`Renderer::render_frame` (`crates/lithium-render/src/renderer/frame.rs`)
records the passes below every frame, after the sky tables
([Sun and sky](#sun-and-sky)). Everything but the last is a compute pass on
8x8 workgroups at the internal resolution (`RenderSettings::resolution_scale`).

| # | Pass | Shader, entry | Rust | Reads | Writes |
|---|---|---|---|---|---|
| 0a | Clouds (empty while off) | `clouds.wgsl` `cloud_cells_update` (when the window changes), `cloud_shadow_update` (when it or the key light changes) | `passes/clouds.rs` | the sky frame uniform, the key light | the voxel clouds' cell window, the cloud shadow map |
| 0 | Beam pre-pass | `beam.wgsl` | `passes/beam.rs` | world | conservative start distance per 8x8 tile |
| 1 | Primary | `primary.wgsl` `main` | `passes/primary.rs` | world, beam tiles | depth, normal + material + level, motion, albedo, iteration count |
| 2 | Lighting | `lighting_direct.wgsl` `main` then `lighting_bounce.wgsl` `bounce` (one module, [shader files](#shader-files)) | `passes/lighting.rs` | G-buffer, blue noise, light pages | raw `direct`, raw `indirect` (alpha: the baked sky's sample weight); page use marks and build requests |
| 2+ | Face emitters (after ReSTIR DI, empty while no objects exist) | `face_light.wgsl` `face_sum` then `face_mean` | `passes/face_light.rs` | the lighting G-buffer's depth, normal, motion (object index), `GBuffer::emissive` | `GBuffer::emissive` of object pixels: their voxel face's mean |
| 2a | AO (empty while off) | `lighting_ao.wgsl` `ao`, then `ao.wgsl` `ao_resolve` | `passes/ao.rs` | G-buffer, world, last frame's AO history | `GBuffer::ao_final` (short-range occlusion, multiplied into the shown indirect light) |
| 2b | Cache (the light pages' upkeep; empty while they are off) | `light_build.wgsl` builds, `light_queue.wgsl` `lpage_queue_*`, then `lighting_cache.wgsl` `cache_update`, `emissive.wgsl` `cache_emissive`, then `light_queue.wgsl` `lpage_apply_queue` | `passes/cache.rs`, `passes/light_pages` | the pages' requests and marks, world | built pages, page entries (samples folded in) |
| 3 | Temporal | `history_mip.wgsl` `main`, then `denoise.wgsl` `temporal` | `passes/history_mip.rs`, `passes/temporal.rs` | raw light, motion, last frame's history | the raw indirect's mip chain; history (light, moments, geometry) for this frame |
| 4 | À-trous | `denoise.wgsl` `atrous`, up to 4 dispatches | `passes/atrous.rs` | history | `direct_final`, `indirect_final`, next frame's indirect history (`indirect_feedback`) |
| 4a | Upsample (empty at `lighting_scale` 1; after the specular pass) | `upsample.wgsl` `upsample` | `passes/light_res.rs` | G-buffer, the lighting G-buffer and finals | `direct_final`, `indirect_final`, `specular_final`, `ao_final` at the internal size |
| 4c | Face light (empty while no objects exist) | `face_light.wgsl` `face_sum` then `face_mean` | `passes/face_light.rs` | depth, normal, motion (object index), `indirect_final` | `indirect_final` of object pixels: their voxel face's mean |
| 4b | Cloud view (after the fog; empty while off) | `cloud_view.wgsl` `cloud_view` | `passes/clouds.rs` | depth, the cell window, the sky tables, the froxel fog | `GBuffer::clouds` (their light and transmittance per pixel) |
| 5 | Exposure | `exposure.wgsl` `scene_main` while the bloom or the TAA runs, else `histogram_main`, then `adapt` (empty when auto exposure is off and nothing reads the scene colour) | `passes/exposure.rs` | albedo, finals (via `shade.wgsl`) | `GBuffer::scene` (each pixel's `scene_hdr` and emission peak, half floats), the persistent exposure |
| 5b | Bloom (empty while off) | `bloom.wgsl` `bloom_prefilter`, then `bloom_blur.wgsl` `bloom_down` and `bloom_up` | `passes/bloom.rs` | `GBuffer::scene`, the spray and flame points, exposure | `GBuffer::bloom_up[0]` (the glow the TAA and the composite add) |
| 6 | Composite | `composite.wgsl` (render pass) | `passes/composite.rs` | albedo, finals, debug textures, exposure, bloom | the swapchain or offscreen image |

The beam and primary passes belong to [traversal.md](traversal.md). The
texture formats and the ping-pong of history slots by frame parity are
listed in `crates/lithium-render/src/gbuffer.rs`. Lighting starts from
what the primary pass leaves: hit distance `t`, an octahedral normal, the
material id, the clipmap level of the hit, the albedo, and a screen-space
motion vector (`primary.wgsl`).

The shaders keep a strict split ([AGENTS.md](../../AGENTS.md)):
`trace.wgsl` knows the world structure and no lighting;
the lighting module (`lighting.wgsl` and its parts) knows lighting and calls only `trace()`, `trace_world()`
and `trace_objects()`; `sky.wgsl` and `material.wgsl` know neither.

### Shader files

The lighting pass is one WGSL module (one set of bindings and pipeline
constants, Rust twin `passes/lighting.rs`) written in seven files:
`lighting.wgsl` is the root the pipelines load and includes the others
(the loader's `#include`, each file once).

| File | Holds |
|---|---|
| `lighting.wgsl` | group 2 bindings, the `DEFER_TRANSLUCENT`, `GI_RAYS`, `TRANSMISSION` and workgroup overrides, the shared constants, `sample2`, `sun_sample`, `cosine_sample`, `bounce_emission`, `Surface`/`load_surface`, `store_direct`/`store_indirect` |
| `lighting_defer.wgsl` | the deferral and sun queues' layout, `defer_push`, `defer_pixel`, `trace_lighting` |
| `lighting_sun.wgsl` | `sun_light`, `sun_path`, `face_sun_light`, `face_sees_sun`, `transmits`, the sky cube (`sky_ambient_clouded`) and the baked sky (`baked_sky`, `lpage_sky`) |
| `lighting_direct.wgsl` | entries `main`, `main_full`, `main_sun`, `deferred` (`deferred_direct`, `deferred_bounce` on Metal); `light_direct_start`, `light_direct_sun` |
| `lighting_bounce.wgsl` | entry `bounce`: `bounce_pixel`, `light_bounce`, `hit_openness` |
| `lighting_cache.wgsl` | entry `cache_update`, `cache_origin_openness` |
| `lighting_ao.wgsl` | entry `ao` |
| `reflect.wgsl` | entry `specular` ([Specular reflections and water optics](#specular-reflections-and-water-optics)) |
| `water_view.wgsl` (after the water's files `water_surface.wgsl`, `water_waves.wgsl`, `water_falls.wgsl`, `water_moving.wgsl`) | water as a view ray meets it: `view_water`, `view_water_light`, `liquid_entry`, `view_through` |

The parts are included in source order, so naga lays the module out as one
file would; WGSL itself does not care about the order.

## The light model in one paragraph

Every surface is Lambertian (perfectly diffuse). A pixel's light is
`albedo x (direct + indirect) + emission`, where *direct* is sunlight that
reaches the point and *indirect* is light arriving from one bounce off
other surfaces or from the sky. Both terms are stored as "radiance per unit
albedo", so the composite pass multiplies by the albedo once
(`lighting.wgsl` header, `composite.wgsl`). Direct and
indirect are kept in separate textures because they need different
filtering: direct light is sharp and nearly converged after one ray,
indirect light is noisy and smooth. The full model and the estimators are
in [lighting-math.md, the rendering equation as used](lighting-math.md#the-rendering-equation-as-used).

## Sun and sky

**Sun direction.** The world's hour is authoritative:
`Renderer::render_frame` reads `world.clock.hour()` every frame and
puts the sun on the content pack's sun path (`sky.toml` `[sun]`,
`lithium_core::sky::SunPath`: by default an equinox at 35 degrees
latitude, rising in the east (+X) at 6 h, 55 degrees high in the south
(+Z) at noon, setting in the west at 18 h; a declination makes summer or
winter days). Nothing in `lithium-render` keeps a clock: the hour runs
with the world clock (24 real minutes a day by default) and changes only
through the `SetTime` / `SetDayLength` commands
([simulation.md](simulation.md#7-time-and-slow-down)). A new
world starts at 09:00, a low warm morning sun in front of the default
camera. `RenderSettings::sun_override` (`--sun AZ,EL` or `--sun X,Y,Z`,
the overlay's "fix the sun") pins the drawn sun without touching the
world.

**The moon and the key light.** The moon travels the path opposite the
sun (`sky.toml` `[moon]`: intensity 0.02 against the sun's 3.2, a cool
colour, a 0.6 degree disc), lit through its own transmittance like the
sun. `sun::SkyLights` picks the **key light** every frame: the sun while
it gives more light than the moon, else the moon. The key light is what
`FrameUniform::sun_*` holds, so every shadow ray, the fog's shafts, the
specular highlight and the drawn disc follow the moon at night with no
second shadow ray. The sky tables integrate the other body as well
(`AtmosphereUniform::counter_illuminance`) while it stands above -20
degrees: the sun's twilight under a rising moon, the moon's light over a
setting sun. Below that it is zero and the tables skip it.

**Stars.** `sky_radiance` adds a hashed star field (`star_field` in
`sky.wgsl`; `sky.toml` `[stars]`): one possible star per cell of a 256 by
256 cube-map grid (about a third of a degree), a third of the cells
filled, brightness from a power law, colours from blue-white to orange,
each drawn as a Gaussian one pixel wide so it neither flickers nor
vanishes between pixels, dimmed by the atmosphere's transmittance along
the view. The star sphere turns about the celestial pole with the hour
(`SunPath::sky_rotation`). Stars fade in as the sun sinks from 6 to 18
degrees below the horizon and are off by day (`SkyFrameUniform`, group 3
binding 7). They are drawn per pixel rather than in the sky-view table:
a 192 by 108 table cannot hold point stars.

**The atmosphere.** The sky uses Sébastien Hillaire's 2020 physical
atmosphere model:
a shell of air around a planet, with Rayleigh scattering (small
molecules, which scatter blue most: the blue sky and red sunsets), Mie
scattering and absorption (aerosols: haze and the white glow around the
sun) and ozone absorption (the deeper blue of dusk). `RenderSettings::
atmosphere` (`sun::Atmosphere`) holds the parameters, Earth's by default;
`--haze` scales the aerosols, and a game can describe another planet.
The light the sky is lit by is the sun's (`sun_intensity`, `sun_color`
as seen above the atmosphere), and `sky_intensity` scales the result.

**Lookup tables.** Ray marching the atmosphere for every pixel would be
slow, so a "sky" pass at the start of each frame fills small tables on
the GPU (`sky_luts.wgsl`, `passes/sky.rs`):

- *transmittance* (256x64): how much light survives from any height to
  space in any direction; and *multiple scattering* (32x32): Hillaire's
  closed-form estimate of all scattering orders beyond the first. Both
  depend only on the air and the ground albedo, so they are rebuilt
  only when those change;
- *sky view* (192x108): the sky's radiance in every direction around the
  camera, with more resolution near the horizon, including the sunlit
  ground of the planet below the horizon and a faint night sky;
- an *ambient cube*: the sky's light averaged over the hemisphere facing
  each of the six axis directions;
- the *aerial perspective volume* (32x32x32 froxels over the screen): the
  light scattered into the view and the transmittance from the camera to
  each depth slice.

**One model for every reader.** `sky.wgsl` reads the tables in
every pass that needs the sky (bind group 3): the primary sky
(`sky_radiance`: the sky view plus the sun disc, never drawn smaller than
0.6 degrees so it shows at 1080p), the radiance a bounce ray receives when
it escapes the world (`sky_without_sun`), the unoccluded ambient term
(`sky_ambient`, the ambient cube, exact for the world's axis-aligned
faces) and the haze on surfaces (`aerial_perspective`). They cannot
disagree.

**The sun's colour.** Once per frame the CPU integrates the same
transmittance towards the sun (`sun::sun_color_at`), so direct light, the
drawn disc and the sky see the same sun: white above the atmosphere,
slightly warm at noon, orange and dim near the horizon, and fading out as
the disc sets.

**Aerial perspective.** Surfaces are seen through the air between them
and the camera: their colour is dimmed by the transmittance and the
in-scattered sky light is added, both from the froxel volume
(`shade.wgsl`, so the exposure meter sees it too). At Earth's real
density the air is almost clear over the few kilometres a view spans, so
distances count `Atmosphere::aerial_distance_scale` times (default 16,
`--aerial-scale`, 0 turns it off): distant hills turn blue-grey and the
clipmap's coarser rings fade into the haze. The air is lit by the sky,
so the volume is scaled by how much sky the camera's surroundings see
(`fog::CameraSky`: 16 upward probe rays of 128 m, two re-cast a
frame and eased; 30 % of them open is full): in a sealed cave it is gone.

**Clouds** ([sky.md](sky.md), [sky-math.md](sky-math.md);
`passes/clouds.rs`, `--clouds on|off`, `sky.toml` `[clouds]`). Cumulus clouds of 2 m cubes
from 120 m up, up to 256 m tall, from an integer cloud field in core that
drifts with the prevailing wind tick by tick. A walk through the cells
after the fog (`cloud_view.wgsl`, an eighth of the pixels a frame,
reprojected) shades the point each ray enters a cloud as a volume (a
short march to the key light, scattering octaves, sky light dimmed
towards the base) and `shade.wgsl` composites it over the scene, so the
camera can fly into a cloud (fog-like) and between and above them. The
cloud shadow map (one texel per column, the metres of cloud along the
light, refilled as columns arrive or the key light turns) is what `cloud_shadow` reads: `sun_light` multiplies the
sun by it and the froxel fog its shafts (god rays through gaps). Bounce
rays that escape and reflections read the column where they cross the
layer's base (`cloud_flat`). Off, nothing is dispatched and every frame
is byte-identical to one without clouds. If the GPU's compiler refuses
the cloud pipelines, the clouds stay off with a warning.

The look pipeline can also tint the haze towards the sun, fade the
planet's ground into the horizon, and apply a sky-view gain; see
[Tone mapping, exposure and look grading](#tone-mapping-exposure-and-look-grading).

Formulas: [lighting-math.md, sun path](lighting-math.md#sun-path),
[Hillaire sky](lighting-math.md#hillaire-sky-luts) and
[clouds](sky-math.md).

## Direct light: soft sun shadows

Entry `main` (`lighting_direct.wgsl`) runs one thread per pixel. It
rebuilds the hit point from the depth and the camera ray, pushes it 0.02
voxels off the surface along the normal (`SPAWN_OFFSET_VOXELS`,
`secondary.wgsl`), and traces **one shadow ray towards a random point of
the sun disc** (`sun_light`, `lighting_sun.wgsl`; `sun_sample`,
`lighting.wgsl`). The disc's angular radius is
`RenderSettings::sun_radius_deg` (default 0.3 degrees; overlay slider
and CLI up to 10). A point half in shadow sees some rays blocked and others
not; averaged over frames, that is an exact penumbra that is sharp at
contact and soft further from the occluder.

Rays rather than shadow maps: a ray to a sampled point of the sun disc is
the physically correct estimator, and it has no shadow-map resolution
problem at 1/16 m voxels.

**LOD stepping for secondary rays.** Shadow and bounce rays start at the
clipmap level of the surface they leave and step to coarser levels as they
travel (`trace_secondary`, `secondary.wgsl`; `trace_secondary_world`,
`secondary.wgsl`). The first segment (8 voxels for sun rays, 4 for
bounce rays, `secondary.wgsl`, `lighting.wgsl`) clears the surface's own fine detail;
each later segment is twice as long, one level coarser. Distant occluders
only need coarse detail, so the coarsening costs little visible quality.
Sun rays keep fine detail longer than bounce rays because grass
blades cast visible micro shadows. The schedule is in
[lighting-math.md, LOD stepping](lighting-math.md#lod-stepping-of-secondary-rays);
the traversal itself is in [traversal.md](traversal.md).

**Rays that show the world do not step coarser.** Reflections (water,
glass, glossy materials) and the view through glass and water show the
world directly to the camera, so they take the primary rays' level
schedule from the surface on (`trace_view`, `secondary.wgsl`: each level
while the ray is within its `max_trace_distance`, never finer than the
surface's own level) instead of the light rays' cone, which goes coarse
after 4 voxels (8 for the transmitted ray) and would show a blocky world in
every mirror. Their cost is bounded by their distance limits (2048 m
reflected, 96 m transmitted), the glossy roughness cut (`[specular]
max_roughness`) and the coarse levels far out, just like primary camera
rays.

Objects cast and receive shadows like terrain: secondary rays trace the
world first, then every traced object up to the world hit
(`trace_secondary`, `secondary.wgsl`; see
[objects-physics.md](objects-physics.md)).

**Sun-ray compaction.** Many pixels of a typical view face away from the
sun, so a warp tracing its sun rays in place idles most of its lanes.
`main` therefore classifies its pixels first (sky, translucent, facing
away: stored at once) and, in a workgroup with at most 32 sun rays, queues
the rest for `main_sun`, an indirect dispatch in which every lane traces
one; denser workgroups trace in place. One atomic per workgroup reserves
its run of the sun queue and of the deferral queue (per-pixel atomics on
the shared counters are slow in lake views). The ray and the result are
the same either way.

**Leaf transmission.**
A material with `transmission` above 0 in `materials.toml` (opaque
only; `transmission_tint` colours it, white by default) lets sunlight
through: on a face turned away from the sun, `sun_light` starts its
shadow ray where the ray towards the sun leaves the face's own voxel and
returns `transmission * transmission_tint * sun * (-n.l)`, the sun the
far face receives. The ray of a transmitting surface (front or back face)
also passes up to three further transmitting voxels (the leaves in front
of a leaf), each taking its share, so a canopy's outer layers glow when
backlit and its depth stays dark. Bounce hits trace it like any direct
light (`sun_light` with the hit's material), so bounces carry it. The
pass-through loop adds register pressure to `main`, so the code is gated
behind the `TRANSMISSION` override, compiled into the lighting pipelines
only while the palette has a transmitting material
(`GpuWorld::has_transmission`, `LightingPass::set_transmission`). Tree
leaves take a default from the pack's `look.toml` `[foliage]
tree_transmission` (0 in the default pack, to save frame time in forests;
0 when absent): every opaque material flagged `foliage` and `tree`
that sets no `transmission` of its own gets it in the uploaded palette
(`GpuWorld::set_tree_transmission`; the world's palette is untouched),
so a material's own value, including 0, always wins
(`MaterialRegistry::own_transmission`).

## Indirect light: one-bounce GI

Entry `bounce` (`lighting.wgsl`) traces one cosine-weighted ray from
the surface into the hemisphere around its normal, up to `gi_distance`
(default 48 m):

- **Miss:** the ray sees `sky_without_sun` in its direction (the sky
  view table without the sun disc, whose light the sun ray already
  counts), if it escapes: `trace_escapes` (`secondary.wgsl`) follows it
  64 m further at the coarsest level, and a ray that hits something
  there sees nothing (preventing a sealed chamber wider than the ray's
  limit from filling with sky light). The light store's bake bounce (32 m) and
  a bounce hit's shadow ray (32 m) take the same test; the pixels' own
  sun rays have no limit.
- **Hit:** the ray sees the hit surface's albedo times *its* light, plus
  its emission (read live, so a light switched off is dark at once): one
  more sun shadow ray from the hit (at most 32 m long, going coarse after
  4 voxels, `BOUNCE_SHADOW_DISTANCE`), plus, only where the pixel's own
  face has no baked sky yet, `sky_ambient_clouded` at the hit times the
  hit face's baked openness (its light page entry, once it has 8
  samples) or `unknown_openness()` (0.55 times how much sky the camera's
  surroundings see).
- **The sky, baked.** The
  sky each voxel face sees is baked in its [light page](#light-pages)
  entry under a white sky (its openness and its sky transfer, the sky
  off walls and ground) and lit each frame by the sky's colour now
  (`baked_sky`, `lpage_sky`, `lighting_sun.wgsl`), so it costs no ray and
  does not flicker. Such a pixel's bounce ray carries only the sun its
  hit bounces (none at night, when the ray is not traced at all), and a
  miss adds nothing. A pixel whose face has no ready entry (no page yet,
  fewer than 15 samples, a full pool, the pages off) falls back to live
  sky tracing as above.
- **Clamp:** a sample brighter than luminance 24 is scaled down
  (`MAX_BOUNCE_LUMINANCE`, `lighting.wgsl`), so a small bright emitter
  does not leave fireflies for many frames. This loses energy near
  emitters. A light page's bounce sample clamps the emitters' light it
  brings back far lower, to luminance 1 (`PAGE_MAX_EMIT_BOUNCE`,
  `lighting_cache.wgsl`): a baked entry freezes, so one rare hit
  beside a torch flame would stay a bright face for good.

The texel's alpha stores the samples the pixel's baked sky weighs as
(0 for a pixel on its own bounce; negative: no sample this frame), which
the temporal pass reads (below). An occluded bounce returns the
dimmer surface it hits instead of the sky, so the GI darkens contact by
itself; a separate short-range AO term restores the contact darkness the
denoiser blurs away
([Tone mapping, exposure and look grading](#tone-mapping-exposure-and-look-grading)).

**Interleave.** `RenderSettings::gi_interleave` (1, 2 or 4) lets one
traced pixel stand for a 1x1, 2x1 or 2x2 block per frame. The traced
pixel rotates per frame (diagonal first for 2x2, `bounce_pixel`,
`lighting_bounce.wgsl`); the others are marked "no sample" and the temporal
pass keeps their history. Threads map to blocks, not to masked pixels, so
no GPU lanes idle. Default is 1 so indirect light settles quickly and
moving grass stays clean.

**One ray per pixel, compiled in.** The `bounce` pipelines
used with `gi_rays` 1 (the default; `GI_RAYS` override,
`passes::lighting::ONE_RAY_CONSTANT`) specialise the ray count so the
ray loop and its sums compile away, reducing register pressure with identical output.
`gi_rays` above 1 uses the general pipelines that read the count from
the frame uniform.

**GI off.** With `gi = false` (`--no-gi`) `main` writes the unoccluded
`sky_ambient` as indirect light and the bounce dispatch is skipped
(`light_direct_start` in `lighting_direct.wgsl`, `passes/lighting.rs`).

One bounce per pixel keeps the per-frame cost bounded; further bounces
come from the baked sky transfer and the emitters' baked bounce, not from
more rays per pixel. The estimator and why it is unbiased for the quantity it
targets (and where it is biased) are in
[lighting-math.md, one-sample estimators](lighting-math.md#one-sample-estimators).

## Light pages

The light nothing moving changes, baked per exposed voxel face and kept
per brick in pages, so a settled scene costs almost nothing.
`RenderSettings::light_pages` (on; `--no-light-pages` and the overlay's
"light pages" trace everything live, for comparisons; needs `gi`).
Shaders: `light_pages.wgsl` (lookups, marks, the inverse index, the
encodings; included by `cache.wgsl`, so every pass that binds the shared
buffers has them), `light_build.wgsl` (the resolve and the builds),
`light_queue.wgsl` (the sample queue, `lpage_apply_queue`),
`light_park.wgsl` (the RAM store), and the samples in
`lighting_cache.wgsl` (`cache_update`) and `emissive.wgsl`
(`cache_emissive`). Rust: `passes/light_pages` (layout, pools, passes;
`index.rs` is the CPU twin of the index maths, with its tests) and
`passes/cache` (the shared buffers, the per-frame parameters, the
allocation and readbacks, the RAM store frame by frame, the fill ring).

What a page entry holds:
- the emitters' direct light (`w1`, without flicker) and its bounce
  (`w0`);
- the dominant emitter: its offset in 4-voxel cells and its flicker
  (`w2`, beside the sample count);
- the sky the face sees under a white sky: its openness and its sky
  transfer (`w3`), plus a SWAY bit.

It holds no sun visibility and no sunlight. The
sun is traced live for every pixel from the centre of its voxel face
toward the sun's centre (`face_sun_light`), so a face has one value and
shadows are pixelated. Objects and swaying grass shadow it as they are
this frame.

Static pixels read their emitter light from the entry (`baked_emitters`), with their torches' flicker and the dynamic
objects' shadows applied per light cluster. Each frame the CPU picks up to 32 clusters
(`lights::clusters`): the 24 torches brightest at the camera (a torch is
one cluster: its head's voxels, found by walking to the head's anchor)
and, for each of the 16 dynamic objects nearest the camera, the 4
clusters brightest at it (torches within the emitter range, other
emitters gathered per 8-voxel cube within 4 m), each paired with the
object. A face takes each cluster's share of its baked light: the
cluster's unshadowed light at the face's centre over the bake's own.
- **Flicker**: the torches' shares blend their flickers (the rest of
  the light stays steady), so a wall between two torches wavers with
  both. Shares adding up past 1.25 mean a torch lights the face's side
  through rock; from there to 2 the face hands over to its dominant
  emitter's flicker, the one the bake saw.
- **Shadows**: for a paired cluster that gives the face at least 10 %
  of its light, when the segment from the face's centre to it crosses
  its object's padded box, one ray against the objects alone decides
  whether the object blocks it; a blocked cluster takes its share away
  (a share of 0.9 or more is the whole light, so the bake's own few
  percent of noise is no speckle). Where the shares pass 1.25 (a torch
  may light the face's side through rock) or the cluster alone outshines
  the bake, one ray through the static world first makes sure that
  cluster lit the face at all; like the bake's rays it passes the
  torch's own flame voxels, which past 2 m the ray meets on a coarser
  level (avoiding a hard shadow cutoff and speckle past 2 m). The baked bounce stays. A far torch's
  shadow among many darkens a face by a few percent, so those clusters are
skipped, and so is the static ray where every torch sees the face. The
shadow is hard and voxel-snapped like the bake's, a face near a moving ball never turns into a live, noisy
  estimate, and two torches cast two half shadows.

Faces trace their emitter light live with ReSTIR DI instead when either of
these holds:
- swaying foliage, or an entry the foliage stopped, is within
  `sway_shadow_near` (16 m);
- the held torch reaches them.

While its entry is still baking, a face cross-fades: below 32
samples it shows ReSTIR DI's live light and none of its baked bounce;
from 32 to 128 samples the bake's share rises on a smoothstep
(`LPAGE_SETTLE_FROM`, `LPAGE_SETTLE_TO`) for both its own light and its
bounce, DI estimating the rest of the list lights' light (its target
scales them by the share the bake does not give); from 128 the bake
alone shows and nothing is traced. The live light is clean because
DI aims each list light at its centre, the point the bake aims at (hard
shadows, no penumbra noise; the held light keeps its soft one), and
because the list is drawn by nearness to the camera as well as power
(below): drawn by power alone, a torch among the tens of thousands of
lava voxels under the spawn would be among a pixel's candidates so
rarely that a fresh face would stay a speckle until temporal reuse
caught up. Inside the held torch's reach the same scaled target keeps DI
from adding the list lights on top of their bake.

**Faces of dynamic objects:** a pixel
on a dynamic object traces its emitter light in face mode. It shades its
voxel face's centre with its own random numbers, candidates and
reservoir, so every pixel of the face estimates the same light, and
pass `face_emitters` (`face_light.wgsl`, before the temporal pass) gives
each object pixel the mean of its face's pixels: a face covering 100
pixels has 100 samples a frame behind it.

The sky a face sees is its entry's openness times this frame's six-face
sky cube (`sky_ambient_clouded`), plus its transfer times the cube's top
face; only the sun's bounce is live
([Indirect light](#indirect-light-one-bounce-gi)).

Page samples (`cache_update` together with `cache_emissive`) take no sun
ray. Each traces `LPAGE_BOUNCE_RAYS` (2) bounces through the static world
(`page_bounce_sample`), plus 8 RIS emitter candidates.

Edits reopen entries with capped sample counts: the resolve lists the
pages an event touches (`lpage_list_reopen`) and `lpage_reopen_lines`
reopens their entries, a workgroup a page and a thread an entry.
The page reopens whole for a change within 2 m plus a brick, an emitter
change within 16 m, or a change above it within a 45° cone and 32 m.
Otherwise a change within 16 m reopens only the entries whose line to
their dominant emitter it touches.

**Swaying foliage.** The pages describe the world at rest, never the
mirror as the sway last rewrote it. The exposure pass reads each
place's rest voxel: a still voxel is the mirror's; where the sway may
have rewritten (a pool brick of levels 0 and 1 while it runs) it is the
sway voxel the mirror shows its own brick column's shift away
(`sway_shown`; receiving bricks hold nothing at rest). A lookup of a
swaying voxel (a pixel's face, a bounce hit, the AO, the emitters) goes
to its rest place through the shift of its own column, then of the eight
around it (`lpage_find_shown` in `light_sway.wgsl`, the rewrite's source
order), and a swaying face's samples trace from where it is shown
(`sway_shown_voxel`). So a leaf keeps its baked sky wherever the wind
takes it. Faces only the wind exposes (a crown's inside, leaves that
met) have no rest entry and are lit live. With the sway off the frames
are the same bytes.

**Structure.**

- *Directory, two levels.* A word per level table entry points at a
  *chunk directory* (or none; the entries are those of the traced boxes,
  `lpage_table_entry`: with level 0's simulation margin the keys
  are the slots a table of the box alone would have, so the margin
  changes no key, page or sample); a chunk directory holds one word per brick
  of its chunk: no page yet, no exposed face ("light level 0": nothing
  stored), pool full (retried every 64 frames), or a page index. Chunk
  directories come from a pool (one per 16 pages) and are made, at most 256 a frame, for the mixed chunks rays
  touch, in table order by one workgroup; they go when their table entry
  no longer holds their chunk (the window moved, the chunk went uniform,
  empty or unloaded). Uniform and empty chunks, and objects, have no
  pages. A flat directory per table entry would be mostly empty, and one
  per chunk pool slot would follow the order streaming finishes, so the
  builds would differ from run to run.
- *Page.* A header of 176 words: the owner (chunk directory, level, brick,
  chunk coordinate, block count), the exposure index (six 512-bit masks,
  one per face direction in `cache_face` order, of the voxels whose face
  on that side is exposed; the running count of exposed faces before each
  mask word, 16 bits each) and the table of its entry blocks (64 entries
  each, at most 24: a 3D checkerboard has 1536 exposed faces). A face's
  entry is `prefix[face][word] + popcount(mask & below(bit))`: one mask
  word and one prefix. *Exposed* means an opaque voxel next to a voxel
  that is empty or translucent (the bed under water), or a translucent
  voxel next to air.
- *Entry, 16 bytes* (one vec4; layout in the `light_pages.wgsl` header): [0] the emitters' light bounced to the
  face, RGB9E5; [1] the emitters' own light, RGB9E5 (both without
  flicker, which readers apply); [2] the dominant emitter (its 4-voxel
  cell less the face's, whether it flickers and is known) and the exact
  sample count (8 bits); [3] the sky transfer (sqrt-coded, 7 bits a
  channel), the openness (the share of the bounce rays that escape),
  the SWAY bit; the baked AO rides in the spare top bits of words 1 to
  3. The sky's colour, the torches' flicker and the movers' shadows are
  applied at lookup.
- *Storage.* Headers and blocks sit in the shared data buffer (binding
  49, `cache_data`), the directories, requests, bitmaps and work words in
  the shared word buffer (binding 48): the pages add no binding, so the
  ray-query lighting layout stays within Metal's 29-buffer limit. The regions
  are allocated when the pages are first switched on; until then nothing
  is spent.
- *Build* (lazy, on the GPU). A camera ray's lookup (a pixel's own face,
  a bounce hit) that finds no chunk directory or no page asks for one (a
  request bit; the chunk's owner is written for the directory's
  allocation). Sample rays only read: if they asked too, bounces of
  bounces would build pages for everything in reach and fill the pool. A request also sets a flag word, and the upkeep plans its
  own work: one-workgroup passes write the indirect dispatch
  arguments of the others into the shared argument buffer, so the
  compaction runs only when a camera ray asked, the builds only for what
  it compacted, the queue only over the blocks in use. The request bits
  are compacted in directory order into the build list (at most
  `light_page_builds`, default 1024, a frame); one 256-thread workgroup
  per brick classes its voxels with their neighbours and writes the face
  masks and prefixes; one workgroup gives every brick its page rank and
  block ranks (prefix sums over the free bits of the pools, per 256
  segments); a pass finds those free bits and another writes the header,
  zeroes the entries and points the directory at the page. Everything is
  ordered by the directory, so the same frames build the same pages at
  the same places every run (`gpu_light_pages` checks it).
- *Lifetime.* At the start of each frame `lpage_resolve` frees the chunk
  directories and pages whose table entry no longer holds their chunk and
  the pages of this frame's changed bricks (edits, the tick simulation;
  their neighbours keep theirs and are reopened, see below), with
  their blocks. Under pool pressure (less than an eighth of the pages or
  blocks free) it also frees pages no camera ray used for 600 frames
  (each camera lookup stamps its page). A history reset or a
  changed-brick overflow empties everything. The resolve walks only the
  pages up to the highest in use (pages and blocks are handed out lowest
  first) and the chunk directories while any exist: with no page at all
  it dispatches nothing.
- *Samples.* A camera ray that uses a face whose entry has anything left
  to converge marks it: class 2 while the entry is not ready yet (fewer
  than 15 samples: its pixels still trace their own sky, a miss lit as the
  entry will light it, the ambient at the face's normal rather than the
  ray's own direction, and a hit as a light page sample sees it, so the
  light does not step at ready), settling while
  it has fewer than 64 (ready, still visibly noisy), class 1 after.
  The queue (`lpage_queue_*`) takes class 2, then settling, then class 1,
  then class 3
  (the live entries of 512 blocks a frame, a slow sweep),
  per group of 256 blocks in an order rotating with the frame, up to
  `light_refresh` (default 262144) items, and writes the queue's length
  and the samples' dispatch arguments. One thread per item traces
  `LPAGE_BOUNCE_RAYS` (2) bounces through the static world from the
  entry's stratified face point (`cache_update`: the emitters' bounce,
  the sky transfer, the openness, the AO), `cache_emissive` draws one
  emitter of the light list by RIS over 8 candidates and traces from the
  face's centre to the light's centre (hard, voxel-snapped shadows), and
  `lpage_apply_queue` folds the samples in. Converged entries take no
  ray (a sweep item finds them frozen).
- *Lookups.* Static pixels read their face's emitter light
  (`baked_emitters`), sky (`baked_sky`) and AO (the `ao` entry) once the
  entry is ready (15 samples, `lpage_ready`), and cross-fade from ReSTIR
  DI's live light while it bakes (above). A bounce sample's hit reads the
  hit face's entry from 2 samples (`page_bounce_sample`); a bounce ray's
  hit reads its openness from 8. The `pages` debug view shows a face's
  baked light.
- *Pool and fallback.* `light_pool_mb` (0: automatic, 1 GiB or half of
  the GPU's largest storage binding, whichever is smaller; shrunk
  until both shared buffers fit one binding) sizes the pages, the blocks
  (three per page) and the chunk directories (one per 16 pages). A full pool leaves the brick without a page (its pixels
  trace their light live: never black, never a crash) and the brick asks
  again 64 frames later. A pool that does not fit in GPU memory is not
  shrunk automatically or retried in the background: the pages stay off, the lighting runs as
  with `light_pages` off, and the HUD and the settings say to lower the
  view distance or the light pool (`MemoryWarning::LightPool`); the
  regions are made once the settings ask for others.
- *Vendors.* Pure compute: 32-bit atomics, workgroups of 64 and 256
  threads, at most 5.4 KB of workgroup memory, no subgroup operations,
  no wave-size assumption, indirect dispatches (core wgpu, every
  backend); the same code runs on Vulkan (NVIDIA, AMD, Intel), DX12 and
  Metal.
**Converge once, then freeze.** An entry converges once
and is then frozen: no refresh at all, so a static face's light never
changes until an event (above) reopens it. Its light averages
`light_samples` (255, `--light-samples N`) samples; sample k takes point
k of a 4D Kronecker sequence shifted per entry for its face point and
its bounce directions, so the samples are stratified. A reopened entry
keeps its light at 8 samples (the old value weighs as 8, so readers keep
reading it) and climbs back to the freeze count.

**Faster convergence after edits and movement.**

- *Several samples a frame* (`RenderSettings::light_batch` 8,
  `--light-batch N`). The queue scan picks k = min(`light_batch`,
  `light_refresh` / queued entries) for the frame and queues every
  converging entry k times back to back. Entries not ready yet (class 2)
  take their share first, k2 = min(`light_batch`, `light_refresh` /
  their number), settling entries take theirs from what is left the same
  way, and the rest share the remainder (`queue_batches`): a newly
  visible face reaches ready in about 2 frames. Item j of an
  entry's run takes point count + j of its stratified sequence, traces
  no ray for a term that sample would find frozen, and the run's first
  item folds the k samples in order in `lpage_apply_queue`
  (`lpage_apply_run`). The stored values' dithers are drawn from the
  entry and its sample counts, not the frame, so the same samples fold
  to the same bytes whenever they come.
- *Kept neighbours.* Only the changed bricks' own pages start again from
  zero (the frame's changed list; a list at its 256 cap frees the whole
  changed-brick set). A neighbour in the set keeps its page, is reopened
  by the 2 m rule (its light at 8 samples) and asks for a re-exposure:
  `lpage_expose` compares its new face masks with the page's; when they
  differ, `lpage_fill` builds a new page, copies the entries of the faces
  both hold, starts the newly exposed ones from zero and frees the old
  page (a full pool keeps the old one). A changed brick's and its
  neighbours' "no exposed face" marks also reset to "no page yet", so
  newly exposed faces receive a page.
- *Stepped light* (`light_levels`, `--light-levels N`, 0 off, the
  default). A stylised look option: `shade.wgsl` quantises the light on
  a surface (direct plus indirect, before the albedo) into N brightness
  steps of its exposed luminance, keeping its colour.

**Pool sizing, seeding, and RAM backing store.**

- *The warm-up weighs one* (`LPAGE_WARMUP` 8 in `light_pages.wgsl`,
  `lpage_apply`). An entry's first 8 samples (its first frame's batch)
  count together as one sample once it has more
  ([lighting-math "Static bake"](lighting-math.md#light-pages)). Their
  bounce rays hit faces built in the same frames, which have no light
  yet, so their sky transfer falls back to the openness guess; capping
  their combined weight prevents newly revealed canopy faces from
  staying too bright while settling. A seeded or reopened entry starts
  at 8 samples (`LPAGE_REOPEN_SAMPLES`), so its seed or pre-edit light
  counts as one sample from its first new sample too.
- *Seeded entries.* A pass after `lpage_fill` (`lpage_seed`, a dispatch
  apart so the pages it reads are whole) gives each new entry without
  samples the indirect and emitter light and the openness of the next
  coarser level's entry covering it (the voxel at half the coordinates,
  the same face), weighted as 8 samples. A source needs more than 8
  samples, so an entry seeded in the pass never seeds another. Seeding does not change converged frames. `--light-report N` logs seeded counts.
- *Baked light kept in RAM* (`light_park_mb` 2048, `--light-park-mb N`,
  0 off; Rust `passes/light_pages/park.rs` and `passes/cache/park.rs`,
  WGSL `light_park.wgsl`). On a frame where a level window moved (and
  every 16th), `lpage_resolve` copies each page it frees for leaving the
  window, or for pool pressure (which then waits for such a frame), into
  a 4 MiB park slot: key, the 112 header words that fix the entry order
  (face masks, per-voxel side mask and prefixes), and entries. A changed
  brick's page is not parked. The frame copies the slot to a mapped
  buffer and the CPU reads it exactly four frames later (waiting if the
  GPU is that far behind, so restores never depend on timing) into a
  store keyed by level, chunk and brick (unpacked on a work-pool worker
  as soon as the map lands), with an LRU byte budget (pages with no
  entry at 8 samples are not kept). Each frame's changed bricks and
  their 26 neighbours leave the store (and changes accumulated while a
  slot was in flight are applied once on readback), found by marking
  them in a bitmap over their box and removing each marked chunk's pages
  as one range of the store's and the table's trees; a changed-brick
  overflow empties it. When a chunk comes back into its level's window
  its pages go to the GPU restore table (65536 slots, linear probing, a
  64 MiB arena as a ring, 2 MiB uploaded a frame). `lpage_seed` looks a
  new page up first: if entry count and all 112 header words match, it
  restores the entries (and removes the slot), capping counts if
  emitters changed since parking. Light is pure presentation: none of
  this enters world state, saves, hashes or recordings.
- *Pool fill telemetry* (`passes/cache/fill.rs`, `Renderer::light_fill`).
  Each frame copies the pages' first eight work words into a
  three-buffer readback ring read whenever a copy has landed without
  blocking. "FULL" shows for 120 frames after a frame left a brick
  unbuilt for want of room. The overlay prints page/block fill and RAM
  store usage against budget.
- *Freeze count 255* (`light_samples`, `--light-samples N`). Freezing
  earlier (at 32, 64 or 128 samples) leaves visible voxel-to-voxel
  residual noise on flat walls without reducing the first frames'
  warm-up noise.

**Configure or replace.** `RenderSettings::light_pages`; the pool
(`light_pool_mb`), build (`light_page_builds`) and sample
(`light_refresh`) budgets, the bake (`light_batch`, `light_samples`),
the RAM store (`light_park_mb`) and the stepped look (`light_levels`)
are settings with CLI flags. A game that wants another light store
replaces the lookups in `light_pages.wgsl` (`lpage_find`, `lpage_entry`,
`baked_emitters` in `emissive.wgsl`, `baked_sky` in `lighting_sun.wgsl`)
and the sample addressing; [extending.md](extending.md) "Replace the
light store".

## Translucent surfaces and tinted light

Implemented in `translucent.wgsl`, `caustics.wgsl` (caustics on surfaces
under water, [water.md](water.md)), the `TRACE_TRANSLUCENT` variants of the
tracing passes and of the temporal pass.

Water, glass, ice and stained glass are one class of material (the
`translucent` flag and its optics in `materials.toml`: `tint`,
`absorption`, `ior`, `reflectance`, ARCHITECTURE §4.6). Everything below
exists only in the pipeline variants the renderer binds while the GPU
mirror holds a translucent voxel; a world without any renders the same
bytes at the same cost.

- **Tinted shadows and bounce light.** Sun shadow rays and bounce
  rays (camera pixels' and the light pages') cross translucent voxels
  instead of stopping at them ([traversal.md §10a](traversal.md#10a-translucent-voxels-trace_translucent))
  and multiply what they carry by the transmittance `exp(-optical depth)`
  of what they crossed: a lake bed gets sunlight dimmed and turned
  blue-green by the water above it, the floor behind stained glass gets
  red, green or blue light, and so does the bounce light around it.
- **Scenes that show coloured light** (GPU test
  `gpu_glass::stained_glass_tints_floor_and_fog`). A one-voxel red pane in
  a sunlit wall turns the floor behind it red, and the froxels in the beam
  scatter red. For vivid stained-glass beams, use panes **one voxel thick**
  (`stained_glass_*`, translucent class; every voxel of glass multiplies
  its tint once more), in an opening through an opaque wall or roof so the
  rest of the room is in shade, facing the sun, onto a light floor or wall
  (`white_stone`), with haze dense enough to see and `[fog] sky_occlusion`
  keeping the room's air dark. A pane passes its tint regardless of which
  clipmap level the shadow ray crosses it at.
- **Translucent pixels.** The primary pass stops at a translucent surface
  and stores it with a white albedo and its voxel face's normal (water's
  surface with its own smooth normal, from the waves or moving
  surface). The lighting pass shades such a pixel whole
  and writes it to the direct texture:
  - Schlick Fresnel with the material's `reflectance`;
  - one reflection ray, with the sun disc on a miss (sun glints; capped at
    luminance 64) and the sun and sky ambient at a hit; water it meets
    is shaded as water (see below);
  - one transmitted ray that crosses translucent voxels: refracted by
    Snell's law for liquids, straight for solids (a pane bends light in and
    out again); at its hit, the hit's own sun shadow ray (sharp shadows on
    a lake bed) plus the sky ambient estimate (`unknown_openness`);
    through a pane, water beyond shows its surface (see below);
  - the medium's single scattering of ambient light,
    `body x (1 - T_s)` with `T_s = exp(-scattering x path)`: the milky
    blue-teal of water (the scattering is also part of the extinction,
    so a bed fades within 2-3 m); clear glass scatters nothing;
  - on a voxel of moving water, its particles' foam (G-buffer albedo
    alpha, 1 - foam; lighting binding 10), blended as the material's
    `foam` colour ([water.md](water.md)). White water (foam at
    least half) is lit on the voxel's own face like a transmitted hit
    (the sky ambient, and the sun through a shadow ray) in place of the transmitted ray, which it hides; thinner
    foam by the sky and the unshadowed sun on that face. The pass has one sun ray call
    site: a second one costs the object variant of the lighting pass
    registers.
- **Moving water and still-water waves** ([water.md](water.md#rendering)).
  The primary pass draws still water's surface as a height over its
  columns with a smooth normal (ocean waves, ripple rings, river flow),
  and moving water from the simulation's pages: a smooth surface over
  the columns and slabs along a waterfall's arc. Driven by presentation
  time, this geometry is not written back to world voxels, so shadow,
  bounce and cache rays see still water flat at its rest level and
  moving water casts no separate shadow (sunlight on the bed under it is
  dimmed by depth).
  A trough's floor carries the voxels of world water over it in the
  albedo's alpha (`TROUGH_ALBEDO_ALPHA`; on a fall's piece, the voxels
  of it the view runs through), and its reflection starts over them. A
  still surface's side face (a wave's side) is not traced through: it
  looks into an optical depth of 4 of its own water (`TRANSMIT_DEPTH`;
  past it under 2 % shows; a top face's ray
  still reaches the bed, so deep water stays dark).
- **Water met by a second ray** (`water_view.wgsl`,
  [water.md](water.md), [water-math.md](water-math.md)).
  The reflection rays (off water and glass here, off a glossy floor in
  `reflect.wgsl`) and the ray through a pane pass their hit through
  `view_water`: a liquid's up face takes the waves' normal and foam at
  that column (the wave maps; the face stays at the rest level), and in
  the pipelines built with `WATER_VOXELS` (the `specular` entry's and
  the deferred translucent entry's variants `specular_water` and
  `deferred_water`, run only while there is moving water) the moving
  water's surface or a fall's piece before the hit is met by the
  primary pass's walk. A water hit is shaded as water without a further
  ray (`view_water_light`: Fresnel at that normal, the clouded sky in
  the mirrored direction, the hit's own light for the rest, white where
  it foams). The rays that cross translucent voxels (through a pane, off
  a glossy floor) go through still water to its bed; `view_through` puts
  the surface they crossed back from the trace's note of the first
  liquid entered from the air (`TRACE_LIQUID_ENTRY`, set for every
  lighting pipeline): the bed's light takes the water's tint and body
  colour and shares with the mirrored sky by Fresnel. Limits: a reflected
  water hit casts no reflection ray of its own, and moving water casts no
  shadow.
- **Spray** (`passes/spray.rs`, `spray.wgsl`, timer slot
  `spray`). Presentation-only particles (voxel remnants, fire flames,
  and GPU water drops; colour slots: 4,096 CPU points, 256 for the
  flame ramp, and up to 40,960 drops) are lit once each (sky ambient and
  one sun shadow ray, in their own colour; flames emit their own) and
  drawn after the primary pass as boxes (a ray-box test per pixel, at
  most 128 pixels a side) into a per-pixel `u32` depth buffer
  (`atomicMax` of inverted distance bits: no 64-bit or texture atomics,
  Metal-safe) and an index buffer; the composite pass draws the winners
  over the image. Nothing runs while there is no spray.
- **Under water.** A camera inside a translucent voxel sees through it:
  the primary ray re-traces crossing translucent voxels and the pixel's
  albedo is multiplied by the transmittance. A camera in the air of a
  wave's trough, in voxels the world holds as water, is not under water
  ([water.md](water.md)).
- **Denoising.** Translucent pixels keep a short history (at least half of
  each frame's new light): a reflection does not move with the surface's
  motion vectors, so a long history would smear it. They bypass the
  à-trous filter and never serve as a neighbour (their geometry texel is
  a marker the filter reads as sky).
- **Deferred translucency.** The crossing walk and translucent shading
  roughly double register usage in `main` and `bounce`, halving
  occupancy for all pixels even when only pixels near water need them.
  In a world with translucent voxels those two entries therefore run the
  plain variant with `DEFER_TRANSLUCENT`: a translucent pixel, or a ray
  whose walk stops at a translucent voxel, appends its pixel to a queue
  and stops; after both, one `deferred` indirect dispatch (the same code
  with `TRACE_TRANSLUCENT`) lights both queues (`passes::lighting::defer`).
  On Metal it splits into `deferred_direct` and `deferred_bounce` to
  avoid a Metal shader-compiler crash on the combined kernel, and any
  driver that rejects a deferral variant falls back to the superset
  pipeline. The crossing walk equals the plain walk up to the first
  translucent voxel, producing identical frames at a lower cost.
- **Cost:** see [Cost](#cost).

The formulas are in
[lighting-math.md, Translucent optics](lighting-math.md#translucent-optics-fresnel-snell-beer-lambert)
and [water-math.md §15](water-math.md#15-optics).

## Random numbers: blue noise and R2

`sample2(pixel, dim)` (`lighting.wgsl`) is the one source of per-pixel,
per-frame random numbers for lighting. Across the screen it reads a 64x64
**blue-noise** map, generated at startup with Ulichney's void-and-cluster
method (`crates/lithium-render/src/blue_noise.rs`). Across frames it shifts that value by the **R2
low-discrepancy sequence** (a Cranley-Patterson rotation), so each pixel's
samples also spread evenly over time. Each sampling decision uses its own
dimension `dim`: 0 for the sun ray, then 1 and 2 (plus 2 per extra ray) for
the bounce direction and the bounce-hit shadow ray.

Why blue noise: its error is high-frequency, and the à-trous filter removes
high-frequency noise far better than white noise of the same variance. Why
R2 rather than a per-frame random offset: R2 points fill [0,1)² evenly for
every prefix, so short histories converge faster. The sequence is a pure
function of pixel, frame and dimension, so a frame's samples can be
replayed. Details in
[lighting-math.md, sampling](lighting-math.md#sample-generation-blue-noise-and-r2).

The PCG hash (`pcg_hash`, `hash3i` in `common.wgsl`) remains
for non-lighting randomness: colour variation and the composite dither.

## Surface colour: albedo, variation, emission

`surface_albedo` (`material.wgsl`) is shared by the primary pass
(G-buffer albedo) and the bounce hit, so both see the same colour. It
takes the palette albedo and varies its brightness by up to ±8 % per voxel,
plus a slight yellow-to-blue-green hue shift on foliage and on materials
flagged `hue_shift` (such as `grass` in the default pack), scaled
by `RenderSettings::color_variation` and the material's `variation`.
The amounts are data-driven (`look.toml` `[variation]` `value` 0.08,
`hue` 0.10), and grass and foliage add a second hue shift shared by a
cluster of voxels (`cluster_hue` 0.04 over `cluster_voxels` 4) so clumps
of grass and leaf clusters read with cohesive natural colour variation. The variation hashes the level 0
voxel at the voxel's min corner, so a coarse voxel takes the colour of one
fine voxel it covers and the pattern does not reshuffle at LOD
transitions. Objects keep the pattern they had in the world because hits
report object voxels offset by `ObjectState::voxel_origin`
([objects-physics.md](objects-physics.md)).

**Emission.** A material's `emission` (`GpuMaterial`,
`crates/lithium-core/src/materials/look.rs`) is added in the composite for
pixels that see it, and at bounce hits for pixels it lights. Emitters light other
surfaces only when a bounce ray happens to hit them, so small emitters are
noisy, and the luminance clamp caps their contribution. ReSTIR DI
lights pixels from the emissive voxels of the level 0 window directly
([below](#restir-di-for-emissive-voxels)), every cache sample draws one
emitter too, and light pages converge that emitter light per face
([Light pages](#light-pages)). The material table also carries
`roughness` and `metallic` for specular reflections.

**Bright emitters.**
Some materials emit far
more than they could reflect: their brightest emitted channel is at least
`BRIGHT_EMISSION` (16) times their brightest albedo channel, so a flame
of albedo 0 qualifies (`bright_emitter` in `common.wgsl`, with a Rust
twin in `settings.rs`). Such a material is lit by its own light alone,
and its pixels trace nothing:
- no sun (`main`, `main_full`);
- no bounce (`bounce` stores 0);
- no emitter light (`emissive_di`);
- no AO.

In the default pack only the torch flames qualify. Lava and the glow blocks
reflect what lands on them and are lit as usual.

## Denoising: temporal accumulation

Entry `temporal` (`denoise.wgsl`, a reduced SVGF after Schied et al.
2017) gives every pixel a running
average of its own past light:

1. **Reproject.** The motion vector says where this pixel's surface point
   was on screen last frame. The pass reads the four last-frame pixels
   around that position (a bilinear 2x2 footprint).
2. **Reject.** A tap is used only if its stored depth matches the distance
   the previous camera saw this point at (within 2 voxels of the pixel's
   level plus 1 % of the distance) and its normal agrees (dot product at
   least 0.9). A disoccluded pixel, newly visible this frame, finds no
   valid tap.
3. **Search the 3x3.** When no tap of the 2x2 passes, the
   pass tries the 3x3 pixels around the reprojected position with the
   same test (SVGF's rule for thin geometry): a grass blade that slid by
   a pixel finds its history again. That history belongs to a
   neighbouring point of the same surface, close enough for smooth
   indirect light but not for direct light, whose shadow edges it would
   smear; direct light restarts there. Direct and indirect therefore keep
   separate history lengths.
4. **Blend.** New light is mixed in with weight `1 / history length` until
   that falls to `temporal_alpha_min` (default 0.05), after which the pixel
   is an exponential moving average over roughly the last 20 frames.
   Indirect light uses the same time constant but scales its weight by the
   interleave, and keeps its history unchanged in frames without a sample.
   A pixel whose baked sky is a face still settling takes at least
   `BAKE_LAG / n` of the new light (`n` the samples its entry weighs as,
   the raw indirect's alpha; `BAKE_LAG` 2): the entry's value moves as it
   converges and history at the floor lagged it by tens of frames
   (preventing history lag during fast flight while keeping settled
   frames unchanged). A face past 47 samples is under the floor:
   settled frames unchanged.
   Direct light is shown unblended where it is exact: a settled face's
   bake alone (the emissive pass's alpha 2) and the sun, one ray a face.
   Averaged, a torch's flicker would show at about a quarter of its swing.
5. **Moments and noise.** The pass also tracks the mean and mean square of
   the indirect luminance; their difference is the noise of one sample.
   Below 4 samples that estimate is unreliable, so a spatial one replaces
   it: the spread of this frame's samples in the 4x4 block around the
   pixel at its distance (from the mip chain below). The
   noise handed to the spatial filter is that of the *accumulated* light,
   one sample's divided by the number of samples it averages, so the
   filter's brightness test tightens as the history grows: converged grass
   keeps the dark crevices between its blades, young pixels still blur.
6. **Unsampled pixels.** A pixel with neither a sample this frame
   (`gi_interleave` above 1) nor history starts from the mean of this
   frame's samples around it at its distance.

**The history mip chain.** Before the temporal dispatch, in
the same timed pass, `history_mip.wgsl` reduces this frame's raw indirect
light into three levels of 2x2, 4x4 and 8x8 pixel blocks (4, 16 and 64
samples), each with the mean distance of its samples, skipping sky and
unsampled pixels. One dispatch does all three levels in workgroup memory.
The temporal pass reads it for the unsampled-pixel fill (coarsest level
whose distance matches within 2 %) and for the spatial noise estimate
(level 2). The chain is not blended into pixels younger than 4 frames (as ReBLUR
does): a freshly disoccluded grass pixel is usually a crevice darker than
its neighbourhood, so a local mean would brighten it.

**Render-origin shift.** Streaming moves the render origin by a chunk
whenever the level 0 window recentres. The camera uniform expresses both
the current and the previous camera position relative to the *current*
origin, and all matrices are camera-centred, so the shift never appears as
motion and reprojection needs nothing extra (`primary.wgsl`,
`crates/lithium-render/src/camera.rs`). Moving objects reproject
through their own previous transform (`hit_prev_point`,
`trace.wgsl`).

**History reset.** `Renderer::reset_history` drops all history on the
next frame. The app calls it after loading a save; a resize does it too.
Brush edits do not need it: depth and normal rejection drop the history of
exactly the pixels an edit changes.

The blend, the moment estimate and the noise rules are in
[lighting-math.md, temporal accumulation](lighting-math.md#temporal-accumulation).

### Lighting checker

Set with `--lighting 1/2`, `RenderSettings::lighting_checker`, the machine
setting `lighting_checker` or the overlay's and settings' "lighting" slider
(1/4, 1/2, 1).
The lighting checker lights every other internal pixel in a fixed
pattern: the lighting passes run in a compact image half as wide,
lighting pixel $p$ being internal pixel $(2p_x + (p_y \bmod 2), p_y)$.
The primary pass traces every pixel and also writes the checker's
G-buffer (`FRAME_FLAG_LIGHT_CHECKER`). The lighting frame keeps the
internal camera, and `frame.wgsl` maps its pixels (`view_pixel`,
`pixel_uv`, `uv_pixel`, `history_tap` for the temporal pass's bilinear
history, row by row; `FRAME_FLAG_CHECKER_SPACE`); the à-trous taps
rebuild their rays from the true camera offsets. The upsample
(`upsample_checker`) passes a traced pixel's light through and fills an
untraced one from its four neighbours, all traced, weighted by surface
match like the 2x2 upsample.

## Half-resolution lighting

On by default (`--lighting-scale 0.5`,
`RenderSettings::lighting_scale`, machine setting `lighting_scale`,
overlay checkbox "half-resolution lighting"). At 0.5 the primary pass and
the G-buffer stay at the internal resolution (sharp voxel edges, albedo,
emission, fog, clouds, exposure, bloom and TAA all at full size) and the
whole lighting side, rows 2 to 4 of the table above plus the specular
pass, runs on a second `GBuffer` of half the internal size per axis
(`passes/light_res.rs`, `LightRes`).

The lighting shaders are unchanged. They are bound with a second frame
group whose `FrameUniform.internal_size` is the lighting size and whose
camera is `CameraUniform::for_lighting`: an affine map from the lighting
image's NDC to the internal one is folded into `view_proj`,
`inv_view_proj` and `prev_view_proj`, so `camera_ray_dir(lp)` at
lighting pixel `lp` is exactly the ray of internal pixel `2 * lp` (the
top-left pixel of its 2x2 block) and every reprojection lands in
lighting pixels. The primary pass writes that pixel's depth, normal,
material, level, albedo and motion (rescaled to lighting uv) into the
lighting G-buffer as well as its own (`FRAME_FLAG_LIGHT_HALF`, bindings
10-13); the lighting, temporal and à-trous passes then
light, accumulate and filter a quarter of the pixels. `upsample`, after
the specular pass, writes the internal-size finals: per internal pixel
the 3x3 lighting pixels around it, each weighted by a tent over its
distance, its normal agreement, its distance from this pixel's plane and
whether it is the same material (translucent and opaque never mix); a
pixel no neighbour matches (a blade thinner than a lighting pixel) takes
its best match alone. Each 8x8 tile of internal pixels loads the 6x6
lighting pixels it needs into workgroup memory once (about 3 KB), and
only the texels the composite reads are written: none for sky,
specular only for glossy surfaces while the specular pass runs, AO only
while AO is on. Formulas: [lighting-math.md, half-resolution
lighting](lighting-math.md#half-resolution-lighting).

The debug views of raw and history light show the lighting pixel of each
internal pixel. The lighting checker takes precedence over the scale.
AO (its ray in `lighting_ao.wgsl` `ao` and the
`ao_resolve` accumulation) is part of the lighting side and runs at the
lighting size too. Memory:
the lighting G-buffer is a full `GBuffer` at a quarter of the pixels
(its fog, bloom and TAA targets unused), about a quarter more G-buffer
memory.

**Full-resolution sun** (`RenderSettings::full_res_direct`,
`--full-res-direct on|off`, the Video settings' and overlay's
"full-resolution sun"; off by default). While lighting runs at
0.5, `main_full` in `lighting_direct.wgsl` traces the face sun
(`face_sun_light`) of every internal pixel. It is bound with the
internal frame group and a second lighting bind group over the internal
G-buffer (`LightingPass::full_group`), and dispatched in the lighting
pass after `main_sun`. It writes the internal G-buffer's raw direct
texture, which half-resolution lighting otherwise leaves unused.

Under `FRAME_FLAG_DIRECT_FULL`:
- the temporal pass leaves the sun out of the direct light it
  accumulates, so only the emitters' light is filtered;
- `upsample` adds the internal sun after its weights. The sun is one
  deterministic value per voxel face, so it needs no filter, and shadow
  edges are as sharp as the image;
- the half-resolution `main` traces the sun only for glossy pixels,
  because `specular.wgsl` reads it as their shadow.

### Image filters

- Quarter lighting's upsample (`upsample`) also weighs each lighting
  pixel by how close its light is to that of the pixel's own lighting
  pixel (when that one lies on the pixel's surface), so a shadow or
  contact edge, or a one-pixel dark gap between voxels, is not blended
  across.
- The lighting checker's fill (`upsample_checker`) weighs the
  horizontal and the vertical pair of an untraced pixel's neighbours by
  how much the light changes across the other pair, so the pair along an
  edge counts more (edge-directed interpolation); thin dark lines lose
  the checker zipper.
- TAA's Catmull-Rom history and the sharpen at every scale: see TAA
  below. Its strength (`taau_sharpen`, 0.25) is a machine setting, the
  Video settings' "sharpness".

## Denoising: the à-trous filter

Entry `atrous` runs up to four times (`atrous_iterations`, default 4) over
the accumulated indirect light, with taps 1, 2, 4 and 8 pixels apart. Each
pass is a 3x3 blur whose weights drop where:

- the neighbour has a **different normal** (exact equality of the packed
  normal: voxel faces are axis-aligned, so equal faces have equal bits);
- the neighbour lies **off this pixel's plane** by more than about 1.5
  voxels plus one pixel footprint per unit of step;
- the neighbour's **brightness differs** by more than about 4 standard
  deviations of this pixel's noise (the noise of the accumulated light
  from the temporal pass, pre-blurred over 3x3 in the first pass).

The first iteration also smooths the *direct* light of pixels with fewer
than 4 frames of direct history, with the geometric weights only. Each
iteration also carries the noise estimate forward, so later iterations
stop at the right level. The output goes to `indirect_final` and
`direct_final`.

**History feedback.** The first iteration also writes the
indirect history the next frame reprojects (`indirect_feedback`): for
foliage pixels (`FLAG_FOLIAGE`, carried in the geometry texel) with fewer
than 8 frames of history, its own filtered result (SVGF's "feed back the
first iteration"); for everything else, the unfiltered temporal result,
so non-foliage pixels are unchanged by it.

**Foliage edge stopping (opt-in).** With
`RenderSettings::foliage_filter` (`--foliage-filter`, overlay checkbox),
foliage pixels drop the plane test and instead blend with foliage
neighbours facing the same way whose distance is within 5 % of theirs:
parallel blades at one distance share their light, so moving grass is
smoother. It is off by default because it also flattens grass at rest: it
lifts the dark crevices between blades, and measured against a
ground-truth render it was worse in motion too.
Direct light always keeps the plane rule, so blade micro shadows stay
sharp.

Four 3x3 passes with taps 1, 2, 4 and 8 apart reach a 31-pixel footprint,
as three 5x5 passes would, at lower cost. The kernel, the edge-stopping weights and the variance propagation are
in [lighting-math.md, the à-trous filter](lighting-math.md#the-à-trous-filter).

## Faces of dynamic objects: one indirect light a face

Static faces show baked light that is one value a face. A dynamic
object's pixels light themselves live, each with its own samples, so in
dim light its faces would be speckled where the walls beside it are solid.
Pass `face_light`, after the à-trous filter and the upsample and only
while objects exist, makes each of the object's voxel faces one indirect
light: `face_sum` adds every object pixel's denoised indirect light into
its face's slot of a hash table, and `face_mean` gives each object pixel
its face's mean. The primary pass writes the object index plus one into
the motion texel's w (0 for the world); `object_face.wgsl` finds the face
in the object's own voxels, so a face keeps its key as the object turns.

The mean takes all of a face's pixels, so the face is as smooth as the
denoiser made the object around it and one value across, and it needs no
history (no lag as the object moves). Sharing one ray across the face instead would leave the à-trous filter
averaging one sample a face rather than one a pixel, and the face would be
blotchy after filtering. The sun keeps its per-pixel shadows, while
emitters' light is also averaged per face in ReSTIR DI. The table, its fixed-point sums and its cost are in
[lighting-math.md](lighting-math.md#one-indirect-light-a-face).

## Exposure

Auto exposure (`RenderSettings::auto_exposure`, default on) meters the
lit scene every frame on the GPU, with no readback: `exposure.wgsl`
builds a 128-bin histogram of log2 luminance over every fourth pixel in
x and y, from the same HDR colour the composite shows (`shade.wgsl`).
Surface pixels count four times as much as sky pixels, so a view that is
half sky is not exposed for the sky alone, and sky pixels are metered as
light: their colour divided by the look's `sky_view` gain on the sky as
seen (preventing a bright sky view from pulling ground exposure down). A one-workgroup step then
averages the histogram between its 10 % and 90 % points (deep shadow and
the sun disc do not steer it) and turns the mean into a target exposure.

While the bloom or the TAA runs, the pass shades every pixel instead of
every sixteenth (`scene_main`): it writes each pixel's `scene_hdr(p, 0)`
and the peak of its emission to `GBuffer::scene` (half floats) and
meters the same pixels as before, from the unrounded colour. The
bloom's bright-pass and the TAA (and an upscaler's inputs) read that
texture instead of shading their pixels again; the TAA shades a pixel
itself only where its exposure changes the colour (an emitter it rolls
off, stepped light; `shade.wgsl` `scene_seen`).

The target does not bring every scene to the same grey. It follows a
share of the difference from a reference scene metering
`reference_luminance` (0.065, the default view at 14 h), which gets the
**key** exposure (`look.toml` `[exposure] key`, `RenderSettings::
exposure_key`: 0.85):
`auto_exposure_strength` (default 0.5) of the
difference in stops, so a forest four stops darker than the meadow is
brightened by two stops and a sunlit desert is darkened a little.
`auto_exposure_range` (default 0.03 to 8) bounds the multiplier. The **exposure floor** (`sky.toml`
`[exposure] floor_ev`, default -6, `--exposure-floor`) is the darkest
scene the exposure still follows, in stops below the reference: a scene
metering darker (night, a cave) gets the floor's exposure and is shown
darker, so night is dark but readable instead of a grey day. By day the
meter sits far above the floor and nothing changes. The exposure in use
moves towards the target in stops at `exposure_speed` (default 2 per
second: 63 % of the way in half a second), frame-rate independent; the
app passes the measured frame interval (`Renderer::set_delta_time`),
offscreen runs use 1/60 s so screenshots are reproducible. The first
frame and every history reset (a loaded save) jump straight to the
target.

`exposure_compensation` (stops) applies on top, to auto and manual
exposure alike. With auto exposure off, `exposure` (default 0.85) is
the manual multiplier; `--exposure` sets it and turns auto exposure off.
Formulas: [lighting-math.md, exposure](lighting-math.md#exposure).

## Composite: tone mapping and display

`composite.wgsl` (`fs_main`) draws one full-screen triangle and, per
output pixel, reads the internal-resolution texel under it (nearest
neighbour; below `resolution_scale` 1 with TAA on, the upscaling TAA's
output-size image instead, see [TAA](#taa)):

1. HDR colour: `albedo x (direct + indirect) + emission` for surfaces,
   `sky_radiance` for sky pixels (`scene_hdr`, `shade.wgsl`).
2. Multiply by the exposure (auto or manual) and the compensation, and
   add the bloom's glow (with TAA on, the TAA pass does steps
   1 to 3 and the composite shows its result).
3. **Tone map** (`tonemap.wgsl` `tonemap_graded`): AgX with the look's
   own grade (`look.toml` `[tone]`): a white balance before the curve and
   a contrast power and saturation in AgX's encoded domain, similar to
   Blender's Punchy look (see
   [Tone mapping, exposure and look grading](#tone-mapping-exposure-and-look-grading)).
   AgX itself is Troy Sobotka's display transform, Blender 4's default,
   in a compact shader form. Colours are first desaturated slightly and
   their primaries rotated, encoded in log2 between about -12.5 and +4
   stops around middle grey, passed through a fitted S-curve per channel,
   and re-saturated. Bright colours keep their hue and roll off towards
   white, so sunlit foliage stays green, sunsets do not turn
   yellow-orange, and emitters glow white at the core. A grade of
   (1, 1, 0) produces plain AgX.
4. **sRGB encoding.** For UNORM targets (offscreen `rgba8unorm`, and the
   window surface, which egui-wgpu also wants UNORM) the shader encodes
   sRGB itself and adds ±0.5 LSB of hash dither so the smooth sky gradient
   does not band. For an `*Srgb` target it outputs linear values, the
   hardware encodes, and no dither is added. A float swapchain (HDR or
   extended-range desktops) also gets linear values;
   `present::composite_encodes_srgb` decides, and the app prefers 8-bit
   UNORM, then 10-bit UNORM, then sRGB surfaces
   (`present::choose_surface_format`), avoiding double-encoding on float
   and 10-bit targets.
5. Crosshair, by inverting the colour.

Without TAA, primary rays go through pixel centres and voxel edges are hard
1-pixel steps; [TAA](#taa) is on by default.

## Tone mapping, exposure and look grading

The physical lighting model stays intact; a data-driven `look.toml`
configures the display-side grading, bloom, ambient occlusion, haze
tinting, sky-view gain, fire and smoke.

**`look.toml`: the image defaults are content.** The pack's
`look.toml` maps to `lithium_core::look::LookSettings` (`[camera]`,
`[exposure]`, `[tone]`, `[ao]`, `[bloom]`, `[haze]`, `[variation]`,
`[fire]`, `[smoke]`, `[water]`, `[fog]`, `[emitters]`, `[specular]`,
`[foliage]`; serde with `deny_unknown_fields`, range-checked by
`LookSettings::check`). `lithium-content` loads it as
`ContentPack::look` (required; omitted keys inherit
`LookSettings::default()`); `RenderSettings::from_look` builds a
session's settings, and `RenderSettings::default()` wraps the default
look. Command-line flags and the overlay mutate only the session's copy.
Per-frame look parameters travel to shaders in `LookUniform` (112 bytes
at the end of `FrameUniform`); the tone curve's grade rides in the last
three floats of `ExposureUniform`.

**Field of view.** `[camera] fov_deg` (90) is horizontal
(`Camera::fov_x`; the vertical angle follows the aspect, `fov_y`). `--fov`.

**Exposure.** `[exposure] key` (default 0.85), range `[0.03, 8]`,
`reference_luminance` 0.065 and `strength` 0.5 control auto exposure.
Dark caves and night scenes stay authentically dark through the night
floor in `sky.toml` and the openness fallback below rather than through
heavy exposure compression.

**The tone curve's grade** (`[tone]`; `tonemap_graded` in
`tonemap.wgsl`). Graded AgX applies a pre-curve white balance (red up
and blue down by `warmth`), followed in AgX's encoded domain by a
contrast power (`contrast`) and luma-preserving saturation
(`saturation`), a CDL-style grade like Blender's Punchy look. The default pack uses `contrast = 1.0`, `saturation = 1.35`, and
`warmth = 0.0`.

**Bloom** (`passes/bloom.rs`, `bloom.wgsl`,
`bloom_blur.wgsl`; timed pass "bloom" after "exposure";
`--bloom on|off`; `[bloom]`). A wide, soft glow around the sun's disc,
emitters, flames and the brightest sky. `bloom_prefilter` reads the
exposed scene (`scene_hdr` times the frame's exposure) at a quarter of
the internal resolution (one thread per pixel into workgroup memory,
then one thread per texel sums its 16 pixels in a fixed order), each
texel averaging its 4x4 pixels with Karis's `1/(1 + luma)` weights so a
lone sun-disc pixel cannot flicker, then blended with last frame's
bright-pass (a third of this frame's, reprojected by centre depth,
dropped on a history reset) so tiny jittered flames do not pulse. Where
a spray or flame point (or GPU water drop) won the pixel, it reads that
point's colour instead (`spray_word` in `common.wgsl`) so flames glow.
A soft knee keeps the share of light above `threshold` (1, in exposed
units, so a torch in a cave blooms like the sun at noon) with a
quadratic blend `knee` (0.5 of the threshold) on either side.
`bloom_blur.wgsl` builds six mip levels with Jimenez's 13-tap
downsampling filter and sums them back up with a 3x3 tent, each wider
level weighted `spread` (1.5) times the one below. The TAA pass (or the
composite, with TAA off) adds the finest sum, scaled by `intensity`
(0.1) over the levels' total weight, before tone mapping. With intensity
0 or `--bloom off`, nothing is dispatched.

**Short-range ambient occlusion** (`lighting_ao.wgsl` entry `ao`,
`ao.wgsl` `ao_resolve`, `passes/ao.rs`; timed pass "ao" after
the lighting and ReSTIR passes, before the temporal pass; `--ao on|off`,
`--debug-view ao`; `[ao]`). Computed separately from indirect path
tracing because spatial GI filtering easily washes out fine contact
shadows under leaves, between grass blades and in crevices. The `ao`
entry traces `rays` (1) cosine-weighted rays per pixel, `radius_voxels`
(4) voxels of the surface's level long, staying at that level; an opaque
hit counts as open by the share of the radius travelled (contact is
darkest), while a miss or translucent voxel counts as open. `ao_resolve`
averages the raw value over the pixel's 3x3 same-plane neighbours (same
normal, distance within 5 %) and up to `history_frames` (16) reprojected
frames. `shade.wgsl` (`shown_indirect`) multiplies it into indirect
light only, by `strength` (1); direct light keeps its traced shadows.

**Baked AO.** Light pages bake the same short-range occlusion per voxel
face directly from their bounce rays at zero extra ray cost: a bounce
ray whose opaque hit lies within the AO radius contributes the share of
the radius travelled, stored in 8 spare bits of the page entry. While
light pages run, `ao` reads settled faces directly (`lpage_ready`) and
traces nothing; pixels near dynamic objects or on unsettled faces still
trace live. `ao_resolve` passes baked values through unfiltered
(`AO_BAKED`).

**Shadow tint** (`[tone] shadow_tint`, default 1.0, `--shadow-tint`).
Traced open shade is lit mostly by the blue sky; `shown_indirect`
optionally shifts the shown indirect light's hue towards the key light
at constant luminance (1 keeps it as traced, 0 shifts all of it). It is
purely display-side and does not alter bounce GI.

**Haze tint** (`[haze] sun_tint`, default 0.0, `--haze-tint`).
`haze_tint` in `sky.wgsl` shifts that share of the haze colour towards
the key light's hue at constant luminance across aerial perspective,
froxel fog sky light, and the sky's horizon band (`warm_horizon`).

**The far ground** (`[haze] ground_albedo` `[0.12, 0.16, 0.08]` and
`horizon_blend` 0.85). Past the world's edge the sky view shows the
planet's sunlit ground. `sky_clear` fades the ground below the horizon
into the horizon's colour over a few degrees so distant terrain merges
smoothly into the sky. `--haze 0` resets haze tint and horizon blend to
0 and `sky_view` to 1.

**The sky as seen** (`[haze] sky_view`, default 1.0, `--sky-view`).
Multiplies the clear sky only where seen directly (`sky_radiance`,
reflections, refractions, and cloud top lighting) without changing
physical sky irradiance on terrain. Fades to 1 while the sun is within
6 degrees of the horizon (`FrameUniform::new`) so the night sky stays
dark.

**Sun radius.** `sun_radius_deg` defaults to 0.3 degrees for crisp
contact shadows, while the drawn sun disc stays at least 0.6 degrees.

**Dark places and sky-leak prevention.** To prevent sky light from
leaking into caves through uncached bounce hits, each light-page entry
averages the share of its own bounce samples that escaped to the sky
(**openness**). An update hit on an uncached face uses
the sampling entry's openness instead of a flat 0.55 (`SECONDARY_AMBIENT`).
Camera bounces give an unknown hit face zero sky while the pixel's own
face has an entry warming up (`BakedSky::guess`), and faces without a
page (pages off, dynamic objects) use `unknown_openness` (0.55 times the
camera's surroundings openness from `fog::CameraSky`), so freshly dug
tunnels stay dark instead of flashing sky-blue. The probes re-cast
whenever the camera moves half a metre, easing closed twice as fast as
open.

**Fire** (`lithium_render::flames`, `[fire]`, `--flames on|off`).
Flames are presentation cubes, not world voxels, so they
never block physics, water or walking. Every light of the emissive list
whose material is flagged `fire` (`FLAG_FIRE`, set on `ember` and
`ember_dying`) and whose top face is open grows a column of level 0
voxel cubes above it. Heights are hashed per 2x2 cell of burning voxels
so columns gather into tongues up to `height_voxels` (10; half for
dimmer dying embers), with sideways steps and holes towards the tip,
reshaped `flicker_hz` (12; the default pack sets 6) times a second on the presentation clock.
Colours run from a yellow-white `core` through an orange `mid` to a red
`tip`, and `sparks` (one-voxel tumbling cubes, `spark_share` 0.1 flying
at a time per burning voxel) rise and fade over 1.6 s. The GPU builds
them (`flame_column.wgsl`, `flame_list.wgsl`): the CPU lists burning
lights with open tops (`Flames::lights`, updated only when the light
list changes), merging cells of 2, 4, 8 and 16 voxels into 5 LOD levels
(`FLAME_LEVELS`; radix-sorted by 16-voxel cell and Morton order, built
on the work pool at `Priority::Frame` once a fire exceeds 16,384 burning
lights so listing stays off the main thread). **The budget** caps
expected units (cubes + sparks) to one per `[fire] pixels_per_unit`
internal pixels (4; 518,400 at 1080p, clamped to 65,536..2^20). `count`
frustum- and depth-tile-culls lights (past `HIDE_UNITS` = 65,536) and
evaluates 8 LOD steps (`b = 0` draws all level 0; higher steps coarsen
far 16-voxel cells first so each cell stays at a uniform level). `emit`
picks the finest step within budget (thinning evenly by hash if even
step 7 exceeds budget) and writes units into slots. The spray pass draws
them as axis-aligned emissive boxes (`spray_flames.wgsl`) with no shadow
ray; units covering >64 pixels dispatch one workgroup each indirectly,
and cubes >128 pixels (`BOX_MAX_PIXELS`) are culled. Flame pixels
reference 256 ramp slots (`FLAME_SLOT_BASE`). The light cast by fire still comes
from embers via ReSTIR DI. Nothing enters world state, saves, hashes or
recordings.

**Smoke** (`look.toml` `[smoke]`; maths in
[lighting-math "Smoke"](lighting-math.md#smoke)): a rising voxel volume
that drifts with wind and dissipates. Two toroidal windows of
128 x 64 x 128 cubic cells surround the camera: level 0 (`cell_m` =
0.5 m: 64 x 32 x 64 m) and level 1 (4x larger, `far`, out to 128 m),
stored in 8^3 bricks (`lithium_render::smoke` on CPU, `passes::smoke` on
GPU) with f16 density. At up to 30 Hz (`STEP_HZ`), the "smoke" pass:

- lists bricks holding or bordering smoke (plus those active two steps
  ago to clear stale copies);
- advects cells along wind (`wind` times prevailing wind) and rise
  (`rise_m_s`) by whole-cell shifts while tracking fractional sub-cell
  offset on the CPU (avoiding trilinear advection blur), plus a small
  trilinear swirl;
- diffuses with six neighbours (`spread`, area-scaled per level) and
  decays exponentially (`lifetime_s`);
- injects smoke from coarsest flame cells (`Flames::sources`, `emit`)
  into the metre above flame tips (level 1 skips inside level 0's
  window);
- downsamples level 0 into level 1 (`smoke_nest`, 4x4x4 mean) so plumes
  transition across the level-0 boundary;
- traces sun transmittance per 2x2x2 block into a 3D light field (1 m
  blocks at default cell size; rgba8 3D texture per level, level 0
  continuing into level 1).

Cleared bricks uncovered by window motion are zeroed first. The
"smoke_view" pass marches one ray per 2x2 internal pixels (nearest of
the four) across each level's occupied bounding box, skipping bricks
below `cutoff`, shading active cells with Henyey-Greenstein sun
scattering (g = 0.2) through the light field plus sky ambient times
`albedo`, and applying foreground froxel fog. A depth-aware resolve
blends the four nearest half-resolution samples into `GBuffer::clouds`
over resolved clouds (`SKY_FLAG_SMOKE`). `sun_light` and froxel fog also
sample `smoke_shadow` so smoke casts shadows and shafts onto terrain
(optional `smooth_light`, off by default, trilinearly filters 8 light
blocks via `smoke_light_at`). Smoke runs only while fire has burned
within `7 * lifetime_s + 1` seconds; known limits: smoke composites in front of clouds, and
flames (spray pass) draw over smoke.

**Water:** every liquid refracts by Snell's law; see [water.md](water.md)
for water optics and underwater rendering.

Formulas: [lighting-math.md, Tone mapping, exposure and look grading](lighting-math.md#tone-mapping-exposure-and-look-grading).

## Debug views

`RenderSettings::debug_view` (`settings.rs`, CLI `--debug-view NAME`,
overlay dropdown) switches the composite output. Light-only views show what
a white surface would receive, with the sun halved so it does not saturate.

| Name | Shows | Use it to check |
|---|---|---|
| `none` | the lit image | |
| `normals` | surface normal as colour | normal encoding, object rotation |
| `depth` | hit distance, log scale | primary hits |
| `iterations` | primary DDA steps as a heat map | traversal cost, see [traversal.md](traversal.md) |
| `level` | clipmap level of the hit | LOD ring placement |
| `material` | material id as a hash colour | palette and generator output |
| `albedo` | albedo only | colour variation |
| `direct` | sun light after temporal accumulation | shadow convergence |
| `indirect` | indirect light after à-trous | GI and filter quality |
| `direct_raw` | this frame's single sun ray | penumbra sampling |
| `indirect_raw` | this frame's single bounce ray | raw GI noise |
| `history` | indirect history length per pixel; black is just disoccluded | rejection, the grass artefact |
| `motion` | motion vectors; hue is direction, brightness length | reprojection, origin shifts, objects |
| `variance` | relative noise of the accumulated indirect light (of the average, not of one sample) | what steers the filter |
| `pages` | the light pages' baked light at each pixel's own voxel face (the emitters' and their bounces, and the sky; black where the face has no page or no sample yet) | bake warm-up, leaks, faces without a page |
| `ao` | the resolved short-range ambient occlusion (white: open) | contact darkening under leaves and between blades, AO noise |

## Configuration and extension points

### Extending

The lighting a game controls is data: the content pack's `look.toml`
(`lithium_core::look::LookSettings`: field of view, exposure,
the tone curve's grade, AO, bloom, haze, colour variation, fire), from
which `RenderSettings::from_look` starts a session; `RenderSettings`
(below, in `lithium_render::prelude`) for the sun, sky, exposure, GI and denoiser;
the material table of its content pack for albedo, emission (any material
flagged `emissive` is a light), roughness and metalness, and
the translucent class (tint, absorption, refraction). The
example pack recolours the whole palette and adds a translucent crystal
without touching a shader. Code-level extension points are listed after
the table.

Everything a game sets about lighting is in `RenderSettings`
(`settings.rs`) and reaches the shaders through the 320-byte
`FrameUniform` (its last 112 bytes are `LookUniform`) and the
per-pass uniforms (exposure, atmosphere), so no setting rebuilds a
pipeline. Defaults marked "look" come from the pack's `look.toml`.

| Setting | Default | CLI | Meaning |
|---|---|---|---|
| `sun_override` (`set_sun_angles`) | none: the world clock's hour | `--sun AZ,EL` (`--time-of-day` sets the hour) | pins the drawn sun; otherwise it follows the world clock ([Sun and sky](#sun-and-sky)) |
| `sun_intensity` | 3.2 | `--sun-intensity` | sun brightness |
| `sun_color` | white | | sun colour above the atmosphere; the atmosphere warms it |
| `sun_radius_deg` | 0.3 | `--sun-radius` | penumbra size |
| `atmosphere` (`sun::Atmosphere`) | Earth | `--haze` (aerosols), `--aerial-scale` | the air the sky is made of; aerial perspective distance scale; night sky |
| `ground_color`, `sky_intensity` | look (dark green), 1.0 | | planet ground albedo below the horizon; scale of the sky's light |
| `horizon_blend`, `haze_tint`, `sky_view` | look: 0.85, 0, 1 | `--haze-tint`, `--sky-view` (`--haze 0` sets 0, 0, 1) | the far ground fading into the horizon; the haze's share of the sun's hue; gain on the sky as seen |
| `grade` | look: (1, 1.35, 0) | | the tone curve's contrast, saturation, warmth (`[tone]`) |
| `shadow_tint` | look: 1 | `--shadow-tint` | share of the indirect light that keeps its own colour |
| `auto_exposure`, `exposure_speed`, `auto_exposure_strength`, `auto_exposure_range` | on, 2 /s, look: 0.5, (0.03, 8) | `--no-auto-exposure`, `--exposure-speed`, `--auto-exposure-strength` | metered exposure |
| `exposure_key`, `exposure_reference` | look: 0.85, 0.065 | | the reference scene's exposure and metered luminance |
| `exposure_compensation` | 0 EV | `--exposure-compensation` | stops on top of auto or manual exposure |
| `exposure` | 0.85 | `--exposure` (turns auto off) | manual exposure |
| `gi`, `gi_rays`, `gi_distance`, `gi_interleave` | on, 1, 48 m, 1 | `--no-gi`, `--gi-rays`, `--gi-distance`, `--gi-interleave` | indirect light cost and reach |
| `light_pages` | on | `--no-light-pages` | the static light baked per voxel face ([Light pages](#light-pages)); off traces the sky and emitters live |
| `denoise`, `temporal_alpha_min`, `atrous_iterations` | on, 0.05, 4 | `--no-denoise`, `--atrous` | denoiser |
| `foliage_filter` | off | `--foliage-filter` | foliage edge stopping in the à-trous filter (smoother moving grass, flatter grass at rest) |
| `color_variation`, `variation` | 1.0, look | `--color-variation` | scale of the colour noise; its per-voxel value and hue and per-cluster hue amounts |
| `ao`, `ao_look` | on, look | `--ao on\|off` | short-range AO and its reach, rays, strength, history |
| `bloom`, `bloom_look` | on, look | `--bloom on\|off` | bloom and its threshold, knee, intensity, spread |
| `flames`, `fire_look` | on, look | `--flames on\|off` | fire's flames, sparks and smoke |
| `specular`, `specular_look` | on, look: 0.5, off | `--specular on\|off` | GGX reflections; the roughness below which a material is glossy, per-voxel reflections |
| `history_reset` | false | | drop history this frame |
| `debug_view` | `none` | `--debug-view` | see above |

Defaults are `RenderSettings::from_look` of the default look
(`settings.rs`, `lithium_core::look`); the CLI flags are in
`crates/lithium-app/src/cli.rs`. Materials (albedo, emission,
foliage flag) are registered in the palette; see
[world-model.md](world-model.md) and [extending.md](extending.md).

Extension points: new materials with emission, with
`transmission` (sunlight through a leaf) or glossy (a
roughness below `[specular] max_roughness`); new debug
views (an enum value plus a branch in `composite.wgsl`); the tone
curve's grade (`[tone]`); the whole look as a pack's
`look.toml` ([extending.md](extending.md#look-tone-map-and-exposure)); the exposure
behaviour through its settings (a game that wants caves to stay dark sets
a low `auto_exposure_strength` or range); new lighting
terms as new entry points of the lighting module (a part file included by `lighting.wgsl`) written into the existing
`direct`/`indirect` targets; the light pages' lookups (`lpage_find`,
`lpage_entry`, `baked_sky`) for any pass that binds them. A lighting term must not read world structure
except through `trace*()` ([AGENTS.md](../../AGENTS.md)). The atmosphere is a
parameter set (`sun::Atmosphere`), so another planet's sky is data.

## Cost

Every pass has a GPU timestamp slot, and `--bench` prints the per-pass
times (on Metal, independent compute passes can overlap, so the wall-clock
total is less than the sum of the rows, and render-pass timestamps are
omitted). The live sun ray and bounce ray dominate the lighting pass;
half-resolution lighting and baked light pages cut it substantially, and
dynamic objects, AO, bloom and fog add to it. The cost model is in
[lighting-math.md](lighting-math.md#cost-model).

## Grass under motion

Thin grass seen from a moving camera can show patches of raw, noisy
indirect light when blades 1 to 3 pixels wide slide in and out of pixel
centres: the 2x2 reprojection footprint fails, restarting the pixel at
one sample, and the à-trous filter finds no same-plane neighbour on a
thin blade to blur with.

The denoiser addresses this with a 3x3 history search, a spatial noise
estimate for young pixels, accumulated-light variance in the brightness
test, and first-iteration history feedback for young foliage (see
[Temporal accumulation](#denoising-temporal-accumulation) and
[À-trous filter](#denoising-the-à-trous-filter)).

## Additional passes

### Volumetric fog and god rays

On by default (`--fog off`).

`fog.wgsl`, `passes/fog.rs`, timed pass "fog" before
"exposure". A camera-aligned volume of 160x90x64 froxels whose slices
are spaced exponentially in ray distance from 0.25 m to 96 m
(`FOG_NEAR`, `FOG_FAR`, twins in `common.wgsl`). The medium is a height
fog (`FogSettings`: density per metre below a base height, an
exponential falloff above it, a Henyey-Greenstein anisotropy, an albedo;
`--fog-*` flags). `fog_light` puts one point per froxel at a depth
jittered every frame, lights it with one sun shadow ray (LOD-stepped from
the level whose voxels match the froxel, tinted through translucent
voxels) times the phase function plus the sky's mean ambient, and blends
it with last frame's value at the same world point (reprojected through
the previous camera, 10 % new). `fog_integrate` integrates each column
front to back with the energy-conserving slice integral. `shade.wgsl`
applies it after the aerial perspective: `color * T + L` at the pixel's
distance (the last slice for the sky and beyond 96 m), so the composite
and the exposure meter see the same fog. The froxel medium is a local
ground fog added on top of the atmosphere's aerial perspective (two
media, nothing counted twice); the shafts through canopies come from the
per-froxel shadow rays. A shadow ray that finds nothing within
`shadow_distance` (64 m) lights its froxel, so while one CPU ray from
the camera towards the sun hits the world within 256 m
(`passes::fog::camera_covered`: in a cave or a sealed chamber, or in a
mountain's shadow) the froxels' rays reach 256 m
(`COVERED_SHADOW_DISTANCE`, preventing deep underground chambers from
glowing towards the sun); the longer rays cost extra only indoors. `fog_light` defers translucent crossings (`passes::fog::defer`) like the
lighting pass to keep register usage low.

**Default pack fog settings (`crates/lithium-content/pack`):** `[haze]` uses
density 0.005/m up to 6 m, thinning by `e` every 16 m above, and
anisotropy 0.7 for pronounced sun shafts and torch-lit cavern air (the
example pack keeps lighter defaults: 0.003/m, 4 m, 12 m, 0.6).

**Emitters in the fog** (`[fog] emitters` in `look.toml`,
`--fog-emitters on|off`; off in the engine defaults, on in the default
pack). To fill caves and rooms with the coloured glow of torches and
crystals, `fog_emissive` (`fog_emissive.wgsl`,
`passes/fog/emitters.rs`, inside the "fog" pass before `fog_light`)
samples one light per froxel from the ReSTIR DI light list (four
candidates from this frame's presampled subsets, resampled by emission
over distance squared times phase; the held torch counts, flames use
their volume; clamped at `emitter_range`, 16 m) with one short
LOD-stepped shadow ray tinted through translucent voxels, into its own
volume (`[fog] emitter_slices` 1 to 4 slices per texel in depth).
`fog_light` adds that texel to in-scatter before temporal blending.
Within the held torch's reach, every other candidate is the held light
itself (mixed by combined pdf), preventing firefly boiling when
underground lava dominates the list power. Needs emissive DI on; when
off, nothing is dispatched.

**Sky occlusion in the fog** (`[fog] sky_occlusion`,
`--fog-sky-occlusion on|off`, off in the engine defaults, on in the
default pack). Without occlusion, froxel sky ambient makes air in closed rooms
and caves glow sky-teal and washes out window shafts. With it on,
`passes::fog::sky_grid` caches sky openness per 1 m cell in a toroidal
128 x 64 x 128 m window around the camera (8 stratified upward rays per
cell, 32 m plus 64 m coarsest-level escape check). Froxels read their
jittered cell and bid for unknown cells into 16,384 deterministic hash
buckets updated by `fog_sky_update` at the start of the next frame, plus
4,096 known cells refreshed per frame in rotation. Changed bricks
invalidate cells 3 m around and 32 m below; loads or >256 changed bricks
clear the grid. Maths:
[lighting-math.md, Emitters in the fog](lighting-math.md#emitters-in-the-fog).

### Specular reflections and water optics

Water and translucent optics are in
[Translucent surfaces and tinted light](#translucent-surfaces-and-tinted-light).
GGX specular is on by default (`--specular off`).

**GGX specular.** Opaque materials with perceptual roughness below
`look.toml` `[specular] max_roughness` (0.5; `ggx.wgsl`
`is_glossy`, e.g., `iron`, `gold`, `copper`, `polished_stone`,
`polished_wood`, `marble`, `onyx`, `glazed_tile`, `mirror`) are glossy.
The primary pass sets `GBuffer::glossy` when any glossy pixel appears;
the timed pass "specular" sizes two indirect dispatches from it
(`specular_args`), dispatching nothing when no glossy pixel is visible.
Lighting's `specular` entry traces one reflection ray along a GGX
visible-normal sample (Heitz 2018), shaded like a water reflection
(`translucent_hit_light`) and weighted by Smith G1. `specular_resolve`
(`specular.wgsl`) averages same-plane, same-material neighbours
over a kernel that shrinks with roughness (5x5 from 0.2 up, 3x3 from
0.1, 1x1 below so mirrors stay crisp), adds the analytic sun GGX lobe
shadowed by this frame's sun visibility, and blends with a short
reprojected history (at least 30 % new for near-mirrors, 8 % at the
glossy limit). The composite (`shade.wgsl`) multiplies by `env_brdf`
(Karis's split-sum fit, `F0 = mix(0.04, albedo, metallic)`) and scales
diffuse by `(1 - metallic)(1 - F)`. Reflections reproject using surface motion, not
the reflected point's, so the short history bounds smearing.

**Lobe core sampling and translucent crossings.** The reflection ray
samples the inner half of the visible-normal lobe (`SPEC_LOBE_CORE` 0.5)
to suppress emitter fireflies in the grazing tail. In worlds with
translucent voxels, the `TRACE_TRANSLUCENT` variant crosses glass and
water with tinting, and routes hits through `view_water` and
`view_through` so polished floors reflect ocean waves, rivers, and
waterfalls. Roughness 0 yields a mirror softened slightly by
`GGX_MIN_ALPHA` (0.02).

Formulas: [lighting-math.md, GGX specular](lighting-math.md#ggx-specular),
[Translucent optics](lighting-math.md#translucent-optics-fresnel-snell-beer-lambert),
and [water-math.md](water-math.md).

### TAA

On by default (`--taa off`).

`taa.wgsl`, `passes/taa.rs`, timed pass "taa" after "exposure".
`camera::taa_jitter` gives a Halton (2, 3) sub-pixel offset per frame
(eight samples); `CameraUniform` carries it (`jitter`, `prev_jitter`, in
uv; 256 bytes) and its `view_proj`, `inv_view_proj` and `prev_view_proj`
include it, so every pass that rebuilds a ray from a pixel agrees with
the primary ray. The primary pass's motion vectors stay the difference
of jittered pixel centres, which is exactly what the lighting's temporal
reprojection needs (the texel that saw the point last frame); TAA
removes the jitter (`motion - jitter + prev_jitter`). Per pixel: this
frame's exposed, tone-mapped colour (`scene_hdr` through the tone map,
shaded into workgroup memory for a 16x16 workgroup's 18x18 pixels, 1.27
evaluations per pixel),
the motion of the nearest
surface in the 3x3, last frame's TAA output sampled bilinearly, clipped
to the 3x3 colour box in YCoCg (mean +- 1.25 standard deviations, within
min/max) and blended at 10 % with Karis's luminance weights. The
composite then shows it (`FRAME_FLAG_TAA`; debug views bypass it).
`--beam-check` stays exact under jitter. Sub-pixel grass is still
rejected by the clip and flickers less only through the jitter's
averaging.

**Upscaling (TAAU).** Below `resolution_scale` 1 the TAA
history lives at the output size (`GBuffer::taa_history`,
`FRAME_FLAG_TAAU`) and the pass runs two entries: `taa_current` stores
each internal pixel's display-referred colour (`GBuffer::taa_current`),
`taau` runs per output pixel: it reconstructs this frame's colour at the
pixel centre from the 3x3 jittered internal samples around it (a
Gaussian fit of a Blackman-Harris window of one output pixel), clips the
reprojected output-size history to their YCoCg box as above and blends
with the weight 0.1 times the closest sample's kernel weight, so a pixel
no sample came near this frame leans on its history (Yang et al. 2020).
Over the eight-frame Halton sequence every output pixel gathers samples
close to its centre. The composite shows the result pixel for pixel,
sharpened by `--taau-sharpen` (default 0.25: the centre pushed from its
four neighbours' mean, clamped to their range). At `resolution_scale` 1
the same sharpen applies to TAA's output.

**History and sharpen.** `taa.wgsl` `history_at` reads the history of
`taa` and `taau` through a 5-tap Catmull-Rom spline instead of a single
bilinear tap, preventing progressive softening during camera turns while
the colour box clips spline overshoot. The sharpening
filter (`--taau-sharpen`, Video settings' "sharpness") applies at scale
1 as well. Formulas:
[lighting-math.md, TAA upscaling](lighting-math.md#taa-upscaling).

**Other upscalers.** TAAU is the default of `RenderSettings::upscaler`;
FSR 1, an FSR 3.1 port, DLSS and MetalFX can take this pass's place
(`--upscaler`; the sharpen above applies only to TAAU). See
[upscaling.md](upscaling.md).

### ReSTIR DI for emissive voxels

On by default (`--emissive-di off` disables it).

**Light list** (`lithium_render::lights::LightList`): every emissive
voxel within the light reach that has a face open to air or a
translucent voxel (the level 0 traced box clipped to
`LIGHT_REACH_CHUNKS` = 32 x 32 x 32 chunks, a 128 m cube centred on the
camera's chunk; `Renderer::set_light_reach` changes it), stored as
`GpuLight` (absolute level 0 voxel, material, open-face mask) per chunk
in a `BTreeMap`. Chunks are rescanned when their level 0 table slot is
marked dirty by streaming (skipping bricks whose material summary holds
no emitters) or when one of their bricks (or an adjacent chunk's border
brick) changes via edits or fire. Changed chunks wait in a FIFO queue
capped at `RESCAN_PER_FRAME` (65,536 lights, `lights/scan.rs`) and at
so large fires or live view-distance changes
spread across frames without hitches; when the work pool is
idle, waves of chunks scan in parallel on its front tier while applying
in strict queue order. A palette change or change-list overflow rescans
the whole window. The flattened list holds at most 524,288 lights (past
the cap, dimmest materials and farthest chunks are trimmed first) and
builds incrementally (`lights/stage.rs`, up to 16,384 lights per frame)
into a double-buffered GPU light list, swapping cleanly on completion.
The sampling distribution (`lights/near.rs`) blends ~50 % power
weighting with ~50 % power-over-squared-distance from the camera
(clamped at 2 m) so nearby torches remain well-sampled even above large
underground lava pools. Emitter edits flag `FLAG_EMIT_CHANGED` for light
pages when the new list goes live, and flames read the list's burning
subset directly.

**Pass** (`emissive.wgsl`, `passes/emissive.rs`, timed pass
"emissive" after "lighting"; skipped when no lights exist):
`emissive_presample` draws 64 subsets of 256 lights; in `emissive_di`,
each 8x8 tile reads one subset, draws 8 candidates per pixel, keeps one
by RIS weighted by unshadowed contribution, merges last frame's
reservoir (reprojected, M up to 20, dropping samples older than 30
frames), traces one shadow ray through translucent voxels (tinted) via
`trace_to_point` (`secondary.wgsl`, stepping back to fine LOD near the
lamp), and writes light per unit albedo to `GBuffer::emissive`. In face
mode (dynamic object pixels, [Light pages](#light-pages)), pixels shade
their voxel face's centre (`voxel_face.wgsl`) with independent samples
and `face_emitters` averages each face's pixels before temporal
accumulation. Occluded samples are zeroed (visibility reuse). The
temporal pass adds `GBuffer::emissive` to direct light
(`FRAME_FLAG_EMISSIVE_DI`). Bounce rays drop world emission inside the
level 0 window (`bounce_emission`) to avoid double counting and bypass
the bounce luminance clamp; emitters outside the window or on objects
still contribute via bounce hits.

### Torches

**Placed torches** are world voxels: a 2x2x10-voxel `torch_wood` stick
and a 3x3x3 head (`materials.toml`): an orange `torch_flame` skin
(emits `[36, 11, 1.6]`) around a yellow `torch_flame_core`
(`[32, 24, 8]`), both carrying the `flicker` and `flame` flags and black
albedo. Right-clicking with the torch item places one at the crosshair:
upright on floors, leaning outward on walls (`lithium_core::torch::torch_boxes`,
dimensions in `tools.toml` `[torch]`), refusing ceilings, objects,
water, occupied spaces, or player overlap while replacing ground cover
(`replaceable`). Placement goes through edit history as one stroke
(undoable, saved, recorded, replayed). Torches are neither fuel nor
embers, so they burn indefinitely without igniting surroundings, and
water flows around them. **Fixture detachment:** the three torch
materials are fixtures (`attached = true` under `[material.physics]`);
whenever edits, blasts, felled trees, cuts, fire burn-out, or settles
remove the last solid support touching the stick, the connected fixture
is popped off automatically (in the same undo step for player edits, or
as a simulation consequence; `lithium_core::fixture`). In packs without
fixtures nothing is tracked; otherwise ground-removing writes scan the
touched bricks and their 26 neighbours using fast material summaries.

**The held torch** (Q with the torch item held): a glowing cube
(`held_size_m` 0.25 m) at `held_offset_m` from the camera (aligned with
the left-hand torch view model in the built-in pack,
[view-model.md](view-model.md#the-torchs-light)), added to ReSTIR DI as
an extra light (`Renderer::set_torches`, presentation-only, never in
world state or saves). Within `held_range_m` (16 m), every other RIS
candidate is the held light itself (or both candidates on settled baked
faces) using the mixed pdf, preventing fireflies when underground lava
dominates the light list; pixels out of reach pay no DI cost when no
other lights exist.

**Volumetric flame sampling** (`flame` flag). A `flame` light samples
points uniformly inside a cube grown by `tools.toml` `flame_glow`
(1.5 voxels), radiating isotropically and letting shadow rays pass
through neighbouring flame voxels, clamped at its glow radius so the
stick casts a soft streak rather than a knife-edge black shadow.

**Emitter roll-off on screen.** At dark night or cave exposures, bright
flames sit many stops above white and would clip to flat white under
AgX. `shade.wgsl` `emission_seen` smoothly rolls off the brightest
exposed channel towards white while deepening chromaticity so the torch
head reads as an orange flame around a yellow core at any exposure
without changing cast light or exposure metering.

**Flicker:** `flicker` materials modulate their emission by `tools.toml`
`flicker` (40 %) at `flicker_speed` (0.8 Hz) using two octaves of smooth
value noise on the presentation flicker clock. Each torch derives an
independent seed from its head's anchor voxel (minimum corner of the
connected `flicker` voxels), stored in a 16,384-slot cell hash table for
DI, fog emitters, and baked faces, and evaluated directly in `shade.wgsl`
for the head's own glow. `RenderSettings::torch_flicker` (`--torch-flicker`)
toggles it off.

**Range:** list emitters attenuate smoothly to zero at `look.toml`
`[emitters] range` (16 m; 0 disables) using $(1 - (d/R)^4)^2$ so distant
torches do not faintly illuminate walls 30 m away under dark-cave auto
exposure. The emitter itself remains visible at any distance, and the
held light keeps its own `held_range_m`.

## Rejected designs

| Technique | Why not |
|---|---|
| DDGI as the primary GI | Probes metres apart cannot resolve light under 6 cm grass or in 1/16 m crevices, and they leak across thin walls. Per-face light pages cover far-field and baked sky light with much less leaking. |
| Voxel cone tracing | Requires pre-lit, pre-filtered radiance across coarse voxels; blurry and prone to light leaking. |
| Neural radiance caching | Requires fused tiny-MLP training on tensor cores, which portable wgpu compute shaders cannot express efficiently. |
| 3D Radiance cascades | Complex in 3D, and screen-space variants miss off-screen light. |
| Shadow maps / PCSS | Resolution-limited and a downgrade compared to direct ray-traced sun-disc sampling at 1/16 m voxels. |
| Photon mapping, ESVO cone tracing, voxel radiosity, bidirectional path tracing, aggressive SVGF | Slow final gathers or cone tracing, noisy/expensive voxel radiosity for indirect bounce rays, and visible ghosting under heavy temporal blending. |

## Read next

- [lighting-math.md](lighting-math.md): the equations, estimators,
  constants and tests behind this page.
- [traversal.md](traversal.md): how `trace()` finds hits, the beam pre-pass
  and LOD.
- [objects-physics.md](objects-physics.md): how objects enter tracing and
  motion vectors.
- [water.md](water.md): water rendering and optics.
- [wind.md](wind.md): the wind field and the foliage sway.
- [README.md](README.md): all systems.
