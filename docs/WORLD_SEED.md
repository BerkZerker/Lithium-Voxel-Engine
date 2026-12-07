# The world seed

Every Lithium world is a pure function of its content pack's generator
stages and one 64-bit world seed. This page lists which seed a run uses,
which reference cameras and tests depend on the reference seed, and how to
reproduce a session's world.

## Which seed a run uses

| Run | Seed |
|---|---|
| Interactive (`lithium`, `start.sh`) without `--seed` | A random seed per session, drawn once from the operating system's entropy at start-up. It is logged at info level (`world seed N (random for this session; reproduce it with --seed N)`) and shown on the overlay's world line. |
| `--offscreen`, `--bench`, `--replay`, `--gen-preview`, `gen-stats` | The reference seed, `1` (`lithium_gen::REFERENCE_SEED`). |
| Tests, golden chunk hashes, examples | The reference seed (tests that probe seed handling use their own fixed seeds). |
| Any mode with `--seed N` | `N`. |
| `--load PATH` | The save's seed (saves record it). |

Saves and recordings store the seed, so a saved or recorded random session
reproduces exactly; a recording replays only with its own seed (`--replay`
refuses another and names the right `--seed`).

## The reference seed: 1

Seed 1 is the world every reference check and benchmark in the repository
uses:

- **Reference frames**: offscreen renders (`--offscreen --size 1920x1080
  --frames 64 --screenshot`) across the default view and toggles
  (`--clouds off`, `--no-water`, `--wind off`, `--sway off`).
- **Benchmarks**: the standard benchmark cameras and the 50 m/s flight
  `--fly 0,0,-50` all look at seed 1's world:

  | Camera | `--camera` | Shows |
  |---|---|---|
  | near | `-224,5.74,288,270,-6` | 1.6 m above a flat meadow (ground 4.14 m, meadow 93 % of a 64 m square) looking east: blades close up, a tree, the meadow's far edge and wooded hills |
  | grazing | `-224,5.04,288,270,0` | the same meadow at blade height, level (0.9 m above the ground) |
  | high | `0,64.6,0,270,-15` | the origin region from above, the range, the coast |
  | forest | `-225,7.1,15.5,330,6` | 1.6 m above the ground under a maple's canopy in a dense stand (7 trees in a 24 m cell around `-220,20`), trunks, meadow blades and the stand beyond |
  | lake | `-168,14,-326,127,-18` | the whole surface of lake (-2,-3) (centre -183.2,-314.4, radius 12.8 m, level 7.19 m) from its south-east shore, flower meadow and hills beyond |
  | under water | `-183.03,6.99,-314.43,236,60` | 0.2 m under that lake's surface looking up: Snell's window |
  | pit | `-146,15,-314.4,90,-18` with `--edits box:-174.2,2.7,-317.4,-150,14,-311.4,air` | a trench dug from that lake's east shore into the water, looking down it at the lake (dam-break test) |
  | lake-outlet fall | `1027.5,32,-1045.7,45,-15` | lake (7,-9) (centre 984,-1089.2, radius 16.2 m, level 20.12 m) and its outlet channel running toward the camera (lip 19.62 m, ground beyond 3-7 m lower), savanna and banded cliffs behind |
  | river | `-93.2,30,335.4,67.5,-40` | river (-1,1): a terraced stream winding down through a meadow, level 13.5 m at the middle of the view (`print_rivers_near_origin` lists the rivers) |
  | straight up / down | `-152,10.2,-296.6,270,89` / `0,89,0,270,-89` | sky and clouds above, ground below the camera (isotropic LOD check) |
  | cave | `-106.47,-28.22,57.28,292,0` | a grotto 30 m down: glowcaps, crystal clusters and dripstone lit by their own emission |
- **Golden chunk hashes** (`crates/lithium-gen/tests/golden.rs`) and every
  test that looks for a lake, a river, a tree or a cave near the origin.
- **The spawn**: a session without `--camera` starts at
  `GeneratorPipeline::spawn_point()`, a seeded random start in a 3 km disc
  and the first safe landing near it with the eye under the pack's cloud base
  ([systems/generation.md](systems/generation.md) §3). It is a pure function
  of the seed and the pack, so the reference seed keeps one fixed start,
  chosen by the same search as every other seed: with the default pack's
  clouds starting at 120 m, seed 1 starts at `-85.1,96.4,-1260.3` on a snowy
  shelf in the range around `202.9,-1068.3`, and seeds 2-4 start at
  `-341.1,4.6,175.1`, `450.6,1.3,-2654.2`, `-745.6,2.7,1055.8`
  (`gen-stats --relief` prints the spawn point). Offscreen runs without
  `--camera` therefore look from there; `--spawn origin` gives the start at
  the origin. The spawn meadow (`spawn_radius_m`) and the spawn biome pull
  are off by default. `origin_x_m = 6500`, `origin_z_m = -3500` (`relief`
  stage) pick seed 1's landscape under the origin, where the benchmark
  cameras above stand.

Changing the reference seed moves every one of these: do it in a single
commit with new hashes and cameras, and give the reason in the message.

## Reproducing a random session's world

1. Find the seed: the log line `world seed N (random for this session ...)`
   at start-up, or the overlay's world line.
2. Start with it: `lithium --seed N` (interactive) or `lithium --seed N
   --offscreen --camera x,y,z,yaw,pitch --screenshot out.png`.
3. The same content pack and generator flags (`--content`, `--no-water`)
   give the same world: they are part of the generator's hash, which saves
   and recordings check.
