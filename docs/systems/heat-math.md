# Heat and reactions: the maths

Companion to [heat.md](heat.md). Everything here is integer arithmetic
on milli-degrees Celsius (m°C, `i32`) and per-mille coefficients, so
every machine computes the same bytes.

## Contents

1. [Units and keys](#1-units-and-keys)
2. [The step](#2-the-step)
3. [Sources, spread and sleep](#3-sources-spread-and-sleep)
4. [Reach: the sphere](#4-reach-the-sphere)
5. [Reaction probabilities](#5-reaction-probabilities)
6. [Memory and cost](#6-memory-and-cost)
7. [Constants](#7-constants)
8. [Determinism argument](#8-determinism-argument)

## 1. Units and keys

- Temperature $T$: `i32` milli-degrees Celsius. A source's temperature
  is limited to $-273$ to $10\,000$ °C (`HeatSettings::problem`).
- Coefficients: per mille, `u16`, read from `[heat]` as integers.
- Key of brick $b = (x, y, z)$ (global level 0 brick coordinates):
  $k(b) = ((z + 2^{20}) \ll 42) \,|\, ((y + 2^{20}) \ll 21) \,|\, (x + 2^{20})$,
  so `u64` order is (z, y, x) order. Bricks with a coordinate outside
  $[-2^{20}, 2^{20})$ (524 km from the origin) never enter the field.
- Ticks: the simulation tick $t$ (20 per second); a cell keeps the low
  32 bits of the tick of its last step, $\ell$, and is **due** when
  $(t - \ell) \bmod 2^{32} \ge E$ with $E$ = `every_ticks`.

## 2. The step

For a due brick $b$ with temperature $T_b$, ambient $A_b$, source weight
$w_b \in [0, 1000]$ and drive temperature $S_b$, and its six face
neighbours $n$ with $U_n = T_n$ if $n$ is in the field, else $A_n$:

$$
\Delta_b = \operatorname{round}\!\left(\frac{
  k_d \sum_{n} (U_n - T_b)
  + k_a (A_b - T_b)
  + \lfloor k_s w_b (S_b - T_b) / 1000 \rfloor
}{1000}\right),
\qquad T_b' = T_b + \Delta_b
$$

with `round(x / 1000)` $= \lfloor (x + 500) / 1000 \rfloor$ in `i64`.
$k_d$ = `conduct_per_mille`, $k_a$ = `loss_per_mille`, $k_s$ =
`drive_per_mille`.

**Stability.** Written as weights on the old values,

$$
T_b' \approx \Big(1 - \tfrac{6k_d + k_a + k_s w_b/1000}{1000}\Big) T_b
 + \tfrac{k_d}{1000}\sum_n U_n + \tfrac{k_a}{1000} A_b + \tfrac{k_s w_b}{10^6} S_b ,
$$

a convex combination when $6k_d + k_a + k_s \le 1000$, which the pack
loader checks (`HeatSettings::problem`). Then $T_b'$ lies between the
smallest and largest of $T_b, U_n, A_b, S_b$ up to one m°C of rounding:
no overshoot, no oscillation (the explicit scheme's CFL bound in this
form), nothing ever hotter than the hottest source.

**Jacobi.** All due bricks of a tick compute $T'$ from the values before
the tick's step, then all are written in key order. A brick's result
depends only on the old map, never on the order of evaluation.

**Steady state of one source brick.** With the neighbours at ambient
($U_n = A$) and $w = 1000$, $T^* - A = k_s (S - A) / (k_s + k_a + 6k_d)$.
A neighbour of a hot brick settles near $k_d (T^* - A)/(k_a + 6k_d)$
above ambient plus what its other neighbours give it: the excess falls
by a factor of about $k_d / (k_a + 6 k_d)$ per brick, so a halo's radius
is about $\log(\Delta_0 / \text{spawn}) / \log((k_a + 6 k_d)/k_d)$ bricks.

## 3. Sources, spread and sleep

**Counting.** For a brick's voxels $v$ with source rows $r(v)$ (material
$m$, temperature $S_m$, full count $F_m$):

$$
w_b = \min\Big(1000,\ \sum_m \big\lfloor 1000\, c_m / F_m \big\rfloor\Big),
\qquad S_b = \max_{m:\,c_m > 0} S_m
$$

with $c_m$ the number of voxels of $m$. Counted (one pass over 512 bytes
with a 256-entry table, or, when the brick's materials are known, each
of them eight voxels at a time) only for the bricks the journal touched since
the last tick and, for writes not made by the water, their six face
neighbours, sorted and deduplicated. A neighbour that was
not written itself keeps its count when it already has a counted cell
(its voxels are as they were: every write is in the journal), and one
without a cell holding no source material (its material summary, else
its voxels) counts nothing, so only written bricks are counted again. A
brick that counts
$w_b > 0$ and has no cell gets one with $T = A_b$ and $\ell = t - E$
(it steps this tick). A cell's $w$, $S$ and wake threshold are replaced
by every recount.

**Spread.** During the step, for a due brick $b$ and a face neighbour
$n$ not in the field, with $n$'s chunk loaded and in reach or held, and $T_b > A_n$:
$f_{b \to n} = \operatorname{round}(k_d (T_b - A_n) / 1000)$. The shares
a neighbour receives in one tick are summed; when $F_n = \sum f \ge$
`spawn_c`, $n$ enters with $T_n = A_n + F_n$, $\ell = t$, $w_n = 0$, its
wake threshold scanned. New cells are inserted in key order after the
step.

**Sleep.** After its step, a cell with $w_b = 0$ and $|T_b' - A_b| <$
`sleep_c` is removed.

**Wake threshold.** $W_b = \min$ over the `near_heat` reaction rows
whose `a` material occurs in the brick of their `above_c` (in m°C;
$+\infty$ when none). It is read by the reach's wakes (§4).

## 4. Reach: the sphere

The cells above are the field's store and transport, one
temperature per brick. What a rule feels is per voxel and spherical:
every cell holding a source (**radiant**, $w_b > 0$) radiates from the
centroid of its source voxels over a ball of its hottest source's
`reach_voxels` $R$.

**Units.** Lengths are in sixteenths of a voxel (Q4), so a centroid
needs no rounding: voxel $v$'s centre is $p(v) = 16 v + 8$, and a
brick's centroid over its source voxels $s$ is
$c_b = 128 b + \lfloor (16 \sum s_{\text{local}} + 8 n) / n \rfloor$
(componentwise, numerator non-negative). It is gathered in the same
pass as the count (§3), cached per source cell (not saved: after a
load the world's voxels give it again, and every write since the last
count would have recounted the brick), and dropped when $w_b = 0$.
Squared distances $d^2 = |p(v) - c_b|^2$ and $R_q^2 = (16 R)^2$ are
`i64`.

**Falloff.** With $\delta_b = T_b - A$ (negative for a cold source),

$$
f_b(v) = \begin{cases}
  \operatorname{trunc}\!\left(\dfrac{|\delta_b| (R_q^2 - d^2)^2}{R_q^4}\right)\operatorname{sgn}\delta_b & d^2 < R_q^2 \\
  0 & \text{otherwise}
\end{cases}
$$

in `i128` (the quartic, or biweight, shape $(1 - r^2/R^2)^2$): $\delta_b$ at the
centroid, $0.5625\,\delta_b$ at half the reach, smooth and zero at the
edge, a function of $d^2$ only, so every direction at one distance
feels the same heat. A voxel's temperature is

$$
T(v) = A + \max\big(0, \max_b f_b(v)\big) + \min\big(0, \min_b f_b(v)\big)
$$

(the hottest source and the coldest, so the radiants' order never
matters), and $v$ is **reached** when some $d^2 < R_q^2$. Outside
every ball $T(v) = A$, whatever its brick's cell holds: the halo cells
of §3 shape how hot a source brick gets and how fast it cools, not how
far heat reaches. A cube (the brick, or a Chebyshev box) would melt
$(5, 5, 5)$ voxels off a source with $R = 8$; the ball does not
($d^2 = 75 \ge 64$), while $(4, 4, 4)$ ($48$) and $7$ on an axis
($49$) melt and $8$ ($64$) does not (`snow_melts_in_a_sphere_round_a_heat_source`,
`reach_is_a_sphere_not_a_cube`).

**Ambient.** $A$ = `ambient_c` everywhere.

**The radiant list.** After the step, one pass over the cells in key
order collects the radiants $(k(b), c_b, \delta_b, R_q^2)$ into a
`Vec` reused across ticks. The bricks a ball can touch lie within
$K = \lceil R_{\max} / 8 \rceil$ bricks of its own on each axis ($R
\le$ `MAX_REACH` = 24, so $K \le 3$). For a brick $b$, the radiants
that may reach it are the $(2K + 1)^2$ key ranges $[k(b_x - K, y, z),
k(b_x + K, y, z)]$ over the rows $y \in b_y \pm K$, $z \in b_z \pm K$
(x is the key's low bits, so each row is contiguous), two binary
searches each, found once per brick and simulation view and read for
each of its voxels.

**Brick bounds.** For a brick's gate the rule needs bounds, not exact
values: with $d^2_{\min}$ the squared distance from $c_b$ to the
brick's nearest voxel centre (the centroid clamped to
$[128 b + 8, 128 b + 120]$), every voxel's $T(v)$ lies in
$[A + \min(0, \min_b f_b(d^2_{\min})), A + \max(0, \max_b f_b(d^2_{\min}))]$,
and no voxel is reached unless some $d^2_{\min} < R_q^2$.

**Wakes.** A radiant whose cell stepped this tick (every $E$ ticks per
source) wakes each loaded brick $n$ its ball touches ($d^2_{\min} <
R_q^2$) that holds a material with a `near_heat` threshold $W$ below
$A + f(d^2_{\min})$ (the cell's own $W_n$ when $n$ is a cell, else a
check of its material summary); a cold radiant wakes any brick with a
`near_heat` material. Woken bricks are sorted by key and deduplicated.

## 5. Reaction probabilities

A row's `chance_per_tick` $c$ (parts per 65 536) is a per-tick
probability $p = c / 65536$. The rule runs every $E_r$ =
`[reactions] every_ticks` ticks, so one evaluation passes with
$P = 1 - (1 - p)^{E_r}$, computed once at load in Q32 integers:
$q_0 = 2^{32} - c \cdot 2^{16}$, $q_{i+1} = (q_i \cdot q_0) \gg 32$, $P =
2^{32} - q_{E_r - 1}$. The draw is `SimRng::passes(1, P)` keyed by
(world seed, rule, voxel, tick) as for every rule. A voxel meeting a
row's conditions converts after a geometric number of evaluations with
mean $1/P$, the same expected time as per-tick draws.

Pace of the tests' rows: snow $c = 1638$ ($p = 1/40$, mean 2 s), ice
$c = 819$ (4 s), freezing $c = 328$ (10 s), lava quench $c = 65536$ (the
first evaluation).

## 6. Memory and cost

- **Cell:** key 8 bytes + value 16 bytes. The B-tree stores keys and
  values in arrays of 11 per node with a parent pointer, a slot index
  and a length; filled the way halos fill it (blocks of bricks in
  scattered order) a hot brick costs under 48 bytes (the
  `memory_per_hot_brick` test inserts 8000 cells under a counting
  allocator and asserts it). A sorted `Vec` would cost 24 bytes but O(n)
  inserts; the `BTreeMap` keeps logarithmic inserts and ordered
  iteration.
- **Step:** per due cell, six map lookups and five ambient reads; a
  torch's halo of about a hundred cells steps every fifth tick.
- **Reach (§4):** a pass over the cells a tick (the step's `due` scan
  already walks them), 32 bytes per radiant in the list plus a cached
  centroid in a `BTreeMap`. A stepped radiant's wakes test at most
  $(2K+1)^3$ bricks (27 at the default reach, 343 at the 24-voxel cap),
  each a distance and a map lookup or a material summary check; with no
  `near_heat` row the wakes are skipped. A rule's temperature read is
  $(2K+1)^2$ binary searches over the radiants once per brick, then per
  voxel one distance and one `i128` multiply per radiant in range (a
  torch: one; inside a fire bed: up to the 27 source bricks around it).
- **Recount:** one pass over 512 bytes per touched brick, only for
  bricks the journal touched.
- **Reactions:** the per-brick triggers (`Rule::brick_triggers`) read
  the brick's heat, temperature and disturbed bits once and keep the `a`
  of the rows that can act there: awake water bricks in a warm place
  cost a lookup, not a neighbourhood copy and 512 calls. A row's own
  `is_moving` check runs last, once a row could act.
- **Empty field:** one `is_empty` per tick.

## 7. Constants

The default pack (`crates/lithium-content/pack/reactions.toml`):

| Constant | Value | Why |
|---|---|---|
| `every_ticks` | 5 | 4 steps a second: a torch's halo settles in about 5 s |
| `conduct_per_mille` $k_d$ | 100 | per face; with $k_a$ a halo of 2-3 bricks around a torch |
| `loss_per_mille` $k_a$ | 60 | the halo's length scale; $6k_d + k_a + k_s = 860 \le 1000$ |
| `drive_per_mille` $k_s$ | 200 | a full source brick settles at about a quarter of its drive |
| `spawn_c` | 1.0 | below this a neighbour is not worth a cell |
| `sleep_c` | 0.5 | within this of ambient a sourceless cell leaves |
| `ambient_c` | 15.0 | every brick not in the field |
| `bricks_per_tick` | 2048 | the step's cap a tick (carry-over) |
| `max_bricks` | 65 536 | the field's cap |
| lava | 1100 °C, full at 64 voxels | basaltic lava |
| ember / ember_dying | 700 / 400 °C, full at 16 | a wood fire's coals |
| torch_flame / torch_flame_core | 600 / 900 °C, full at 8 | a small flame |
| `reach_voxels` | lava 12, ember 8, ember_dying 5, torch_flame 6, torch_flame_core 8 (16 voxels a metre) | how far each source's heat reaches (§4): a torch melts snow within half a metre, lava within 0.75 m; default 8, at most 24 |
| `[reactions] every_ticks` | 4 | 5 evaluations a second |
| `snow_melts_near_heat`, `ice_melts_near_heat` | above 0 °C, `near_heat`; 1638 and 819 per 65 536 a tick | inside a reach (the ambient is 15 °C, so the whole ball) snow goes in about 2 s, ice turns to water in about 4 s |

## 8. Determinism argument

1. The cells are a `BTreeMap` keyed by $k(b)$; every pass (recount,
   step, spread, sleep, radiants, wakes, save, digest) walks it or a
   sorted list in key order. A voxel's temperature takes the
   maximum and minimum over its radiants, which no order changes.
2. The step reads only the old map, the world at the start of the tick,
   and the clock; it writes after all reads (Jacobi).
3. All arithmetic is integer; the only float is the pack's `_c` values,
   converted once at load with `round` (the same on every IEEE machine).
4. The recount's counts, the step's new temperatures and shares, and
   the radiants' wake spheres are computed on the pool: each is a
   pure read of the old map and the world, collected in key order (the
   shares in the cells' and faces' order, the wakes sorted after), and
   applied on the tick's thread. Nothing depends on the pool size.
5. The digest is $\text{mix64}\big(\Sigma \oplus n\big) \mid 1$ over the $n$
   cells, with $\Sigma$ the wrapping sum of a mix of each cell's (key,
   $T$, $\ell$, wake, $w$, $S$-row, flags), kept as cells enter, change
   and leave (`heat/cells.rs`), so the hash reads it in one step;
   folded into `World::sim_hash` only when the field is not empty. The centroids and radiants are not in it: they are functions
   of the cells and the world, both hashed.
