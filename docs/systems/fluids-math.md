# Fluids: the maths

The rules behind [fluids.md](fluids.md): the flow cycle, why lava moves
without conflicts and conserves its volume, why every pour comes to
rest, the yield, cooling's due ticks, ignition odds and the costs.
Code: `crates/lithium-sim/src/rules/lava.rs`; tests:
`crates/lithium-sim/tests/lava.rs`.

## Contents

0. [Notation](#0-notation)
1. [The cycle](#1-the-cycle)
2. [Moves without conflicts](#2-moves-without-conflicts)
3. [Every pour comes to rest](#3-every-pour-comes-to-rest)
4. [Yield and levelling](#4-yield-and-levelling)
5. [Cost](#5-cost)
6. [Cooling](#6-cooling)
7. [Ignition](#7-ignition)
8. [Tests](#8-tests)

## 0. Notation

A voxel is 1/16 m; $t$ the integer tick (20 a second); $e$ =
`flow_every_ticks`; $r$ = `rest_depth`; $R$ = `level_reach`; $c$ =
`cool_ticks`. $S$ a lava voxel, $T$ its target, $d$ a unit axis
vector, $\hat y$ up. "Air" is material 0.

## 1. The cycle

The flow step of tick $t$ is $s = \lfloor t / e \rfloor$ and its phase
$P(s \bmod 9)$ with

$$P = (\downarrow, +x, \downarrow, +z, \downarrow, -x, \downarrow, -z, \text{rest}).$$

The rule is periodic every $e$ ticks with the executor's per-brick
stagger, so each brick runs once in each window of $e$ ticks, and
every brick that runs in a tick uses that tick's phase. Over 9 steps a
voxel gets 4 falls and one step in each horizontal direction:

- falling: $4/9$ voxel a tick, $20 \cdot 4/9 / 16 \approx 0.56$ m/s at $e = 1$;
- a front: at most one voxel a direction per 9 steps, $20/9/16 \approx
  0.14$ m/s ($R$ voxels a move on a lava surface).

## 2. Moves without conflicts

A move of $S$ to $T$ writes $S \leftarrow$ air and $T \leftarrow$ lava.
At the start of the tick $T$ is air and $S$ lava, so no voxel is both a
source and a target. In a down step $T = S - \hat y$, whose only
possible source is $T + \hat y$. In a side step along $d$,
$T = S + jd$ ($1 \le j \le R$) with every voxel $S + id$, $0 < i < j$,
air: a source $S' = T - j'd$ with $j' < j$ lies on that path (air, so
not lava), and one with $j' > j$ has $S$ (lava) on its path. So each
target has at most one source in a tick, every voxel is written by at
most one move, and

$$\sum \text{lava} \text{ is unchanged by every step}$$

(cooling and the quench reaction aside, which turn lava into rock in
place). Ignition writes only fuel voxels, which are never sources or
targets. Each voxel's decision reads only the world at the start of
the tick, so the result does not depend on evaluation order, thread
count, or whether a neighbouring brick ran: a brick a budget or a
stagger skipped simply moves nothing.

Known gaps: another rule that writes into air in the same tick (for
example `blade_sprout`, into air over grass) could pick the voxel a
lava move targets, and the later write in work order wins; a command's
edit replaces whatever it covers. Neither happens in the tests.

## 3. Every pour comes to rest

Let $\Phi = \sum y$ over lava voxels. A fall lowers $\Phi$ by one; a
side move keeps $\Phi$ (same height) but always lands over air ($T$
has air below, §4). Take the lowest target $T_0$ of a side step: the
voxel below it is air at the start of the step and no move of that
step lands there (it would be lower). The next step is a down step, in
which $T_0$'s lava falls. So every side step that moves anything is
followed by a fall, $\Phi$ drops by at least one per two steps while
anything moves, and as $\Phi$ is bounded below (the lava rests on
ground) the flow stops. Then no evaluation finds a move, the sleep
probe (every phase tried) finds nothing, and the bricks sleep.

A move into a voxel resting on lava would keep $\Phi$ and can cycle:
with "move when lava stands above $S$", whole two-voxel stacks slid
round a square every 36 steps for ever. The rule has no such move.

## 4. Yield and levelling

For a side step along $d$, with $S$ not over air: let

- $u$ = lava voxels from $S$ upward (including $S$), capped at $r + 1$;
- for $j = 1 \ldots R$: $T_j = S + jd$, and $\delta_j$ = air voxels
  below $T_j$, capped at $r + 1$; $f_j$ = the voxel below that run.

Walk $j$ up: if $T_j$ is not air, no move. If $\delta_j = 0$: when the
voxel below $T_j$ is lava, slide on ($j + 1$); else no move. If
$\delta_j \ge 1$: move to $T_j$ when

$$\delta_j = r + 1 \;\lor\; f_j = \text{lava} \;\lor\; u + \delta_j > r,$$

else no move. $u + \delta_j$ is the height of the lava's surface at
$S$ above the floor under $T_j$ (exact below the caps; at a cap the
inequality holds anyway).

Consequences at rest:

- on flat ground ($\delta$ = the height of $S$ above the ground) a
  front column of thickness $h$ moves while $h > r$: fronts stand at
  most $r$ thick;
- on a slope dropping $s$ voxels a column a sheet of thickness $h$
  moves while $h + s > r$; at $r = 2$ a one-voxel sheet stops on a 1:1
  slope, a two-voxel sheet goes on;
- a voxel one above its neighbours slides up to $R$ columns over them
  to a drop: a surface is level to one voxel per $R$ columns (14° at
  $R = 4$).

The measured pour (§8): a 16³ cube on flat stone, $r = 2$, $R = 4$,
settles in 17 s, 7 voxels high at the centre, reaching 22 voxels
(1.4 m) from it.

## 5. Cost

A candidate is a lava voxel within Chebyshev 1 of air or fuel in an
awake brick (the executor's near mask). Its evaluation reads 6 faces
(quench), 6 more if disturbed (fuel), and in a side step at most
$1 + (r + 1) + R \cdot (r + 3)$ voxels ($1 + 3 + 4 \cdot 5 = 24$ at the
defaults, 36 with the faces); a down step reads one. Per brick a step evaluates at most
`budget` (128) candidates, a share drawn from (brick, tick). Lava with
no air or fuel within one voxel (inside a pool) is never evaluated, and
asleep bricks cost nothing.

Wheel entries: one cooling entry per move and per placed voxel, alive
$c$ ticks (two for an inside voxel); a moving cubic metre makes about
$4096 \times$ its mean moves, freed as they fall due.

## 6. Cooling

An entry made at tick $t_0$ falls due at the first rest-step tick at
or after $t_0 + c$:

$$s = \lfloor (t_0 + c)/e \rfloor,\quad
s^* = s - (s \bmod 9) + 8,\quad
\text{due} = \begin{cases} t_0 + c & s^* = s \\ s^* e & \text{else} \end{cases}$$

which is less than $t_0 + c + 9e$, and on which no lava moves, so a
cooling and a move never write the same voxel in one tick. At due:
lava with a face that is not lava becomes basalt; lava with six lava
faces is scheduled again (payload 1) and becomes basalt at its next
due whatever its faces. Entries are not cancelled when lava moves on:
whatever lava stands at the voxel when the entry falls due cools.

## 7. Ignition

For a disturbed lava voxel and each fuel face neighbour with ignition
chance $\pi_m$ (Q16, from `ignite_ppm`), per flow step

$$p = \min\!\big(1,\; \pi_m \cdot \text{ignite\_per\_mille}/1000 \cdot w\big)$$

with $w$ the budget's weight (candidates / budget, Q16) like
`fire_ignite`'s. At the defaults and $e = 1$ that is $\pi_m$ a tick:
twice an ember face neighbour's rate (fire evaluates every 2 ticks),
so a lava neighbour counts as two embers. Wood (3000 ppm) beside
lava catches in about 17 s on average per face, leaves (12 000 ppm) in
about 4 s. The burn-out is the fire's (`schedule_burn`: three quarters
to dimming, the fuel's product at the end).

## 8. Tests

`crates/lithium-sim/tests/lava.rs`:

- `a_pour_spreads_keeps_its_volume_and_stops`: 4096 voxels every second
  until it settles (17 s), front at most 2 thick, every brick asleep
  after;
- `lava_runs_downhill`: a block on a 1:2 staircase runs over 30 voxels
  down, under 12 back;
- `lava_cools_to_basalt`: a two-thick slab all basalt after $c$; a
  filled pit cools to 44 basalt and 4 lava (the inside) after $c$, all
  48 basalt after $2c$;
- `lava_sets_fuel_alight`: a wooden wall beside lava burns;
- `generated_lava_lies_still`: a painted lava sea with every brick awake
  stays as it was, no entries;
- `lava_is_thread_count_independent`: a pour over wood, 1 and 4
  threads and a rerun, equal hashes every tick.

`lava.rs`'s own tests: cooling falls due on rest steps for several
$e$, and the cycle holds every direction.

## Read next

[fluids.md](fluids.md), [simulation-math.md](simulation-math.md) (the
executor, budgets, the wheel), [heat-math.md](heat-math.md).
