# Glossary

Terms the documentation uses without defining each time. Each entry links to
the page that explains it in full.

**A/B panel.** An in-game window (F3) that lists live look and performance
controls, each with its current value and measured cost. F4 flips the last
change back and forth. [settings.md](systems/settings.md#5-the-ab-panel-f3)

**Anchor.** A position and radius (`Anchor { pos, radius }`) that orders the
simulation's shared budgets nearest first. In single player it is the camera;
a recording stores the track of them.
[simulation.md](systems/simulation.md#8-where-it-runs-the-loaded-window)

**Any-rule.** The LOD downsampling rule: a coarse voxel is solid if any of its
eight children is solid, and takes the most frequent non-air child material.
It keeps thin features such as grass and canopies visible at a distance.
[world-model.md](systems/world-model.md#8-lod-downsampling)

**Attribute layer.** Per-voxel data that is not a material (a water level, a
wear value), stored in pages of 512 values per brick and keyed by the brick's
level 0 coordinate, never by pool index.
[world-model.md](systems/world-model.md#11-attribute-layers)

**À-trous filter.** The spatial denoise step: up to four 3x3 blurs with taps 1,
2, 4 and 8 pixels apart, whose weights drop across differences in normal,
plane distance and brightness.
[lighting.md](systems/lighting.md#denoising-the-à-trous-filter)

**Beam pre-pass.** A pass that finds, for each 8x8 pixel tile, a distance
before which no primary ray of the tile can hit anything, so the primary pass
starts its walk there. [traversal.md](systems/traversal.md#8-the-beam-pre-pass)

**Brick.** An 8x8x8 block of voxels: a 512-bit occupancy mask plus 512
material bytes, 576 bytes in all, laid out identically on the CPU and the GPU.
[world-model.md](systems/world-model.md#3-bricks)

**Chebyshev jumps.** An exact skip in the chunk walk. An empty chunk whose
nearest non-empty chunk is at Chebyshev distance 2 or more lets the walk leap
out of the cube of empty chunks around it, landing where stepping would have.
Hits are bit-identical; only the iteration count drops.
[traversal.md](systems/traversal.md#9-exact-skips-tight-brick-boxes-and-chebyshev-jumps)

**Chunk.** An 8x8x8 grid of bricks, 64^3 voxels (4 m at level 0), held as a
table of 512 brick references.
[world-model.md](systems/world-model.md#4-chunks-and-uniform-sentinels)

**Clipmap level, toroidal window.** A level is a cube window of chunk
references around the camera at one level of detail. Its table is addressed
toroidally (chunk coordinate modulo the window size), so moving the window by
one chunk invalidates only the slab that left and never shifts memory.
[world-model.md](systems/world-model.md#6-clipmap-levels)

**Command path.** Every world change that cannot be derived is a `Command`
applied by `World::apply_command`. Because edits, undo, physics results and
network traffic all go through it, it can be logged, replayed and sent over the
wire. [editing.md](systems/editing.md#commands)

**Content pack.** A directory of TOML files (materials, generator stages,
rules, tools, sounds, look and others) that the engine loads at startup. It
holds what a game is; Rust code registers only what data cannot say.
[extending.md](systems/extending.md#content-packs)

**DDA.** Digital differential analyser: the grid walk (Amanatides and Woo) that
steps a ray from cell to cell. Traversal nests three of them, over chunks,
bricks and voxels. [traversal.md](systems/traversal.md#2-the-shape-of-a-trace)

**Edited chunk.** A chunk that differs from what the generator makes. A save
stores only these, as deltas from the generated chunk.
[editing.md](systems/editing.md#the-edited-chunk-store-and-saves)

**Froxel.** A cell of a camera-aligned 3D grid. The fog is computed over a
160x90x64 grid of them. [lighting.md](systems/lighting.md#volumetric-fog-and-god-rays)

**G-buffer.** The per-pixel output of the primary pass: hit distance, octahedral
normal and material, motion vector, albedo and iteration count. Every later
pass reads it. There is no depth buffer.
[lighting.md](systems/lighting.md#where-lighting-sits-in-the-frame)

**Hand-over.** The distance at which a ray stops reading one level and reads
the next coarser one (`max_trace_distance`). Primary rays blend across it with
per-pixel noise so temporal anti-aliasing smooths the change.
[traversal.md](systems/traversal.md#3a-the-hand-over-blend)

**Level, LOD.** Level L has voxels 2^L times larger than level 0, whose voxels
are 6.25 cm. Levels are concentric; the default configuration has six, and the
shader supports up to eight (`MAX_LEVELS`).
[world-model.md](systems/world-model.md#6-clipmap-levels)

**Light pages.** Light that nothing moving changes, baked per exposed voxel face
and kept per brick: the emitters' direct light and bounce, and the sky the face
sees under a white sky. They hold no sunlight, which is traced live every frame.
[lighting.md](systems/lighting.md#light-pages)

**Look.** The content pack's `look.toml`: the display-side grading (an AgX tone
curve with the pack's own grade), exposure, bloom, ambient occlusion, haze, fog
and similar image defaults. It never changes the lighting model.
[lighting.md](systems/lighting.md#tone-mapping-exposure-and-look-grading)

**Parked object.** An object that is asleep or frozen outside the loaded level 0
window. It is packed into `World::far_objects` by serial, freeing its slot and
GPU table, and recreated when the window holds it again.
[ARCHITECTURE.md](../ARCHITECTURE.md#48-dynamic-objects)

**Presentation only.** Drawn or heard, but never written to world state, saved
or hashed: sound, spray and foam, the held view, foliage sway.
[audio.md](systems/audio.md#10-presentation-only)

**Procedural voice.** A sound synthesised at run time (fundsp noise and
filters) and built by name from the `VoiceRegistry`. It plays whenever a sound
reference has no sample set, or none of its files loaded, so a pack with no
sample files is not silent. [audio.md](systems/audio.md#5-categories-layers-and-voices)

**Qn fixed point.** An integer with n fractional bits. Q4 voxels count in
sixteenths of a voxel; Q10 force has 1024 units per unit of force; Q12 noise
values have 12 fractional bits.
[wind-math.md](systems/wind-math.md#1-notation)

**ReSTIR DI.** The direct lighting of emissive voxels. Each pixel draws
candidates from a presampled subset of the light list, keeps one by
resampled importance sampling, merges last frame's reservoir and traces one
shadow ray. [lighting.md](systems/lighting.md#restir-di-for-emissive-voxels)

**Sample set.** A `[sample_set.NAME]` table in `sounds.toml` that names audio
files with gain, pitch and loop settings. A sound reference may name one beside
its procedural voice. Every file needs a CC0 or CC BY entry in
`sounds/LICENSES.toml`.
[audio.md](systems/audio.md#9-content-soundstoml-and-samples)

**Simulation margin.** Chunks (`WorldConfig::sim_margin`) added to each
horizontal face of level 0's window so water and the tick simulation reach past
the drawn cube. The tracers skip them.
[ARCHITECTURE.md](../ARCHITECTURE.md#44-level-clipmap-ring)

**State hash.** `World::state_hash`: a hash of the clock, every edited level 0
chunk, every object and the simulation's running hash. A recording and its
replay must agree on it at every step.
[ARCHITECTURE.md](../ARCHITECTURE.md#45-world)

**Step.** One fixed 1/120 s advance of the world clock. Every timer in world
state counts steps, never wall-clock time.
[simulation.md](systems/simulation.md#7-time-and-slow-down)

**TAA, TAAU.** Temporal anti-aliasing: a Halton sub-pixel jitter and a
neighbourhood-clipped history of the tone-mapped colour. Below a resolution
scale of 1 the same pass upscales, and is called TAAU, the default upscaler.
[lighting.md](systems/lighting.md#taa),
[upscaling.md](systems/upscaling.md#1-the-short-version)

**Tick.** One run of the simulation's rules. A tick starts every `120 / tps`
steps; the default is 20 ticks per second, one every sixth step.
[simulation.md](systems/simulation.md#7-time-and-slow-down)

**Tight brick boxes.** An exact skip in the brick walk: each chunk keeps the box
of its non-empty bricks, and the walk steps over the cells before it without
reading masks. [traversal.md](systems/traversal.md#9-exact-skips-tight-brick-boxes-and-chebyshev-jumps)

**Timing wheel.** The simulation's scheduler: a hashed wheel of 256 slots for
entries due within the next 256 ticks, plus an ordered overflow map for farther
ones. [simulation-math.md](systems/simulation-math.md#12-the-timing-wheel)

**Uniform sentinel.** A brick or chunk reference that stores no data: `EMPTY`
for all air, or `0x8000_0000 | material` for entirely one material. Deep
underground is almost all sentinels.
[world-model.md](systems/world-model.md#4-chunks-and-uniform-sentinels)

**Work pool.** The one prioritised, two-tier thread pool (`lithium_core::work`)
that runs all off-frame CPU work: terrain, the water step, destroy plans and a
game's own jobs. [ARCHITECTURE.md](../ARCHITECTURE.md#31-threads-and-the-work-pool),
[extending.md](systems/extending.md#the-work-pool)
