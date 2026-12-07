# Fluids: lava

Lithium has two things that flow. Water is the water core
([water.md](water.md), [water-math.md](water-math.md)): columns, bodies
and fall streams. **Lava** is this page: a slow, heavy liquid moved one
voxel at a time by two tick rules, `lava_flow` and `lava_cool`, that
conserve it exactly, set fire to what it touches and cool it to rock.
The equations, the proof that every pour comes to rest and the costs
are on [fluids-math.md](fluids-math.md).

## Contents

1. [What the player sees](#1-what-the-player-sees)
2. [Design choices](#2-design-choices)
3. [How lava moves](#3-how-lava-moves)
4. [Cooling](#4-cooling)
5. [Fire](#5-fire)
6. [Water](#6-water)
7. [Generated lava](#7-generated-lava)
8. [Determinism and cost](#8-determinism-and-cost)
9. [Settings](#9-settings)
10. [Extension points](#10-extension-points)
11. [Rejected designs](#11-rejected-designs)

## 1. What the player sees

- Generated lava (deep caves below the lava level, volcano craters,
  volcanic pools) glows and stays exactly as generated until something
  writes next to it.
- Dig into the side of a lava pool and lava oozes out into the hole,
  slowly, and stops when its front stands about 2 voxels (12 cm) thick
  on the flat; down a slope it keeps creeping while it is thick enough
  for the slope.
- Lava over a ledge drops in a slow, stretched stream (it falls about
  0.55 m/s) and spreads where it lands.
- A poured cubic metre slumps and spreads to about 1.4 m from its
  centre in 17 seconds, then lies still (`tests/lava.rs`).
- Grass, wood and leaves next to lava catch fire; lava does not move
  into fuel, so it waits until the fuel has burnt away.
- Lava a command or a flow wrote cools: one minute after it came to
  rest its open faces are basalt, a minute later its inside.
- Water touching lava turns that lava to obsidian (the pack's
  `lava_quenched` reaction), with steam; lava never pushes into water.

## 2. Design choices

Lava is a pair of neighbour-triggered voxel tick rules that conserve
volume, ignite adjacent fuel and cool to basalt:

| Behaviour | How |
|---|---|
| Slow viscous flow with limited flat spread | About 0.14 m/s at a front, 0.55 m/s falling; a front stands `rest_depth` (2) voxels thick, so how far a pour runs depends on its volume (1 m³ spreads to about 1.4 m from its centre) |
| Water contact | All lava touching water becomes obsidian through the reaction row; lava does not move while water touches it (§6) |
| Fuel ignition | Lava a write touched ignites adjacent fuel; generated lava does not (§5) |
| Cooling | Cools to basalt in a minute (inside in two); the glow does not fade while it cools |
| Disturbance-gated flow | Generated lava is level, and lava moves only in awake bricks woken by writes (§7) |

## 3. How lava moves

`lava_flow` is a periodic rule on lava voxels next to air (or fuel),
evaluated every flow step (`flow_every_ticks`, 1 tick) in awake bricks.
Each step has **one direction for the whole world**, a pure function of
the tick: the cycle is down, east, down, north, down, west, down,
south, rest (fluids-math §1). In a step a lava voxel `S` either stays
or moves into one air voxel `T`, writing `S` air and `T` lava:

- **Down step:** `S` with air below falls one voxel.
- **Side step** along `d`: `S` must stand on something (not air). It
  moves to the first voxel `T` along `d`, at most `level_reach` (4)
  away, that has air below it, provided every voxel before `T` is air
  resting on lava (lava slides along a lava surface to the first drop).
  If `T` lands on lava the move is taken; if `T` is over ground (the
  front of the flow), only when the lava's surface at `S` stands more
  than `rest_depth` voxels above the ground under `T` (the yield: a
  thin sheet stops, a thick one or a steep one goes on).

Because a target has at most one possible source in a step (the voxel
above it, or the nearest lava behind it along `d`), no two moves ever
write the same voxel: nothing is created, lost or decided twice, and no
voxel needs to know what another decided (fluids-math §2). Every side
move puts lava over air, which falls on the next (down) step, so the
lava's total height falls with every step that moves anything: a pour
always comes to rest, and then its bricks go to sleep (fluids-math §3).

What this gives: surfaces level to a slope of one voxel per
`level_reach` columns; fronts stand `rest_depth` thick; a column on a
slope runs down it while `thickness + drop per column > rest_depth`.

**Work per brick** is bounded by the periodic budget (`budget`, 128):
a brick with more lava next to air evaluates 128 of them a step, a
different share each step (the fire's random tick). A budget slows a
large pour, never breaks it: the moves stay conflict free.

## 4. Cooling

`lava_cool` is an on-place rule: lava a command writes gets a cooling
entry `cool_ticks` (1200, one minute) later, and every lava move gives
its target one. When the entry falls due and the voxel is still lava:
a voxel with any face that is not lava (air, ground, basalt) becomes
`basalt`; one inside a flow waits one more `cool_ticks` and then
becomes basalt. Entries fall due on the cycle's rest step, when no lava
moves, so a cooling never meets a move of the same voxel.

Cooling follows places, not parcels of lava: an entry made when lava
arrived at a voxel cools whatever lava stands there when it falls due,
so a flow cools about a minute after its front passed, not a minute
after it stopped. Generated lava has no entry and never cools.

## 5. Fire

A lava voxel a write touched (a command's or a flow's: its disturbed
bit) sets fire to fuel on its six faces: each flow step, each fuel face
neighbour ignites with the fuel's `ignite_ppm` times
`ignite_per_mille` / 1000 (scaled up by the budget's weight, like
`fire_ignite`). Ignition is the fire's own: the fuel becomes the
pack's ember, its dimming and burn-out are scheduled with the fuel as
payload (so wood leaves charcoal), and the bricks around wake. Lava
does not move into fuel (only into air), so it burns its way through a
meadow.

Generated lava does not ignite: generated fuel such as cave moss can
stand beside deep lava, and it would catch fire the first time a dig
woke its brick.

## 6. Water

Lava never moves into water (targets are air only), and a lava voxel
with a face on anything that flows waits: the pack's `reactions.toml`
row `lava_quenched` turns it into obsidian (heat.md §6). The waiting
keeps the reaction and the flow from both writing the voxel in one
tick. Without the row, lava and water stand side by side.

## 7. Generated lava

Generated lava is level: deep cave lava fills every cave voxel below
the lava level, landform lava fills its columns to a flat top. Lava
evaluated there finds no move, so a woken brick of generated lava goes
back to sleep at its next probe, and a fresh world stays a fixed point
(`FixedPoint::AtRest`; checked by `generated_lava_lies_still` and
`fresh_world_has_no_hot_bricks` in `tests/heat.rs`, which runs every
rule over a generated lava chunk with every brick awake for 10 000
ticks).

## 8. Determinism and cost

Moves are pure functions of the world at the start of the tick and the
tick number; ignition draws come from the counter-based `SimRng`; the
writes merge in work order like every rule's. The tests run a
pour over wood on 1 and 4 threads to the same hashes.

Cost: nothing for lava nobody touched (its bricks sleep). A flowing
brick costs its candidates' evaluations each tick, at most `budget`;
each reads at most 36 voxels (fluids-math §5).

## 9. Settings

`rules.toml`:

```toml
builtins = [..., "lava_flow", "lava_cool"]

[lava]
flow_every_ticks = 1    # ticks per flow step
rest_depth = 2          # how thick a front stands on flat ground, voxels (1..=8)
level_reach = 4         # how far lava slides to level its surface, voxels (1..=8)
cool_ticks = 1200       # until written lava's open faces cool (inside: twice); 0 never
ignite_per_mille = 1000 # per step and lava face, of a fuel's ignite_ppm
budget = 128            # lava voxels one step evaluates per brick (0: all)

[roles]
lava = "lava"           # what flows
basalt = "basalt"       # what it cools to
```

A pack without the lava material runs no lava rules (they are left
out, not refused); one without basalt runs `lava_flow` alone. The
example pack has no lava.

## 10. Extension points

- The `[lava]` table and the `lava`/`basalt` roles (above).
- `lava_flow` (60) and `lava_cool` (61) are built-in rules: a game
  leaves them out of `builtins` and registers its own (a lava that
  never cools, a mud that does not burn) through `RuleRegistry`.
- `rules::lava::LavaConfig::phase` and `due_after` are public, so a
  game's own liquid rule can share the cycle and its rest step.

## 11. Rejected designs

| Rejected | Why |
|---|---|
| Lava as a second instance of the water core | The water core's bodies, columns and streams are built around water's speed and look, and a viscous lava would need its own face law, settle rules and renderer pages. Two voxel rules do the job and cost nothing at rest. |
| Each lava voxel picking its own direction, conflicts resolved by priority | A voxel must know what its rivals decide, and a rival in a sleeping or budget-skipped brick never decides: lava waits for ever. One direction per step needs no coordination. |
| Moving into a voxel resting on lava when lava stands above `S` | Whole stacks slide sideways round a square for ever; every move must end over air. |
| Cooling on the flow's own random tick | Speckled cooling (some voxels in seconds, some in minutes) and the bricks kept awake for the whole minute. |

## Read next

[fluids-math.md](fluids-math.md), [simulation.md](simulation.md) (rule
modes, the tick), [heat.md](heat.md) (the quench reaction, lava as a
heat source), [water.md](water.md).
