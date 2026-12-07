# Sky: voxel clouds

The sun, moon, stars, atmosphere tables and time of day are in
[lighting.md, "Sun and sky"](lighting.md#sun-and-sky); this page covers
the cloud volume. Maths: [sky-math.md](sky-math.md).

## Contents

1. [What the player sees](#what-the-player-sees)
2. [Where the clouds come from](#where-the-clouds-come-from)
3. [How they are drawn](#how-they-are-drawn)
4. [How they are lit](#how-they-are-lit)
5. [Shadows and god rays](#shadows-and-god-rays)
6. [Reflections and bounce light](#reflections-and-bounce-light)
7. [Cost](#cost)
8. [Configuring and extending](#configuring-and-extending)
9. [Rejected designs](#rejected-designs)
10. [Known limitations](#known-limitations)

## What the player sees

- Cumulus clouds built of 2 m cubes: bases about 120 m above the world's
  y = 0, lifted at the thin edges into a lumpy lens, with lumpy,
  stepped sides and puffy tops, from a few metres to about
  250 m tall, every cloud a different height and shape.
- The faces are sharp cubes, the light is soft: sunlit tops and sides
  are bright, the sides away from the sun and the bases are neutral
  grey, thin edges against the sun glow (a silver lining), and the
  bellies of tall clouds are dark.
- They are opaque white blocks by default; `--cloud-density 0.08` makes
  them translucent (thin edges and small clouds let the sky and the sun
  through, cores stay opaque).
- They drift with the world's prevailing wind, smoothly.
- They are in the world: fly (or build) up to them and you reach them.
  Inside a cloud everything fades into a grey-white fog lit mostly from
  above, the view dimming by a factor of e every `1 / density` metres of
  cloud (0.5 m at the default density of 2). Between and above clouds you
  see the ground through the gaps.
- Their shadows sweep the ground (taller clouds throw darker ones), the
  fog shows god rays through the gaps, lakes reflect them, and at night
  the moon lights them.
- They are not solid: nothing collides with them and no tool edits them.

## Where the clouds come from

The cloud field is an integer function in core (`lithium_core::clouds`):

- the sky is divided into **columns** of `cell_m` (2 m) squares, each a
  stack of up to 128 cubic **cells** from the layer's base up (a 128-bit
  mask: 256 m at 2 m cells);
- each column has a **base density** from 0 (clear) to 255: two octaves
  of integer value noise (hashed lattice bytes every 128 and every 24
  columns, smoothstep-interpolated with integer weights, the coarse
  octave weighted twice) above a threshold set by the **coverage**;
- a **dome** over the base density: the cell `k` cells up is inside while
  the density left after a quadratic fall with height stays positive, so
  dense columns stand tall and a cloud's edge is low; the dome's reach is
  `height_cells` scaled by a slow per-cloud factor (three-eighths to all
  of it), so neighbouring clouds have different heights;
- **erosion**: two octaves of hashed 3D value noise (lattices every 8 and
  every 2 cells, trilinear in integers) eat cells where little of the
  column's density is left (the top of the dome, the short columns at a
  cloud's sides) and add lumps a little past the dome where the noise is
  low, so silhouettes are lumpy and stepped and no two clouds repeat;
- **lifted bases**: each column's lowest cells are cleared, up to
  `base_lift_cells` (8) for thin columns (a cloud's edges) and a third of
  that at most for dense cores, by a third integer noise octave on the
  fine 2D period. The underside is a lumpy lens rather than one flat
  plate (`CloudField::lift_cells`, WGSL twin `cloud_base_lift`; the GPU
  test covers it);
- the field **drifts**: each simulation tick it moves a whole number of
  micrometres along the quantised prevailing wind
  (`CloudDrift::per_tick_um`, from `PrevailingWind` and `wind_factor`),
  so which cloud column lies over a world column at tick `t` is a pure
  function of `t` (`CloudDrift::cloud_cell`).

No floating point decides where a cloud is, so every machine and every
replay agrees on the cells. The renderer evaluates the same integers on
the GPU (`crates/lithium-render/shaders/cloud_field.wgsl`, the WGSL twin;
the ignored test `the_gpu_cloud_field_equals_the_core_field` checks the
128 bits of 8,192 columns over five fields), and moves the volume
smoothly between ticks with the presentation time the app already passes
for the wind: at every whole tick the drawn drift equals the field's
integer drift.

## How they are drawn

Two timed compute passes (`passes/clouds.rs`, `passes/clouds/view.rs`):

- **"clouds"**, after the sky tables. A **window** of 1024 by 1024
  columns (2 km square at 2 m cells) around the camera holds each
  column's mask (16 MiB), one window per cloud level (below). It is
  stored toroidally (a column lives at its cloud-space coordinates modulo
  the window), so when the camera or the drift moves the window by a
  block of 8 columns only the uncovered strips are evaluated; a change of
  the field or the settings evaluates all of it. Each refresh also takes
  the highest top of every block of 8 by 8 columns and every superblock
  of 8 by 8 blocks, and the shadow map's texels of the new columns; when
  the key light has turned, the whole map is refilled in eight bands of
  rows over eight frames. Nothing runs on a frame where nothing changed:
  the pass is not encoded and its timing row reads 0 ms (an encoded pass
  without dispatches reads stale timestamps on Metal).
- **"cloud_view"**, after the froxel fog. The primary ray is clipped to
  the layer's slab and to the G-buffer depth (sky pixels: the window's
  edge), then walks the window: superblocks and blocks whose highest
  cell lies below the ray are skipped whole, the columns of the others
  are crossed by a 2D DDA that skips columns with no cell in the ray's
  height range, and in the rest the ray steps through the column's
  cells. Each run of cloud cells is a medium of `density` whose light
  is the shading of the point the ray entered it (below), or of the
  cloud's inside when the camera is in it, and which dims what lies
  behind by Beer-Lambert over the run's length. The default `density`
  is 2 per metre (opaque). At 0.08 (`--cloud-density 0.08`) a 2 m cell
  passes 85 % of the light behind it, so thin edges and small clouds
  show the sky and the sun through them while a core of 50 m passes 2 %;
  at 2 and above a cell looks solid from outside. The walk stops when
  less than 1 % gets through; the air and the froxel fog in front of the
  first cloud apply to its light.

**Grazing block-wall step.** Block skipping (`cloud_next_block` in
`cloud_window.wgsl`) restarts each step from a point 1e-3 of the ray
parameter past the square it just left and floors it again to find the
next square. A ray almost parallel to a square's wall crosses that wall
by less than float precision in that step, so the point can floor back
into the square it had left; unguarded, the walk would find the same
square again until its 96 steps ran out and the pixel would lose every
cloud behind it. A square whose far wall is already behind the ray is
stepped past along the ray's direction.

**Cloud levels (LOD).** One 2 km window reaches about 1 km from the
camera, past a world of four levels but not past more. The window is
level 0 of a clipmap of its own, like the world's but separate from it:
level `k` is another 1024 by 1024 toroidal window of columns with cells
`2^k` times the field's (4, 8, 16, 32 m), so each level reaches twice as
far as the last (1, 2, 4, 8, 16 km). A coarse cell is set where at least
half of the field's cells under it are, counted in four of the field's
columns at the quarters of its square, so a far cloud has the near one's
outline and volume in bigger cubes. The renderer takes as many levels as
reach past the world window's corners: one with four world levels or
fewer, two with five (preset `low`), three with six (`medium`, `high`),
four with seven (`ultra`), five with eight. The clouds fade out over the
last 30 % of the coarsest level, beyond the last terrain. `[clouds]
reach` (1; the A/B panel's "cloud reach", 0.5-3) scales the reach the
levels must cover, so more than 1 adds coarser levels farther out, up to
six (`MAX_CLOUD_LEVELS`), with the cells near the camera unchanged. The
renderer makes room for them when they are first needed
(`CloudPass::ensure_levels`, about 20 MiB of window and shadow map a
level; the existing levels are copied over and only the added one is
filled) and keeps it. A level added to or dropped from the view by a new
view distance leaves the other levels' columns as they are. The view
walks each level over its ring of horizontal distance; the shadow map and
the flat lookup read the finest level that reaches the point. The world's
traversal never sees a cloud cell.

The walk is a chain of dependent memory reads and costs most where rays
graze the cloud band, so it runs for **one pixel of every 4 by 2 tile a
frame** (the eight in turn): `cloud_walk` writes a texel per tile and
`cloud_resolve` writes every pixel, the walked one as walked and the
others from the previous frame's clouds reprojected along their own ray
(at the distance the tile's walked pixel found, accepted when the
distance last frame's walk found there lands on the same pixel, and with
the TAA jitter taken out so a still camera maps every pixel onto itself),
else the tile's walked value. A still camera converges to the
full-resolution walk in eight frames.

**Depth-checked history.** While the camera moves, a pixel whose history
saw the sky through to a cloud would otherwise keep that cloud after a
tree or hill edge moves over it. Each resolved pixel therefore keeps its
first cloud's distance and the distance its clouds were clipped at (its
surface or the layer's far edge). While the camera moves
(`CloudInputs::moved`, the `CLOUD_MOVING` resolve: position, orientation
or field of view changed, not the TAA jitter) a history is dropped when
its cloud lies behind this pixel's surface or when it was clipped at a
nearer surface than this pixel's (the sky just uncovered behind a tree,
whose clouds the history never saw), and the tile's walked value is taken
only when its cloud starts in front of this pixel's surface. A still
camera keeps every history.

**Disocclusion and roll handling.** Two cases arise while the camera
moves. At a leaf's edge the tile's walked pixel often hits the leaf,
which has no cloud in front of it, so the sky just uncovered beside it
would take that empty value and keep it as valid history until its own
walk came round. A walked value therefore has to pass the same test as a
history (its walk not cut off by a nearer surface than this pixel's): the
tile's own when it does, else the nearest one of the eight neighbouring
tiles' that does, else the resolve walks the pixel itself (a gap in the
leaves that no walked pixel saw into). Second, a turn with the camera
pitched also rolls the picture about the screen centre by a fraction of a
pixel vertically per frame; where that rounds to a whole row, each
pixel's history comes from the row above or below, the walked row
alternates every frame too, and half the rows would follow a chain of
histories that never meets a walked pixel, smearing alternate rows of
cloud and sky along every cloud edge. Each resolved pixel therefore also
counts the frames since it was walked (three bits of its stored
distances), and a moving camera drops a history that has gone eight
frames without a walk. All of this lives in a second build of the resolve
(`CLOUD_MOVING`, chosen each frame from whether the camera moved), so a
still camera's resolve compiles without it and pays no extra cost.

**Gap blending for translucent runs.** Through translucent cloud
(`--cloud-density 0.08`) each run of cells takes the light of its entry
face. A run that did not start exactly where the last one ended (a ray
grazing a cell corner, crossing a block wall, or passing a step of an
eroded base comes back into cloud after a hair of air) would be shaded
afresh with its own face's normal, and the whole run behind it would take
a side face's lighter sky term, drawing a fine lattice along 2 m cell
edges. A run that starts a gap after the last one therefore blends its
own entry light with the last run's by `exp(-gap / cell)`
([sky-math §3](sky-math.md#3-the-window-and-the-walk)), so near-contiguous
runs keep their light and only real re-entries after metres of air are
lit as new faces. The opaque default changes little, since almost nothing
is seen past the first run.

`shade.wgsl` composites the result over the scene for the composite, TAA
and exposure passes alike: scene times the clouds' transmittance plus
their light. Distant cells fade out over the last 30 % of the coarsest
level.

## How they are lit

Volumetric shading at the point where the ray enters a run of cells
(`cloud_shade` in `sky.wgsl`):

- **Key light**: a short march from the point towards the sun (or moon):
  seven point samples of the cells over doubling segments (1 to 64 m at
  2 m cells, 127 m in all) count the metres in cloud; Beer's law with
  `light_density` (0.1 per metre: light scattered forward through the
  cloud) in three octaves of multiple scattering, each a forward lobe
  (the silver lining of thin edges against the sun) blended with an
  isotropic one. A face turned to the sun marches through air (bright); a
  face turned away marches into its own cell and the cloud behind (grey);
  a base under a tall cloud marches through all of it (dark).
- **Sky light**: the ambient cube, from above on tops and from below on
  bases (sides half and half), dimmed towards the layer's base (the
  cloud above hides the sky: dark bellies). The light from the sky above
  is the sky **as seen**: it takes the look's `sky_view` gain
  ([lighting.md, tone mapping and look grading](lighting.md#tone-mapping-exposure-and-look-grading)),
  since clouds are part of the sky's picture. Against a brightened sky,
  clouds lit by the physical sky light alone have shaded sides and
  undersides that read dim beige; scaling by `sky_view` keeps them
  neutral grey. The light from the ground below keeps its radiance. The
  default look has no sky gain (`sky_view` 1), so this only matters for a
  look that sets one.
- **White** (`[clouds] white` 0.6): that share of the cloud's
  light turns to a neutral grey of the same luminance (`cloud_white`),
  so clouds under a warm morning sun above green ground read white
  rather than cream; with `albedo` 1 and `ambient` 1.5 the sunlit faces
  are white and the shaded sides light grey. Inside a cloud (no face),
  85 % of the sky light comes from above (`CLOUD_INSIDE_UP`); an even
  split lets the ground's light turn the in-cloud fog brown.

## Shadows and god rays

The cloud shadow map holds one texel per window column (toroidal like
the columns, `r32float`): the transmittance along the key light from the
layer's base at the column's centre, `exp(-shadow * metres in cloud)`,
the walk skipping blocks like the view. Taller clouds throw darker
shadows. Each cloud level has its own map, refilled after a turn of the
light that moves its shadows by the same share of its cell (twice the
angle per level). `cloud_shadow` in `sky.wgsl` projects a world point
onto the base along the light and reads the map of the finest level that
reaches it (bilinear between column centres, 1 outside the window):
`sun_light` multiplies the sun by it (direct light, bounce hits,
translucent surfaces) and the froxel fog its shafts, so god rays fall
through the gaps. The shadow's strength is `shadow` (0.06 per metre of
cloud: 25 m of cloud passes 22 %, 100 m 0.25 %). It fades out as the key
light sinks towards the horizon.

## Reflections and bounce light

A bounce ray that escapes the world, and a reflected or refracted ray
that leaves a water surface, cannot afford a walk. They read the column
where the ray crosses the layer's base (`cloud_flat`): its cell count
gives the opacity and the depth of cloud the key light crosses, its
light is a base's. Lakes reflect the clouds and an overcast sky gives
less bounce light. Rays from above the layer do not see the clouds this
way. The lookup's opacity follows `density` too, so these rays see
translucent clouds as well.

## Cost

Each cloud level holds 16 MiB for its window and 4 MiB for its shadow map.
Off (`--clouds off`), nothing is dispatched and frames are byte-identical
to a world without clouds. The field pass runs only on a frame with new
columns or a shadow-map band to fill: when the window moves it evaluates
only the uncovered strips, and when the key light turns it refills one
eighth of each level's shadow map a frame for eight frames. The view pass
walks one pixel in eight each frame, so its cost grows with the number of
levels and with how much cloud the rays cross; translucent clouds
(`--cloud-density 0.08`) cost more than opaque ones because rays walk
farther before the light is used up. The moving camera's resolve adds
work only while the camera moves. The "clouds" and "cloud_view" rows of
the pass timings report the times on a given machine.

## Configuring and extending

- `sky.toml` `[clouds]` (serde, `deny_unknown_fields`): `cell_m` (2; 0.5
  to 64), `altitude_m`, `height_cells` (at most 128), `coverage`,
  `scale_cells` (the two 2D lattice periods), `erosion`, `erosion_cells`
  (the two 3D lattice periods), `base_lift_cells`, `density` (2),
  `light_density`, `albedo` (1), `white` (0.6), `wind_factor`, `ambient`
  (1.5), `shadow`, `seed`, `reach` (1, 0.25 to 8: how far the cloud
  levels reach as a multiple of the terrain's reach).
- The A/B panel's "cloud coverage" and "cloud reach" change them live,
  and "save to pack" writes them into the pack's `sky.toml`
  ([settings.md](settings.md#5-the-ab-panel-f3)).
- `--clouds on|off`, `--cloud-coverage C`, `--cloud-density D` (0 to
  16); the overlay's "Sky and time" pane has the switch, the coverage,
  the density and the base height.
- A game reads the field through `CloudSettings::field` and
  `CloudSettings::drift` (for shade or a weather display), or replaces
  the look with its own `sky.toml`.

## Rejected designs

| Rejected | Instead | Why |
|---|---|---|
| Smooth high-resolution volumetric noise clouds | voxel cells shaded as a volume | matches the voxel aesthetic and sits directly in the world volume |
| Faces lit like solid blocks | a short march to the light per entry point | combines soft volumetric lighting with sharp voxel geometry |
| Cloud occupancy from shader noise | an integer field in core with a WGSL twin | deterministic cell occupancy across every machine and in replays |
| Bilinear 2D octaves | smoothstep octaves | bilinear peaks make pointed spires |
| A window re-evaluated whole when it moves | a toroidal window, strips only | a fast flight crosses a 16 m block every few frames |
| A walk at every pixel | an eighth of the pixels a frame with reprojection | the walk is latency bound |
| A ray split in near and far segments walked by two threads | one thread per ray | the far segment's work is wasted behind opaque near clouds |
| Clouds as world voxels | a render-side volume | not editable, not collidable, no streaming or simulation cost; the world stays the ground |
| Clouds lit by the physical sky only | the sky above as seen (`sky_view`) on clouds | against a brightened display sky their shaded sides read beige |

## Known limitations

- A coarse cloud level's cells are a majority of four of the field's
  columns under them, so a cloud changes shape a little where the view
  hands it to the next level (as the world's levels do).
- TAA reprojects cloud pixels as their background; the cloud view's own
  reprojection takes the history where the camera moves fast, so cloud
  edges can lag a frame or two in a fast flight. The history is fetched
  at the nearest pixel, so a moving camera's cloud edges drift up to a
  pixel or two from where a full-resolution walk puts them until the
  pixel is walked again (at most eight frames), and a pixel uncovered by
  a moving leaf takes a walked value from up to a tile away, so its
  cloud edge can sit a few pixels off for those frames.
- Beyond the coarsest cloud level's window there are no clouds; the haze
  hides most of the edge.
- A translucent run of cells is lit by the light of the point where the
  ray entered it, so the far side of a long thin run is not lit
  separately.
