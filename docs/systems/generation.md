# Generation

How the default world is made: the relief, rock strata, biomes, grass and
flowers, caves, sinkholes, props, trees and their leaves, seas, lakes and
rivers, from one seed, bit-exact on every machine and thread count. The
maths (noise, formulas, constants) is in
[generation-math.md](generation-math.md).

See [extending.md](extending.md#a-generator-feature) for the stage pipeline
API and how games customize or add stages.

## Contents

1. [Where it sits](#1-where-it-sits)
2. [The stages and their phases](#2-the-stages-and-their-phases)
3. [Relief](#3-relief)
4. [Strata and rock](#4-strata-and-rock)
5. [Biomes](#5-biomes)
6. [Grass, flowers and the forest floor](#6-grass-flowers-and-the-forest-floor)
7. [Water and caves](#7-water-and-caves)
8. [Props](#8-props)
9. [Trees and leaves](#9-trees-and-leaves)
10. [The world seed](#10-the-world-seed)
11. [Tools](#11-tools)
12. [Configuring and extending](#12-configuring-and-extending)
13. [Costs and the brick pool](#13-costs-and-the-brick-pool)
14. [Rejected designs](#14-rejected-designs)
15. [Known issues](#15-known-issues)
16. [Structures](#16-structures)

## 1. Where it sits

```
 content pack generator.toml ──> TerrainConfig ──> GeneratorPipeline (seed)
                                                     │ stages in order:
   relief → strata → biomes → caves → ores → grotto → collapse → flora → props
      → trees → formations → islands → water → structures
                                                     │
 lithium-stream workers ── generate_packed(lod, chunk) ──> PackedChunk ──> World
 gen-stats, --gen-preview, golden tests ── surface_at / generate_box
```

A chunk at any level is a pure function of the seed, the pack's
`generator.toml` and the chunk's coordinates: streaming
workers generate in any order on any thread, every level shows the same
mountains, lakes and trees at its own voxel size, and neighbouring chunks
agree at their borders because every test is made at voxel centres in
world metres. `lithium_gen::GENERATOR_VERSION` is written into saves
and recordings; golden chunk hashes of the engine test world
(`crates/lithium-gen/tests/golden.rs`) pin the generator and change only
with a version bump.

Everything a stage uses is a serde field of its `[[stage]]` table,
hashed into the pipeline's `stable_hash`, which saves and
recordings check. `--no-water` changes the config
before the pipeline is built, so it is part of that hash.

## 2. The stages and their phases

The stages of the default pack
(`crates/lithium-content/pack/generator.toml`), in order:

| Stage | What it adds | Code |
|---|---|---|
| `relief` | The ground height: continents, mountains, valleys, plateaus, terraces, the hills (the `biomes` stage's region landforms when it has them, §3) | `terrain/relief/`, `terrain/regions/` |
| `strata` | Soil, sand, gravel, rock bands on cliffs, karst limestone (§4) | `terrain/strata.rs`, `stages.rs` (`fill_terrain`) |
| `biomes` | The biome of each column: ground, grass, flowers, tree and shrub densities (§5) | `terrain/biomes.rs`, `stages/biomes.rs` |
| `caves` | Tunnels, caverns, entrances; the deep floors, shafts and lava (§7) | `terrain/caves.rs`, `field.rs` (`cave`), `deep_caves.rs` |
| `ores` | Ore veins where cave walls cut them (§7) | `terrain/ores.rs`, `stages/underground.rs` |
| `grotto` | Dripstone, crystal clusters, glowing mushrooms and moss in the deep floors (§7) | `terrain/grotto.rs`, `stages/underground.rs` |
| `collapse` | Sinkholes: collapsed caverns with rubble cones | `terrain/collapse.rs` |
| `flora` | Grass blades, flowers, clover, pebbles, mushrooms (§6) | `terrain/flora.rs` |
| `props` | Boulders, outcrops, moss, fallen logs and stumps (§8) | `terrain/props.rs`, `deadwood.rs` |
| `trees` | Trees and shrubs of the species table (§9) | `terrain/trees/` |
| `formations` | Spires, hoodoos and arches (§3) | `terrain/formations.rs`, `stages/landmarks.rs` |
| `islands` | Floating islands with their own grass, flowers and trees (§3) | `terrain/islands.rs`, `stages/landmarks.rs` |
| `water` | Seas, lakes with outlets, static rivers with valleys (§7) | `terrain/water.rs`, `rivers/` |
| `structures` | Ruins on placement sets: layouts fitted to the ground and weathered (§16) | `terrain/structures/`, `stages/structures.rs` |

Every chunk runs four phases over every stage in this order
([pipeline.rs](../../crates/lithium-gen/src/pipeline.rs)): **bounds**
(what height range the columns span), **features** (trees and props that
reach in from outside; the cave field is sampled here so a box it cannot
carve may still be uniform), the **fast paths** (an empty sky box or a
uniform deep box costs only the bounds), **columns** (per-column materials,
the biome, water surfaces) and **fill** (the voxels). Columns are
interpolated from a coarse grid of relief samples, shared between the
chunks of a window column through a height cache
(`terrain/height_cache.rs`); grown trees are shared through a tree cache
(`trees/cache.rs`, `TreeCache`). The rows of a chunk column also ask the
same x-z queries: the water and structures near it, its props and which
plant cells hold a plant (with the plant's height range, so a row grows
only the plants reaching it). Those answers are kept per x-z box in
`BoxCache`s (`terrain/box_cache.rs`); at the coarse levels a box is
hundreds of metres wide. A plant cell is turned away on its hash and two
cheap noises before its ground is sampled, against the biomes' largest
densities (`trees/caps.rs`), and its chance is tested before its slope
(four more height samples). Rivers and lakes are cached by cell the same
way (`RiverCache`, `LakeCache`) behind read-write locks, so the
simulation can build the river flows of every chunk column in reach on
all of its pool's threads at once. All of these caches hold pure
functions of their key, so caching cannot change a world.

The river flows of a chunk column (`river_flows`, presentation and object
drag) test each 8 x 8 block of columns against the segments near it only
(`River::channel_segments`, [water-math](water-math.md) "The flow
codes").

## 3. Relief

The relief (`ReliefConfig`, `terrain/relief.rs`) is one function of
`(x, z)` built from the noise library ([generation-math §2](generation-math.md#2-the-noise-library)):

- **Continents.** A slow fBm on domain-warped coordinates (2.4 km
  wavelength, warped by up to 70 m) sets the base: sea floor (-18 m),
  coast, lowland (3.5 m), upland (26 m).
- **Hills: the landform regions** (`terrain/regions/`). A Worley field on warped coordinates splits the land
  into regions of about 700 m (`[stage.regions]` of the `biomes` stage);
  each takes one landform drawn from the weights of the biome at its site
  (`landforms = { plains = 35, rolling = 40, knolls = 25 }` per biome)
  and neighbours blend over 150 m. The default pack's six
  (`[[stage.regions.landform]]`, every parameter content): **plains**
  (1-2.5 m of swell over 400 m: the flat ground), **rolling** hills
  (12-30 m hollow to crest over 150 m, six octaves), **downs** (ridges
  20-45 m with one steeper scarp, 450 m), **knolls** (domes 6-14 m high,
  about 50 m across, on half of the 110 m cells), **mesas** (two 14 m
  sheer steps) and **foothills** (ridges 20-80 m, growing towards the
  mountain mask). Each is its own fractal (3-6 octaves, scaled to a
  known spread so the amplitude is the real hollow-to-crest height) on
  one two-level shape warp shared by all of them (260 m and 70 m; each
  landform sets how far it moves). **Plains level the frame under
  them** (`flatten_permille`, 1000 for plains): the continent's slope
  goes to the region's level (its site's continent ground, never below
  the lowland), terraces, plateaus and valleys fade out, and the
  mountain mask's outer tail fades so a range rises from the plain at
  its foot. A micro relief of 0.5 m at 6 m wavelength covers the ground
  that is not levelled. The layer is the only source of hills (a pack
  without region landforms has none). The
  biomes at the sites read the relief's frame (the relief without
  hills), so there is no cycle; valleys, terraces, canyons and chasms
  cut the sum where the ground is not levelled.
- **Mountains.** Inside a mountain-region mask (about 45 % of the land) a
  ridged multifractal (380 m, three octaves, up to 185 m of ridge height
  before the erosion profile) adds sharp ridges with detail gathering on
  the crests and smooth valleys between.
- **Erosion** (`erosion_wavelength_m`): a slow field
  (1.8 km in the default pack) in `[-1, 1]` that the relief and the biomes
  both read, so the biome on a piece of land belongs to its shape. Two
  **profile splines** (`erosion_mountains`, `erosion_hills`: content
  tables of `[erosion, factor]` points through which a monotone cubic
  runs) scale the mountains (1.25x where erosion is lowest, 0.45x where
  it is highest) and the region landforms' hills (1.15x to 0.5x): low
  erosion stands tall sharp land, high erosion wears it to plains. The
  relief also reports the **ridge fold** (`ReliefSample::fold`, -1 on a
  valley's line rising to 1 on the ridges between, folded from the
  valley field), which surface rules can test. No erosion field: 0
  everywhere, every factor 1.
- **Crags:** on a masked share of the mountain flanks the
  ground steps in 30 m terraces whose risers are sheer, so mountains show
  rock walls with ledges instead of only smooth slopes.
- **Valleys** follow the zero lines of a slow field (900 m) and cut 18 m
  through lowland and mountains alike, never below 1.5 m.
- **Canyons and gorges:** in canyon regions of the uplands and
  mountains, a 35 m cut with a flat floor and walls in four steps (sheer
  risers, ledges) follows the zero lines of a 1.1 km field; rivers that
  find one run down it.
- **Chasms:** in chasm regions, cracks about 5 m wide (wider
  and narrower along their length) with vertical walls drop 40 m.
- **Sea cliffs** (the relief's `sea_cliffs` profile):
  where the erosion is low the land takes a step of up to 26 m (9 m at
  erosion -0.1, none over 0.15, the height swinging by a quarter along
  the coast) just seaward of where the continent meets the sea, so the
  cliff stands in the water. The step follows the continent at a point
  moved by up to about 120 m, so the coast has headlands, coves, beaches
  under the cliff where the step moves inland, and detached stacks
  (`gen-stats --find sea-cliff` lists them).
- **Fjords** (the relief's `[stage.fjords]`,
  `terrain/relief/coast.rs`): where a valley (the valley
  field's zero lines) reaches a coast of low erosion it becomes a
  U-shaped trough, flat-floored with walls over the outer 45 % of its
  width, cut after every other relief form so it slices through
  mountains, plateaus and sea cliffs alike. Its floor falls from 3 m
  over the sea at the head to the `depth` profile's depth at the coast
  (default pack: 35 m at erosion -1, 28 m at -0.45, none from -0.15),
  it narrows towards the head, and it runs on at depth out to sea until
  it fades into the sea floor, so the sea fills it: long, winding inlets
  between walls of banded rock, some joining two coasts as a sound.
  `gen-stats --find fjord` lists them.
- **Detail** (the relief's `[stage.detail]`, `terrain/relief/detail.rs`): the texture on top of the sweeping forms, so the ground
  is bumpy up close. A domain-warped fBm from 40 m down to under a
  metre, each octave shaped between billows (rounded hummocks with
  creases between them: level, worn ground) and ridges (sharp crests:
  steep, mountain, low-erosion ground); its amplitude is 2.5 m on level
  ground, up to 4.5 m more on steep ground and 3 m more on mountains,
  scaled by an erosion profile (1.3 where the erosion is low, 0.6 where
  it is high) and each biome's `roughness_permille` (badlands 1.4, the
  alpine and volcanic 1.3, a meadow 0.9, a swamp 0.4, the desert's dunes,
  the glacier and the basalt 0.3, a salt flat none), and fading on valley
  floors and to nothing at the sea level (no puddles on a beach). Level
  ground keeps its metre-scale octaves (gain 0.62: hummocks), steep
  ground loses them faster (0.34: broad bumps, so its rock and soil do
  not speckle). On steep ground **gullies** run down the fall line (one
  in most 10 m cells, 20-40 m long, 3-6 m wide, up to 1.6 m deep) and
  **outcrops** (rounded knobs with steep sides, in 30 % of 9 m cells, up
  to 1.5 m tall) poke through, their faces turning to rock; on level
  ground the outcrops are low boulders. The slope is the ground's
  without detail on a fixed 8 m lattice (memoised per thread), so the
  detail is a pure function of the point: chunk borders and levels of
  detail agree. Seas, lakes and rivers are laid out on the ground
  without it (`Fields::water_ground`): their sites, levels and courses
  follow the land's forms, not its bumps, and their own banks contain
  them on the bumpy ground.
- **Plateaus** lift a region to a flat top 14 m over the upland behind a
  steep rim; **terraces** step the uplands and mountain flanks in 4.5 m
  ledges with steep risers, where the strata show as cliffs.
- **The spawn** (`terrain/spawn.rs`). A session
  without `--camera` starts at `GeneratorPipeline::spawn_point`: a point
  drawn from the world seed in a 3 km disc (`spawn_search_m`), then the
  first safe landing on a square spiral of candidates 16 m apart (dry,
  1 m over the sea, no water within 4 m, no 1 m step steeper than
  `spawn_slope_permille` 0.5 under a 3 m foot, no lava, no tree, shrub,
  formation, floating island or sinkhole within 3 m, and ground under the
  caller's ceiling). The app's ceiling keeps the default camera's eye
  (2.5 m) under the pack's cloud base (`sky.toml` `[clouds] altitude_m`;
  none when `coverage` is 0; `CloudSettings::base_m`), the headless
  server's the player's eye (`player.toml` `eye_m`): in mountains the
  only gentle ground near the start can be a summit inside the clouds,
  and a view from there is one flat grey. The reference seed
  therefore keeps one fixed start (WORLD_SEED.md); `--spawn origin|X,Z`
  overrides. The optional **spawn meadow** (a flat 4.5 m disc at the
  origin, `spawn_radius_m`) and the biomes' spawn pull (`spawn`) remain
  as options a game may set, off by default. `origin_x_m`/`origin_z_m`
  move the noise under the origin.

**The Scar** (`terrain/scars.rs`, the relief's
`[stage.scars]`): common cataclysm craters, with one candidate per
2 km cell, 60 % present, radius `R` 250-550 m. Inside one
the ground is pressed towards the crater's **level** (the mean of the
ground at its centre and on a ring at half its radius, memoised per
thread) by a `flatten` profile of `q = d / R` (fully flat to `q` 0.34,
fading out by 1), and shaped by a `profile` of `q` in per mille of `R`:
a **glassed bowl** 30 m deep under a 500 m crater with a low central
peak (`q` < 0.24), an **ejecta ring** 13 m over the level at `q` 0.335,
roughened by a 3 m ridged noise, an **ash blast field** sloping out to
`q` 0.75 and a **fringe** to `q` 1. The outline wobbles 8 % by a noise
of the direction. Pressed ground never lies under 2 m over the sea (a
crater on low land is shallower, not flooded), a crater whose ground is
in the sea is refused, and no lake, river source, formation or spawn
sits where the **scar influence** `1 - q` is over 0.2. The influence is
a public field (`GeneratorPipeline::scar_influence`, `scar_at`): the
biomes switch to the `scar` biome on it (§5), surface rules zone the
crater by it, trees and shrubs thin out from 0.12 to none at 0.4, and
fallen trunks lie radially away from the centre (§8); the `structures`
stage decays ruins harder near one (§16). `lithium gen-stats --find scar`
lists the craters near a point with a camera for each.

**Tepuis** (`terrain/tepuis.rs`, the `biomes` stage's
`[stage.tepuis]`): table mountains with sheer walls. One candidate per
420 m cell, 30 % present, standing only where the climate at the site
picks a host biome (default pack: jungle and savanna, the Gran Sabana
look) and no crater reaches it. Radius `R` 50-110 m, top 60-130 m over the site's **level** (the mean
ground of its centre and a ring at 0.8 `R`, memoised per thread like a
crater's). The outline is a blob, not a circle: the distance to the
centre moves by a slow fBm (18 m, 90 m wavelength) and a short noise
(1.2 m, 7 m) that flutes the wall with vertical grooves. A `wall`
profile of the signed distance `e` outside that outline gives the height
in per mille of the tepui's: flat top inside, a wall from 99 % to 21 %
across under 3 m (near vertical), a steep lower step and a talus apron
out to 40 m where the land takes over; the land under the apron is
pressed towards the level so the foot sits on even ground, and nothing
ever lowers the land. The top carries a 1.5 m micro relief (45 m). The
**top influence** (1 on the top and wall, 0 past 6 m out) switches the
biomes to the top biome (`cloudtop`: alpine turf, moss patches, glow
flowers, dwarf pines and ferns, weathered rock outcrops by a surface
rule; its wall bands sandstone, stone and limestone with vine and moss
streaks down the face by two slope rules). `lithium gen-stats --find
tepui` lists them with a camera for each.

**Formations** (`formations`): one candidate per 90 m cell
(none within 170 m of the spawn), each `[[stage.formation]]` rolled by
its chance and region: **spires** (needles 18-50 m tall stepping in
every 3 m), **hoodoo** groups (two to five columns waisted under wider
sandstone caps) and **arches** (a rib on two feet, 18-38 m span, 14-30 m
high). They are rock of the strata's bands, with a noisy surface, and
overwrite what is inside them.

**Floating islands** (`islands`): at most one per
320 m cell (45 %), 130-220 m over the sea and at least 50 m clear of the
ground, 14-38 m across: a meadow top (grass over a metre of soil) with
blades, flowers and trees of their own species list (`pompom`, `birch`
by default; any species of the `trees` stage), over a ragged hanging
underside of banded rock.

`--gen-preview` (§11) draws the relief as a hillshaded height map.

## 4. Strata and rock

`strata` (`StrataConfig`) decides what a column is made of by its height
and slope: generic soil (`grass` over `dirt` in the default pack, which
the biome replaces by its own ground) on gentle ground, sand on the shore,
dirt and gravel on steep slopes, and on cliffs and terrace risers (slope over 1.3) **rock
bands**: 2.5 m of rock behind the face in horizontal layers 1.1 m thick
whose order (stone, limestone, sandstone, repeating with a hash per layer)
undulates by up to 1.5 m, so cliffs read as sedimentary rock from
kilometres away. Boulders take the same bands by height (§8).

**Exposed faces show their bands to the foot:** a cliff
column's bands reach down to its lowest neighbour's ground, so a 40 m
canyon or chasm wall is layered all the way down, not just its top 2.5 m.

**Materials are roles, named in the pack:**
the stage's `rock`, `soil`, `subsoil`, `beach` and `scree` keys (default
pack: `stone`, `grass`, `dirt`, `sand`, `gravel`) and its `bands` and
`karst` are material names, resolved to ids once when the pipeline is
built. The resolved roles (`Terrain::strata`, `StrataParams::is_soil`,
`is_subsoil`, `is_beach`, `is_scree`) are how the other stages recognise
a surface: the biome replaces soil and steep subsoil, trees, shrubs and
logs stand on soil, fewer boulders lie on the beach, pebbles favour scree,
mushrooms grow on soil and subsoil. A pipeline without a `strata` stage
has no roles (`StrataParams::bare`), so `trees` and `props` need `strata`
(a pipeline that lists them without it is refused).

**Karst:** in strong cave regions the rock under the soil
is porous limestone instead of stone, so the water simulation finds
natural absorbers next to the caves the water runs into. The deep fast
path keeps whole karst boxes uniform. The limestone starts right under
the soil, so it adds no second rock boundary.

## 5. Biomes

`biomes` (`BiomesConfig`) gives every column a biome from its climate:
a temperature, a moisture and a **weirdness** field (slow fBm), each
biome a point in that space. The common biomes sit at weirdness 0; the
rare ones (mushroom, volcanic, fairyland) far out on it, so they show
only where the weirdness field strays. Wavelengths of 600/500/450 m keep
biomes easy to reach on foot: a patch is about 120-320 m across. Biomes
are defined in `generator.toml`:

| Biome | Ground | Grass and flowers | Trees and shrubs | Landform, rock |
|---|---|---|---|---|
| meadow | grass | dense, 6-12 voxels, six flower colours, clover | sparse oaks, maples, birches, pom-poms, blossom | the spawn biome |
| forest | moss | sparser and shorter, bare floor in patches | dense (95 % of cells): oaks, maples, pines, birches; ferns | mushrooms |
| steppe | dry turf | dry straw mixed in | very sparse pom-poms | hoodoos |
| tundra | snow over gravel | short | pines, spruces | by altitude (lapse) |
| swamp | mud | dark, moss understorey, reeds on the shore | oaks, birches, willows | |
| desert | dune sand, sand patches | almost none | saguaro cacti, palms, scrub | dunes; hoodoos, arches |
| badlands | red sand, orange clay patches | sparse gold | dead trees, scrub | mesas, red/orange/cream clay bands |
| jungle | dark leaf litter | dense deep green, orange and pink flowers, reeds | kapok giants and jungle trees with vines, palms, ferns | |
| savanna | dry turf, dirt patches | tall gold grass | lone flat-topped acacias, palms, scrub | hoodoos |
| taiga | snow, moss patches | sparse | dense snowy spruces, pines | |
| alpine | alpine turf, stone patches | short, white, blue, violet and pink flowers | dwarf pines, spruces | rocky meadows above the tree line |
| volcanic | ash, basalt patches | almost none | dead trees | volcanoes with lava craters, lava pools; basalt bands |
| mushroom | mycelium | lilac, glowing flowers | giant toadstools and glowcaps, small mushrooms | |
| riverlands | grass | lush, reeds on the banks | willows, poplars, oaks | flats cut by channels below the sea |
| fairyland | pastel fairy turf | pink and lilac blades, glowing flowers | fairy trees (pastel clumps, lavender strands), blossom, fairy bushes | |

The temperature cools with altitude (a lapse above 30 m). The regional
noise can also make lowland cold, which gives cold biomes (lowland
alpine, lowland taiga) at the sea.

The two nearest biomes in the climate space blend over a band (about
32-64 m of ground): continuous parameters (densities, heights, tree
chances, landforms) are mixed, categorical ones (ground material, colour
ramp) are dithered per column by a hash. (An optional `spawn` biome
pulls the climate near the origin; off by default.) The
biomes also weigh the region landforms of §3. **Landforms** are part of
the ground height every stage sees: desert dunes, badlands mesas in two
sheer steps, volcanoes (cones up to 75 m with a crater of lava, lava
pools on the plains) and the riverlands' flats (low ground pulled
flat, at most 6 m down), cut by channels that reach below the sea so the
water stage fills them; and the salt flats' **playa**: the floor sunk 2.5 m by the biome's share and pulled up to 6 m
towards the land's smoothed level (its height on a 96 m lattice,
interpolated), so terraces, hills and the desert's dunes are levelled
away; the pull fades where that level slopes over 3-8 % (a dry lake lies
in a basin, not on a hillside), and rare buttes (two 9 m steps of the
mesa field, 6 % of the floor) stand well inside it. A playa also scales
the other biomes' landforms by what its share leaves, so no dune crosses
its floor. The **karst** biome's towers (`landforms/karst.rs`; the
jungle's climate on land of erosion over 0.3, the jungle keeping under
0.15): one candidate per 90 m cell at 65 %, radius 12-26 m, 31-70 m
tall, standing in full where its centre's biome (at the land's smoothed
level) is the karst, as a volcano's cone does; the profile
$(1 - q^4)^{0.375}$ of the distance over a wobbled, fluted radius gives
near-vertical flanks and a rounded top, and the plain between them is
pulled 80 % towards the smoothed level like a playa's floor. On low
coasts they stand in the sea (a drowned tower karst). The biome's
limestone bands, vine and moss streaks and jungle flora dress them; a
tower's upper columns may fall in a neighbouring biome by the altitude
lapse and take its bands. A **glacier**'s crevasses: the zero lines
of a noise stretched along x, 70 m apart, cut cracks a few metres wide
with sheer walls 14 m down, only where the glacier's share is over 0.6.
The `glacier` biome is the coldest climate's wetter half on young land
(erosion under 0), so in the default pack it caps the cold high ranges:
snow with wind-scoured blue ice patches, ice-banded cliffs (its bands:
ice, ice, ice, snow), gravel moraine patches, and seracs (a formation
spire of ice capped with snow, 6-16 m, in every cell's region). Its
**ice fields** (the crevasse landform's
`flatten_permille`): cold land here is high ground (the climate's
lapse), so a lowland ice sheet would never form; instead the glacier
fills its hollows with ice up to the land's smoothed level (its height
on a 96 m lattice, interpolated) plus 6 m, without detail, so flat
snowfields and ice tongues lie between the peaks, which poke through as
nunataks, and the crevasses cut into the fill. The
**basalt** biome's column fields (`landforms/columns.rs`; the
volcanic climate on land of erosion over 0.3, the volcanic keeping under
0.15): hexagons of 2 m side (3.5 m across) in patches where a fBm of
110 m wavelength read at each column's centre is over a level set by the
share (55 %: patches of roughly 40-150 m), each column 1.75-5 m tall by
its cell's hash, the ground under a patch levelled 90 % so the tops are
flat. Basalt ground with volcanic ash patches, basalt bands, moss by the
water; the rest of the biome is a dark lava plain. **Coastal column
fields** (`terrain/biomes/coast_columns.rs`, the biomes'
`[stage.coast_columns]`): a `basalt_coast` biome takes over by a mask,
as a crater's or a tepui top's does, where three things meet: a 900 m
noise over a level that leaves a fifth of the land in stretches, ground
of the relief under the landforms from 3 m under to 9 m over the sea
(fading over 5 m more), and the coastal strip of the relief's land share
(0.6-0.999: the shallows to a few hundred metres inland). Its columns
(up to 6 m, in patches of a 70 m noise over 75 % of it) step down into
the sea: dark basalt with stone bands, moss patches and moss by the
water, dry tufts, few trees (`gen-stats --find coast-columns`). The biome is
last in the list because biome indices seed some landforms (a karst
tower's among them): one inserted mid-list would change the world. Every
biome near the climate point adds its
landform by a share that is continuous where three biomes meet, so no
landform steps at a biome junction. A biome's **bands**
replace the strata's rock on its cliffs; its **patch ground** covers a
share of it in patches, bare of blades, with a fringe where the blades
thin out (`patch_fringe_permille`) so a patch's edge is not the cut edge
of a mat. The table, its materials and every number are
content (`[[stage.biome]]`), so a game adds a biome by adding a table
([extending.md](extending.md#a-generator-feature)).

**Erosion and the scar.** A biome may name the
erosion range it belongs to (`erosion_permille = [lo, hi]`): inside it
the erosion adds nothing to the biome's distance in the climate space,
outside it the distance to the range, so a biome of worn plains loses to
its neighbours on young sharp land. The default covers the whole field;
in the default pack the swamp and the riverlands keep to erosion over 0
and the alpine meadows to erosion under 0.2. The stage's `scar_biome`
(default pack: `scar`) takes over from the climate's biomes by the scar
influence alone: it blends in from 0.12 and holds alone over 0.25
(`scar_blend_permille`), with a dithered edge like any biome border.
The tepuis' top biome (`[stage.tepuis] biome`, `blend_permille` 0.3 to
0.7) takes over the same way by the top influence; neither masked biome
is ever chosen by the climate.

**Surface rules** (`terrain/surface_rules.rs`). A
biome's ordered `[[stage.biome.surface_rule]]` tables: the first rule
whose every condition holds sets the column's top voxel, the layer under
it and its depth, and the share of blades it keeps. Conditions are
inclusive ranges of the slope, the height over the sea, the scar
influence, the erosion, the ridge fold, a band of a noise of the
rule's own wavelength (patches and streaks), the edges of a Worley cell
pattern (`crack_cell_cm`, `crack_width_cm`: cracks between polygons)
and nearness to water (a lake's or river's bank within
`near_water_cm`, or the sea's waterline).
A rule with a top material turns a banded cliff column into that
material down its face. The scar biome's eight rules zone a crater:
slag with obsidian glints in the bowl, slag and obsidian on its inner
wall, shattered and cracked stone on the ejecta ring, ash with charcoal
patches over the blast field, the biome's ash and dry grass in the
fringe. The salt flats' (`salt_flat`: the desert's climate on
land of erosion over 0.45, the desert keeping to erosion under 0.2 so
its dunes fade out before a flat) lay a white crust (`white_stone`)
cracked into 4.5 m polygons by 22 cm lines of brown clay, damp cream
clay in broad patches, and blown sand on any slope over 0.18. The rules
run per column on fields the stage samples on its grid already, so they
add no voxels.

## 6. Grass, flowers and the forest floor

`flora` (`terrain/flora.rs`) grows, per level 0 column: a **grass blade**
one voxel wide, 4-20 voxels tall in meadows (every height within the biome's range, the taller ones sparser; `grass_scale_permille` 350 thins the whole world), with a base-mid-tip colour ramp from the
biome, combed one or two voxels along a slowly turning wind (the lean the
sway starts from, [wind.md §6](wind.md#6-how-foliage-moves));
**flowers** on stalks with 2-4 voxel heads in the biome's colours, denser
where the patch noise is high; **clover** (the understorey) between the
blades; pebbles and, on the forest floor, mushrooms.

**Density.** A column grows a blade with the biome's `density_permille`
times the stage-wide `grass_scale_permille` (default 1000, one knob for
the whole world's sparseness), times the local grass noise and the
patch fringe; columns without a blade may carry the understorey.

**The forest floor:** under a full canopy a share of the floor
is bare moss and litter in patches (`bare_floor_permille`, forest 750,
swamp 300, scaled by the local forest density): no blades or clover where
the patch noise is low. It reads as a shaded forest floor with mushrooms
and light patches of grass, and it keeps a dense forest inside the brick
pool (§13): bare moss packs into far fewer bricks than grass. Inside a
**closed stand** (§9) the biome's `[stage.biome.stand]
bare_floor_permille` (forest 950) takes over, blended in with the stand
amount.

**Levels.** Level 0 grows every blade; level 1 merges the 2x2 level 0
columns under each of its columns (the tallest blade, half as tall, a
flower head if any of the four has one); levels 2 and coarser grow no
grass blades but **keep their colour**: the top voxel of each
turf column takes the colour of the blade tips over it (the first blade
or flower among four hashed level 0 columns under it, else, with a
chance of `coarse_hide_permille` / 1000 times the grass density, a blade
of the column's kind), and so does the riser of a step down to a
neighbour (`terrain/flora/coarse.rs`). Without it the bare turf, much
darker than the tips, would draw the level hand-over as a ring;
`gen-stats --albedo-scan` measures that step.

The cover is a content setting of the `flora` stage,
`coarse_hide_permille` (default 6000). Level 1's standing blades hide its
bare ground from every view but straight down, so level 2 needs more cover
than level 1's footprint to match it. What remains at grazing views is
bare ground (dirt, gravel) beside the grass, which level 1's blades hide
and flat coarse voxels cannot.

**Optional level 2 blades and bare-turf hiding** (off by default).
`blade_lods = 2` grows blades at level 2 too: each column draws one of
the 2x2 level 1 blades under it, picked by a hash, at half height
(`lod2_blade`), and the coarse colouring starts at level 3.
`coarse_bare_permille` (0 is off) gives a bare turf column beside a sward
a blade colour with a chance of this many thousandths times its eight
neighbours' mean grass, of the grassiest one's kind. Both are written
into the config hash only when set.

**Reeds past level 1.** Reeds are sparse (at most 12 % of the shore's
columns in the default pack's swamp and riverlands) but 1-1.4 m tall, so
from a distance a reed bed hides the sand and the water behind it. Level 1
keeps them (it merges the 2x2 columns' tallest blade, and a reed is the
tallest). Levels 2-4 stand reed stalks (`place_coarse_reeds`): each
column grows one stalk, as wide as the column, with probability
min(1, p·2^L) for level 0 density p, as tall as a level 0 reed in that
level's voxels (at least one), upright, its top voxel the cattail head
where the reed has one. That density keeps the bed's side area per unit
of ground, what a view along the shore sees ([maths
§6](generation-math.md#6-flora-and-the-forest-floor)); the any-rule
level 1 uses (any of the 4^L columns) would raise it to a wall. Where
reeds stand, the turf colour samples the grass alone (the stalks show the
reeds); level 5 and coarser, whose voxels are taller than a reed bed (the
flora's 1.65 m bound), stand none and colour the turf by the reeds.

## 7. Water and caves

**Seas** fill every column below the sea level. **Lakes** (at most one per
128 m cell) sit at the lowest of six hashed points of their cell, a hollow
the relief made (measured, with the rims and the rivers' courses, on the
ground without the terrain detail, §3); the level is the lowest ground on the shore and bank
rings less a margin, so every lake is contained. A biome scales the
chance and the size of the lakes of cells whose middle lies in it
(`lakes_permille`, `lake_radius_permille`): the default pack's **moor**
(the cold climate's wettest corner, -600/850) has a lake in nearly every
cell that finds a hollow, 4.4-9.9 m across (tarns); the moors lie on
cold, mostly rugged high ground where many sites fail the rim test. Its ground is levelled as a playa's (no sink), moss
and mud with dry tussocks, heather (violet and pink flowers), mud by the
tarns, reeds, birches, bushes and standing dead trees. A biome's
`lake_ice` freezes its lakes (`terrain/water/ice.rs`):
the water's top `lake_ice_cm` (at least a voxel at every level) is that
material, the water under it (default pack: the snowy taiga 50 cm, the
tundra 40 cm, the glacier 60 cm; `gen-stats --find frozen-lake` lists
them). A biome's
`cenotes_permille` makes that share of its lake sites **cenotes**
(`water/cenote.rs`, the water stage's
`[stage.cenotes]`): a round shaft 15-30 m across with sheer walls (the
ground outside the shore is left as it is), still water 4-7 m under its
lowest rim and 3-5 m deep on a flat bed, no bank and no outlet; the rim
must vary by at most 6 m and stand the least drop over the sea, and the
water never stands under the sea level (a low shaft holds the sea's
level, the water table). Rim to bed is at most 12 m, above the channel
floors and the deep floors, which are not capped under water; the
near-surface caves are capped under it as under any lake. In the
default pack 70 % of the karst's lake sites (its chance doubled) and 40 %
of the jungle's are cenotes. Their walls
show the strata's soil and rock (no limestone, vines or roots: the
surface rules dress tops, not the walls a lake cuts). Every lake whose land
falls away within reach gets an **outlet** at its spill point: a notch
50 cm under the level and a channel of up to 14 m running on until the
ground drops below its lip, the source of a fall for the water simulation.

**Rivers** (`terrain/rivers/`)
are static, flat channels of still water at one level running from an
inland head to the sea or a lake.
At most one source per 320 m cell, on high ground, descends in 5 m steps
along the lowest way (looking a few steps ahead, bent by a curl-noise
meander) until it meets the sea or a lake; a source that meets neither
within 1.5 km makes no river. The river's surface is the level of what
it meets (the sea level, or the lake's level), so river and sea or lake
are one body at rest: no terraces, no lips, no falls, nothing for the
water simulation to do. The channel is cut down to that level all the
way, so the river starts where the ground first rises more than 10 m
over it (`max_incision_cm`): a rounded head at the foot of the high
ground. Downstream it widens from 3 to 11 m and deepens from 0.8 to
2.2 m over 400 m, with a rounded bed; a metre of bank two voxels over the
water contains it (raised to a levee where a lake river's ground dips,
never needed by a sea river), and beyond the bank the ground is lowered
to a valley side rising from it (steep at the head, gentle downstream,
at most 32 m wide). Rivers of one level join where they meet; where a
river of another level meets one, the higher one's bank dams the lower
one's channel, so no water ever stands beside lower water. The surface
flow drawn on a river (`river_flows`, the shader's scroll and what
floats on it) is a slow 0.4 m/s drift downstream, presentation only,
and stops at the mouth.

Finding a column's nearest river sample is among the generator's most
repeated queries. Each chunk sorts a river's segments per bin of 10 x 10
columns by how close they can come to the bin, and a column stops
scanning at the first segment that is farther than the nearest one found;
the channel, the bank and the valley share that one scan. Ties go to the
lowest segment, so the result is the same bits as a full scan
(`WaterGrid::apply`, `River::segments_near`, `River::hit`).

**Caves** (`caves`, `field.rs`) are where the ridges of two 3D gradient
noises meet (tunnels that wind more than they climb), plus **caverns**
where a third, slower field rises; one threshold carves both, only in
cave regions (a 260 m noise). Two slow modifiers vary their size and
shape: a **width** field turns the tunnels from thin spaghetti
(half the plain width's threshold) to wide noodles (2.6 times it), and
**cheese chambers** open where a fourth, slow and flat field rises past
its level: rooms tens of metres across with pillars. Under gentle ground
a 3 m roof stays; under cliffs and steep slopes the roof thins to
nothing, so tunnels break out as **entrances** and **overhangs**, and
in **entrance regions** (35 % of the land in the default pack, a 300 m
noise) hillsides open from a slope of 0.35, so caves meet the surface on
ordinary hills too. No column within about 2-3 m of the sea level opens,
and no cave is carved within a full roof under any wet column or its
neighbours (`CaveColumn::cap`): a cave never opens beside or under a
sea, lake or river, so generated water stays at rest. Caves reach at
most `max_depth_cm` (14 m) below the surface, fading over the last 5 m:
the rock under a mountain stays solid and uniform (§13). Caves are
carved at level 0 (`max_lod`); level 1 (`surface_max_lod`) carves the
first 6 m under every entrance, so an opening still shows past the level
0 window. `--gen-preview` writes the caves' map (`<stem>_caves.png`: the
carved share of the band, entrances in white). **Sinkholes**
(collapsed caverns with rubble cones) sit in the same regions.

**Deep floors** (`terrain/deep_caves.rs`): under the
near-surface caves the `caves` stage lists cave floors
(`[[stage.layer]]`), each a band below the ground with its own tunnels,
caverns and sparse regions: the default pack has three, at 28-42 m,
50-66 m and 74-100 m (the deepest with the biggest caverns), joined by
**shafts** (a floor whose tunnels are stretched upright through every
band). Each floor carves only in its own regions (about 30 % of the
ground), so the underground is a set of cave systems, not Swiss cheese.
**Lava** (`lava`, an emissive material) fills the deep caves below the
lava level (-90 m). A quarter of the **sinkholes** are shafts, 5-10 m
wide and 30-52 m deep, that drop into the floors. A **channel** floor
(`channel_width_cm` over 0) is a dry underground
river instead: tunnels 7 m wide and 3.5 m tall, flat-floored, along the
zero lines of a 180 m noise, 14-21 m under the ground (the depth wanders
slowly within the band, so the floor follows the land's large forms),
in a quarter of the land, narrowing out at their regions' edges; the
grotto stage dresses them as any deep floor (dripstone, moss, ore
lining). They stay closed: they have no skylight shafts or mouths at river
valley heads (a channel is reached through the other caves).
The band lies under the deepest river bed (a river cuts up to 10 m into
the relief plus 2.2 m of water), because the deep floors measure their
depth from the relief and, unlike the near-surface caves, are not
capped under water: a shallower channel could open under a
river.

**Ores** (`ores`): each `[[stage.ore]]` is a material in a
depth band whose veins are thin sheets along the zero surface of a 3D
noise, shown in patches. A vein shows only in the **lining** of a cave
(the rock just behind its wall, `shell_permille`), never inside solid
rock: hidden ore would turn uniform rock into mixed bricks. The
default pack: coal near the surface, iron and copper through the middle
floors, gold and cobalt deep.

**Grottoes** (`grotto`): the deep floors' decorations. Every
1.6 m square holds a site line; each cave floor and ceiling the line
crosses rolls for one `[[stage.feature]]` by its chance, its region and
its depth: **stalactites** and **stalagmites** (dripstone cones),
**columns** (waisted pillars where a cave is 1.5-6 m high), **crystal
clusters** (three to five hexagonal shards of one gem, upright or
hanging: amethyst, sapphire, emerald, ruby, quartz, and in the floors
below 45 m the glowing crystals) and **glowing mushrooms** (`glowcap`
on a pale stem, up to 1.7 m). **Glowing moss** covers the floors in
patches. The emissive crystals, mushrooms, moss and the lava are the
light of the deep caves ([lighting.md](lighting.md), ReSTIR DI of
emissive voxels): local pools of coloured light in otherwise pitch-dark
caverns.

## 8. Props

`props` places one candidate per jittered cell: partly buried
**boulders** (more on slopes), **outcrops** of two or three eroded
ellipsoids on steep ground, and **fallen logs** and **stumps** in
forests (`terrain/deadwood.rs`). Deadwood follows the trees' own
chance where it stands, the closed stands' where the stand mask is up,
times `1 + old_growth x stand`, so old closed forest holds the most and
open woodland and clearings little (default pack: old growth 1500, a
stump for 60 per mille of the cells at full forest, 0.3-0.9 m tall and
0.22-0.4 m across, sunk 0.3 m, its top broken higher on one side and
splintered). Near a
crater (`terrain/scar_props.rs`, the stage's `scar_*` keys) the cells
also hold **thrown boulders** over the ejecta ring and the inner blast
field and **fallen trunks** over the blast field and the fringe: 4-7.6 m
logs lying away from the crater's centre (within 0.2 rad), a ragged
root plate torn up at the end facing it, charcoal nearer the centre
(influence over 0.28), dead wood further out. A boulder takes
the strata's rock bands by height, so it shows layered colour with gravel
speckles, and carries **moss** on its top with a chance of 15 % plus 80 %
of the forest density. Props stand on the chunk's interpolated columns, so
they sit on the ground exactly.

## 9. Trees and leaves

`trees` (`TreesConfig`) places one tree
per 9 m cell and one shrub per 4.5 m cell, each with the biome's chance,
off slopes, water and sinkholes. Which **species** grows comes from the
biome's weights, steered by a species noise so neighbours form stands of
one species. In `trees/fit.rs`, a species' weight
is also scaled by its **altitude band** over the sea (`altitude_cm`,
faded over 10 m: a tree line) and its **groves** (`grove_permille`: a
200 m noise of its own raises its weight up to `1 + 6 x` that inside a
grove, so patches of one species stand out), and **clearings**
(`clearing_permille` of the trees stage, a 120 m noise calibrated to
the share) empty the tree grids; with `clearing_flowers_permille` a
clearing's middle also loses its forest floor and gains that share of
flowers among the blades (the biomes stage reads the same noise). A
species' **slope band** (`slope_permille`, rise over run) and
**moisture band** (`moisture_permille`, the climate's moisture) scale
its weight too, faded over 0.05. Within `waterside_m` of a lake's bank
or a river's channel or bank (the **waterside strip**: the lakes are
cached by cell like the rivers, `terrain/waterside.rs`) a species'
`waterside_weight` adds to its biome weight and the tree chance is at
least `waterside_chance_permille`, so riparian species line the water
even in open land. Default pack: oak, maple, poplar, willow and
blossom up to 70 m, birch to 110 m, dwarf pine only over 50 m; groves
of blossom (700), birch (600), poplar (500), maple (300) and oak (200);
6 % of the ground in clearings, with 30 % flowers; maple and oak off
slopes over 0.45, birch over 0.6; maple only where wet (moisture over
0.1), pine and acacia only where dry (under 0.3 and 0.2); a 10 m
strip with a tree chance of at least 0.5, willow (8) and poplar (3)
gaining there. From `coarse_stands_from_lod` (0 is off, as in the
default pack) the coarse levels grow the closed stands' trees from a
grid twice `stand_cell_cm` (its own salt), each with twice the crown and
branches, a quarter of the trees; from `no_shrubs_from_lod` they grow no
shrubs. Both are left out of the pipeline's hash while 0. Every species is a
`[[stage.species]]` table:

| Species | Skeleton | Leaf style and shape | Leaves | Colours |
|---|---|---|---|---|
| maple | broadleaf, 5-7 limbs | `leaves`, five-lobed, 20-30 voxels | about 350 | red, orange, yellow |
| oak | broadleaf, 6-8 limbs | `leaves`, wavy oval, 10-20 voxels | about 600 | three greens |
| pine | conifer, 9-13 whorls | `leaves`, needle sprays (1-voxel needles in rows) | about 370 sprays | needle green, dark green |
| birch | broadleaf, pale bark | `leaves`, lance, 8-14 voxels | about 470 | yellow, light green |
| pompom | broadleaf | `leaves`, dithered spherical clumps | about 50 clumps | light green, green, magenta |
| bush | shrub | `bush`, eroded ellipsoids | | green, dark green |

A tree is grown from its cell's hash (`trees/build.rs`): a broadleaf trunk
tapers and forks into limbs spread over a round crown, each limb into four
branches and those into one-voxel twigs, each twig carrying a cluster of
leaves; a conifer has a straight trunk with whorls of drooping branches
under a tapering crown, needle sprays along every branch and side twig.

**Two styles** (`leaf_style`):

- `leaves`: each leaf is a flat plate one voxel thick with the species'
  outline (a 32×32 mask: maple, oak, round, lance, needles), fanned out
  from its twig with a hashed tilt; each leaf takes one of the species'
  2-3 leaf materials by its hash (`colour_variation_permille`), and the
  materials' per-voxel `variation` adds value and hue noise inside it. Light passes between leaves and clusters.
- `bush`: eroded ellipsoids (and a conifer's tiered cone) on the same
  skeleton; a shrub's ellipsoids each sit on a one-voxel stem of its wood
  from the ground to their centre, so falling foliage treats a bush as a
  tree.

A species picks its style with `leaf_style` (there is no global override).

**Size classes.** A species with
`[[stage.species.size]]` tables draws each tree's class from a hash of its
own cell (a salt apart from the placement hashes, so the tree's shape
stream is the species' own): the class sets a height factor range
(on the height the species' ranges give the tree), a trunk and a crown
factor, a factor on the leaves of a cluster and a weight, by default and
inside closed stands (`closed_weight`), with `[stage.species.size.biomes]`
weights per biome in place of both. The limbs grow in step with the
crown. A species without classes grows from its plain ranges. The default pack
gives its broadleafs and conifers sapling (0.2-0.35 of the height, 0.35 of trunk and crown),
young (0.45-0.65), mature (0.95-1.05), veteran (1.2-1.4, trunk 1.5, crown
1.3) and, for the kapok, jungle tree, pine and spruce, emergent (1.7-2.0,
trunk 1.8, crown 1.4: a kapok stands 25-30 m); the taiga leans to young
and mature. The plain limits of 16 m and 5 m of crown stay the species'
(mature) ranges; the classes widen the stage's `max_height` and `reach`
(`TreeSet`, `Terrain::tree_extent`), which the feature phase and the
island and query code pad by, so a species with an emergent costs a
wider search and nothing else.

**Closed stands.** A biome with
`[stage.biome.stand] closed_permille` > 0 splits into closed stands and
open woods by a 300 m noise (`Fields::stand`, soft edges of about 25 m;
the share is approximate: the noise is not uniform). In the open the
biome's `trees_permille` holds; inside a stand the tree grid thins out
and the trees stage's finer **stand grid** (`stand_cell_cm`, 440 cm in
the default pack, trees nearer the cell's centre for an even spacing) grows
the trees with the stand's `trees_permille`, size classes drawn with
their closed weights, over a bare litter floor (§6). Forest, jungle,
taiga and swamp have stands (700, 850, 600 and 400 per mille); a pack
without them, or with `stand_cell_cm` 0, thickens only the tree grid's
chance. `lithium gen-stats --canopy [--at X,Z] [--size M]` measures the
result without chunks: the share of plantable ground under a crown in
closed stands, open woods and sparse ground, and the tree heights (§13).

**Motion.** Leaves sway with their tree and **flutter** a voxel on top,
neighbouring leaves in opposite phases (`flutter` and `flutter_b` leaf
materials, [wind.md §6](wind.md#6-how-foliage-moves)).

## 10. The world seed

An interactive session without `--seed` draws a random seed, logs it and
shows it in the overlay; `--offscreen`, `--bench`, `--replay`,
`--gen-preview`, `gen-stats`, the tests and the golden hashes use the
reference seed `lithium_gen::REFERENCE_SEED` (1), whose spawn point
(§3, the same search as every seed) and bench cameras are fixed. [../WORLD_SEED.md](../WORLD_SEED.md) lists
what depends on it and how to reproduce a random session.

## 11. Tools

| Tool | What it does |
|---|---|
| `--gen-preview PATH [--gen-preview-m M] [--gen-preview-stage NAME] [--camera ...]` | Writes the generator seen from above, no GPU: a hillshaded height map with water to `PATH`, the biome, surface material and cave maps to `<stem>_biomes.png`, `_materials.png` and `_caves.png`, 2048 m square around the camera (the origin by default), one pixel per column of the finest level with at most 1024 across (`GeneratorPipeline::preview_tile`, §12), and prints the relief's range and the land, water and biome shares; `--gen-preview-stage` cuts the pipeline after a stage (`crates/lithium-app/src/gen_preview.rs`) |
| `lithium gen-stages [--brief]` | Prints every stage kind with its parameters (type, unit, default, range) as TOML and checks the pack's `generator.toml` (`GeneratorRegistry::catalog`, §12) |
| `lithium gen-stats [--at X,Z] [--breakdown] [--canopy]` | Generates every chunk of every level window (around the origin or `--at`) and prints per level the bricks, uniform chunks, memory and time; `--breakdown` classifies the bricks by content (trees, grass, surface, stone) |
| `lithium gen-stats --albedo-scan X,Y,Z,YAW,PITCH` | CPU rays from a camera: the ring past each level hand-over drawn by the finer and the coarser level, mean albedo, foliage share and materials (measures the LOD colour step) |
| `lithium gen-stats --relief [--at X,Z] [--size M]` | Samples the ground every 4 m over a square and prints land and lowland shares, height spread per scale band, 128 m block relief, and biome and landform shares |
| `lithium gen-stats --stages` | Single-threaded time per generator stage and phase per chunk |
| `lithium gen-stats --find scar [--at X,Z] [--size M]` | The craters within half of `--size` of the origin (or `--at`), nearest first: centre, radius, level, the bowl's ground and a `--camera` framing each (`crates/lithium-app/src/gen_stats/find.rs`) |
| `lithium gen-stats --find tepui [--at X,Z] [--size M]` | The tepuis within half of `--size` of the origin (or `--at`), nearest first: centre, radius, level, top and a `--camera` from beyond the apron (`crates/lithium-app/src/gen_stats/find.rs`) |
| `lithium gen-stats --find salt-flat [--at X,Z] [--size M]` | Points of the `salt_flat` biome on land within half of `--size`, nearest first and at least 600 m apart, each with a `--camera` 120 m off |
| `lithium gen-stats --find karst [--at X,Z] [--size M]` | Points of the `karst` biome on land, the same way |
| `lithium gen-stats --find coast-columns [--at X,Z] [--size M]` | Points of the `basalt_coast` biome where columns stand, as `--find basalt` |
| `lithium gen-stats --find frozen-lake [--at X,Z] [--size M]` | Lakes of a biome with `lake_ice`, as `--find cenote` |
| `lithium gen-stats --find fjord [--at X,Z] [--size M]` | Points on a drowned trough's floor 5 m under the sea well inland (land share over 0.9), nearest first, 600 m apart, with a `--camera` 40 m back over the water looking up the trough |
| `lithium gen-stats --find sea-cliff [--at X,Z] [--size M]` | Coast where the land stands 12 m over open sea within 8 m (not a landform), nearest first, 600 m apart, with a `--camera` 60 m out over the water |
| `lithium gen-stats --find glacier [--at X,Z] [--size M]` | Points of the `glacier` biome on land, as `--find karst` |
| `lithium gen-stats --find cenote [--at X,Z] [--size M]` | The cenotes within half of `--size`, nearest first: centre, radius, water level, rim and a `--camera` over the rim looking down |
| `lithium gen-stats --find channel [--at X,Z] [--size M]` | Columns with cave 13-22 m under the ground (the channel floors' band), nearest first, 600 m apart, with a `--camera` at the tunnel's middle looking along it (dark: `--debug-view albedo` shows it) |
| `lithium gen-stats --find moor [--at X,Z] [--size M]` | Points of the `moor` biome on land, as `--find karst` |
| `lithium gen-stats --find basalt [--at X,Z] [--size M]` | Points of the `basalt` biome on land where columns stand (the ground steps over 80 cm within 3 m), as `--find karst` |
| `cargo test --release -p lithium-gen --test golden print_golden_candidates -- --ignored --nocapture` | Finds the golden set's chunks (surface, cave, tree, shore, sinkhole, sea, lake, outlet, river, cliff, snow) and prints their hashes |
| (none) | `crates/lithium-content/pack/generator.toml` defines the default world and `TerrainConfig::from_toml` reads it; the golden and generator tests use the engine test world in `crates/lithium-gen/testdata/` (`lithium_gen::testutil::world_pipeline`) |

## 12. Configuring and extending

A game changes the world in its pack's `generator.toml`: reorder, remove
or re-parameterise stages, add biomes (`[[stage.biome]]`), species
(`[[stage.species]]`) or rock bands (`bands`), or register a stage kind of
its own in Rust (`GeneratorRegistry`). Recipes for a stage, a biome and a
species are in [extending.md](extending.md#a-generator-feature), with
the generator inspection API: the catalogue of stage
kinds and their parameters (`GeneratorRegistry::catalog`, `lithium
gen-stages`), validation with the stage, key and range named
(`StageConfig::validate`, run on every build), and previews of a region
or of the pipeline cut after a stage (`GeneratorPipeline::preview_tile`,
`through`, the stages' `preview` layers). Every
material a built-in stage writes is a name in its parameters (`strata` `rock`, `soil`, `subsoil`, `beach`, `scree`,
`bands`, `karst`; `caves` `lava`; `collapse` `rubble`, `blocks`; `flora`
`meadow_ramp`, `meadow_flowers`, `meadow_dry`, `pebbles`, `mushroom_cap`,
`mushroom_stem`; `props` `log`, `moss`, `speckle`; `water` `water`, `bed`;
the biomes, species, ores, grotto, formations, islands and scatter
materials), resolved to ids once when the stage is built, so a pack may
name and number its materials as it likes. A name the pack lacks refuses
the pipeline with the stage and the material named; no stage reads a
material id from engine code.

## 13. Costs and the brick pool

The brick pool is sized from what the level windows hold at worst
(`WorldConfig::worst_brick_pool`; 2,443,882 bricks for the default
configuration), and it, rather than CPU time, is the generator's main
budget.

What fills the pool: grass bricks on meadows (every brick a blade stands
in is mixed), tree crowns in closed stands, and cave walls and cliffs in
mountains. Three levers keep it in budget: the forest floor's bare
patches (§6), tree spacing (§9) and the near-surface caves' maximum
depth (§7). Flat, bare or single-material ground (craters, salt flats,
tepui tops, moors) costs fewer bricks than the forest or rugged terrain
it replaces; exposed walls (cenotes, channels, crevasses) cost more
locally. `lithium gen-stats --breakdown [--at X,Z]` classifies the bricks
of every level window by content, `--canopy` measures a forest's cover
without chunks, and `--stages` times each stage and phase.

## 14. Rejected designs

| Design | Why not |
|---|---|
| `fastnoise-lite` | Not bit-exact by construction (platform float paths, no pinned values); `lithium-gen::math::noise` is pure `f32` arithmetic on integer lattice hashes |
| Erosion simulation (hydraulic, thermal) | A global iterative pass contradicts per-chunk pure functions; ridged noise, valleys along noise zero lines and river valleys carved along the paths give the shapes at a fraction of the cost |
| Per-leaf colour storage (an attribute per voxel) | 2-3 leaf material variants per species give each leaf its own colour with no new storage |
| Caves at every depth | Under a tall mountain the level 0 window would fill with cave walls no one sees and exhaust the brick pool (§13); `max_depth_cm` caps the depth (14 m in the default pack) |
| A tree per 7 m cell in forests | Too many bricks; 9 m cells with denser crowns keep most of the sky hidden |

## 15. Known issues

- Rivers are flat, still bodies of water; sloping rivers are not generated
  (a lake outlet is the only generated fall).
- Structures carry loot hooks but generate no loot (§16).
- Deep channel floors have no skylight shafts or mouths (§7).

## 16. Structures

The `structures` stage places **ruins**: what is left of the world
before, never anything new or kept. It runs last, after `water`, so a
structure is fitted to the ground every other stage made (river valleys
and lake beds included) and is refused where that ground is wet. It is a
pure function of the seed, the stage's parameters and the position like
every stage: generation never uses the command
path; a structure is built once per placement cell, cached, and drawn by
every chunk and level that it reaches, at that level's voxel centres.

**Placement sets** (`[[stage.set]]`). Each set names a **layout** (the
program that makes the structure) and places at most one start per
`spacing_m` square, jittered over `spacing_m - separation_m` of it so two
starts of a set are at least `separation_m` apart; `salt` keeps sets from
aligning; `chance_permille` thins the starts. A start is kept if it is
dry, outside `spawn_clear_m` of the origin, in one of the set's `biomes`,
if the layout accepts it, and if every footprint passes the **site test**:
the ground under it varies by at most `max_relief_cm`, stands
`ground_min_cm` over the sea, and no water lies within `water_clear_m`
or the fade. Sets are in priority order: a later set's structure that
comes near an earlier set's (their reach boxes, or `exclude = [{ set,
within_m }]` between starts) is dropped, the same way in every chunk.
`size` is the class (small up to 15 m, medium 15-60 m, large 60-250 m,
underground); `max_extent_m` caps how far a part reaches from the start.

**Layouts** are Rust programs (`StructureLayout`) or data. A layout gets
the start, the ground there, a turn (quarter turns, so walls stay
axis-aligned and pack into bricks), its random stream and the set's
`params`, and adds **footprints** (rectangles with a floor rule: the
mean, lowest or highest ground, a fixed height, or a depth below the
ground for underground parts), **members** (parts that weather as one: a
house, a pier, a stone) and **primitives**: boxes, arcades (walls with
round-headed openings repeated along them: windows, arcades, bridge
spans), cylinders and rings, barrel vaults, gables, stairs, rubble mounds
and leaning stones, each with a palette **role** and a decay **class**
(wall, roof, floor, thin, rubble, solid, carve). Pieces can be joined at
**sockets** (jigsaw style: a pool of weighted pieces per socket, turned
to face back into it, refused on overlap or past the extent, with a
fallback piece). `layout = "jigsaw"` builds a structure from pieces and
pools written in `generator.toml` (extending.md "A structure").

**Terrain adaptation** per footprint: `foundation` levels the ground to
the floor and blends it back over `fade_cm`, `cut` only lowers (a bench
in a hill), `bury` only raises, `none` leaves it (walls reach into it).
The edit is made on the chunk's columns after every other stage's, so
the strata fill, the grass and the caves follow it, and
`GeneratorPipeline::height_at` returns it. Trees, shrubs and props do not
grow in a structure's ground; grass in a footprint thins (less in old
ruins: weeds in the floors).

**Decay** (the ruin; maths §13). Every structure has an **age** from its
set's `age_permille` range, times the **decay field** at its start
(`decay_permille` everywhere, times $1 +$ `scar_decay_permille` × the
Scar's influence: up to twice the age at a crater's centre, so ruins
near a blast are more broken; there the fracture planes and rubble also
lean away from the blast), times each member's own factor (a town's
houses differ). Its members' walls stand to a broken **skyline**
that falls with age and a two-octave noise, stepped in 25 cm courses
with a jagged top; up to two **fracture planes** drop whole sides to a
stump; edges and corners **chip**; roofs stay only over walls at full
height; floors hole in patches where the ground (and its grass) shows;
glass and boards fail first in small pieces. Each role is a **chain of
materials** from new to ruined (`wall = ["stone", "stone_cracked",
"stone_shattered"]`), stepped per 50 cm block with age. What fell lies
in **rubble** mounds at the walls' feet, leaning one way, about half the
lost volume; **moss** covers wall tops and **vines** hang down faces
(the optional `moss`, `vine` and `rubble` roles).

**Loot** is a hook only: a layout records `LootHook`s (a place and the
set's `loot` table name) on the structure; nothing generates loot,
containers or doors.

**The structures** (built-in layouts, the default pack's sets):

| Layout | Size | What it is | Roles |
|---|---|---|---|
| `waystone_ring` | small | Six to nine standing stones round a broken altar slab: some leaning, some snapped, some fallen outward; maybe a trilithon with its lintel | `stone`, `altar` |
| `farmstead` | small | A masonry house (door, windows, beams, a chimney that outlasts it), a timber barn on a stone plinth whose boards have fallen, a well over a dark shaft, furrows, a broken fence | `wall`, `timber`, `boards`, `roof`, `floor`, `soil` |
| `broken_bridge` | medium | A span site: along either axis through or beside the start, two banks of about one height with ground at least `depth_min_cm` lower between (a valley, a river, a chasm); stone arches on piers placed on dry ground, paving and parapets; one to three spans fallen to their piers | `wall`, `paving`, `trim` |
| `shattered_cathedral` | medium | A nave of tall windows with shards of stained glass between buttresses, a façade with its great door, a bell tower that stands, transept arms, a chancel over a crypt whose floor gave way, pillar stumps, a rib vault fallen to a skeleton of ribs | `wall`, `trim`, `roof`, `floor`, `glass` |

None of the built-in ruins is buried; a game adds underground ones with
a Rust layout (`FloorRule::Fixed` or `Below`, `breach_from`) or a data
layout with `floor = "below"`. Buried parts leave the natural caves' air
alone, so caves break through their walls; their own carved rooms are
not cave air, so what stands in them is drawn; and a buried wall's lost
stone leaves no rubble heap in its room.

**Finding them**: `lithium gen-stats --structures [--at X,Z] [--size M]`
lists every structure of a square (set, start, floor, size, age, parts)
with a `--camera` that frames it (a buried one by its entrance, or from
inside when it has none), and the count per km².

## Read next

[generation-math.md](generation-math.md) for the formulas,
[extending.md](extending.md#a-generator-feature) to add a stage, a biome
or a species, [streaming.md](streaming.md) for how chunks are requested,
[world-model.md §16](world-model.md#16-generation-bit-exact-and-versioned)
for bit-exactness and versioning.
