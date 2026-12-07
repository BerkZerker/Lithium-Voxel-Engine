# Simulation (world ticks): maths

Notation, derivations, algorithms, constants and tests for the tick
framework described in [simulation.md](simulation.md). Constants are the
built values (§16).

## Contents

1. [Notation](#1-notation)
2. [Random ticks as a Poisson process](#2-random-ticks-as-a-poisson-process)
3. [Staggered periodic work](#3-staggered-periodic-work)
4. [Hashed randomness](#4-hashed-randomness)
5. [Thresholds and fixed-point probability](#5-thresholds-and-fixed-point-probability)
6. [Front speed of a pull rule](#6-front-speed-of-a-pull-rule)
7. [Fire](#7-fire)
8. [Grass](#8-grass)
9. [Foliage reach](#9c-foliage-reach)
10. [Data transform rules](#10-data-transform-rules)
11. [Frozen chunks pause](#11-frozen-chunks-pause)
12. [The timing wheel](#12-the-timing-wheel)
13. [Budget arithmetic](#13-budget-arithmetic)
14. [The fixed-point obligation](#14-the-fixed-point-obligation)
15. [Determinism argument and state hashes](#15-determinism-argument-and-state-hashes)
16. [Constants as built](#16-constants-as-built)
17. [Tests](#17-tests)

## 1. Notation

| Symbol | Meaning | Value |
|---|---|---|
| $\Delta t$ | tick length | $1/20$ s |
| $t$ | tick index, $\lfloor \text{step}/6 \rfloor$ of the 120 Hz `WorldClock` | |
| $V$ | voxels per brick | 512 |
| $k$ | random draws per awake brick per tick | 4 |
| $q$ | probability that a given voxel is drawn in one tick | $\approx 7.79\times10^{-3}$ |
| $p$ | rule pass probability per draw | per rule |
| $\pi = qp$ | per-tick success probability of a random rule on one voxel | |
| $\lambda = q/\Delta t$ | per-second draw rate of one voxel | $0.156\ \text{s}^{-1}$ |
| $\mu = \lambda p$ | per-second success rate | |
| $K$ | period of a periodic rule in ticks | |
| $\theta$ | 32-bit threshold, pass iff $r < \theta$ | $\operatorname{round}(p\,2^{32})$ |
| $M(x)$ | `hash_u32` (lowbias32), `crates/lithium-core/src/hash.rs` | |
| $s$ | 32-bit seed derived from the 64-bit world seed (`feature_seed`) | |
| $\sigma_\rho$ | 32-bit salt of rule $\rho$ | hash of the rule id |
| $\Delta n$ | ticks a chunk was away or frozen | |
| $N(x)$ | neighbourhood of voxel $x$ | per rule |
| $\Delta$ | offset $x - y$ from a source $y$ to a target $x$ | |
| $Q16$ | fixed point with 16 fractional bits, $1 \equiv 65536$ | |

## 2. Random ticks as a Poisson process

Each tick, each awake brick draws $k$ positions uniformly from its 512
voxels, with replacement. A given voxel is hit with probability

$$q = 1 - \left(1 - \frac{1}{V}\right)^{k} \approx \frac{k}{V}.$$

With $k=4$: $q = 7.7896\times10^{-3}$. The number of ticks until the first
hit is geometric:

$$P(T = n) = (1-q)^{n-1}q,\qquad E[T] = \frac1q,\qquad
\operatorname{median}(T) = \left\lceil\frac{\ln 2}{-\ln(1-q)}\right\rceil.$$

So $E[T] = 128.4$ ticks $= 6.42$ s and the median is 89 ticks $= 4.45$ s.

A rule that passes with probability $p$ on a hit succeeds per tick with
$\pi = qp$. As $\pi \to 0$ the successes form a Poisson process of rate
$\mu = \pi/\Delta t$ per second:

$$P(\text{no success in time } \tau) = (1-\pi)^{\tau/\Delta t} \to e^{-\mu\tau}.$$

**Thinning.** Draws land uniformly on all 512 positions; a draw on a voxel
whose material has no random rule is discarded. The per-voxel rate is
therefore $kp/(V\Delta t)$ whatever the number of tickable voxels in the
brick, which is what makes rates a property of the material, not of the
brick's contents. Several random rules share the same $k$ draws: each
rule on the drawn voxel's material is evaluated with its own hash.

**Draw positions.** Draw $j$ of brick $b$ at tick $t$ is voxel index

$$i_j = r_{\text{draw}}(b, t, j) \gg 23 \in [0, 512),$$

the top 9 bits of the hash in [§4](#4-hashed-randomness) (the top bits of
lowbias32 are the best mixed).

## 3. Staggered periodic work

A periodic rule $\rho$ with period $K$ runs in brick $b$ only on ticks

$$(t + \varphi_\rho(b)) \bmod K = 0,\qquad
\varphi_\rho(b) = M\big(\text{hash3}(s \oplus \sigma_\rho, b_x, b_y, b_z)\big) \bmod K.$$

This spreads periodic work evenly across ticks. Properties:

- Each brick runs exactly once every $K$ ticks, so per-voxel rates are
  exact: a rule needing rate $\mu$ uses per-run probability
  $p = \mu K \Delta t$ (or the product form of [§7](#7-fire)).
- With $N$ awake bricks the bricks running on a tick are $\text{Binomial}(N, 1/K)$
  under the hash model: mean $N/K$, standard deviation
  $\sqrt{N(1/K)(1-1/K)}$. For $N = 10{,}000$, $K = 2$ that is $5000 \pm 50$:
  the load is flat.
- The pattern is a pure function of $(s, \rho, b, t)$, so it is the same
  on every machine and needs no state.

## 4. Hashed randomness

All randomness is counter based: a pure function of its inputs, with no
state. With $M$ = lowbias32 and `hash3` (`lithium_core::hash`, shared with the
generator):

$$s = \text{seed}_{lo} \oplus M(\text{seed}_{hi})$$

$$k_v = \text{hash3}(s \oplus \sigma_\rho,\ v_x, v_y, v_z),\qquad
k_t = M\big(t_{lo} \oplus M(t_{hi})\big)$$

$$r(\rho, v, t, d) = M\big(M(k_v \oplus k_t) + d \cdot \texttt{0x9E3779B9}\big)$$

where $t_{lo}, t_{hi}$ are the halves of the 64-bit tick and $d$ is the
draw index for a rule that needs several values (the golden-ratio step is
the one `hash::next` already uses). $\sigma_\rho = M(\text{rule id} \cdot \texttt{0x85EBCA6B})$.
Brick draw positions use $v = b$ (the brick coordinate) and a dedicated
salt $\sigma_{\text{draw}}$.

Why this construction:

- Every input enters through at least one full avalanche of $M$, so
  neighbouring voxels, consecutive ticks and different rules give
  uncorrelated values.
- It uses only wrapping integer multiply, xor and shifts: identical on
  x86, ARM and in WGSL.
- No call order: a rule may draw values in any order or skip draws, and
  other rules' values do not move.

## 5. Thresholds and fixed-point probability

A probability $p$ is stored as $\theta = \operatorname{round}(p\,2^{32})$ in
a `u64` (so $p = 1$ is representable) and tested as $r < \theta$ with $r$
a uniform `u32`. The test passes with probability exactly $\theta/2^{32}$.

Products of probabilities (fire, below) use $Q16$:

```
fn mul_q16(a: u32, b: u32) -> u32 { (a * b + 0x8000) >> 16 }   // a, b <= 65536, u64 maths
```

Rounding to nearest makes the error of one product at most $2^{-17}$;
a product of $n$ factors is within $n\,2^{-17}$ of the real value, which is
far below anything a player can see, and, more important, identical on
every machine.

## 6. Front speed of a pull rule

Model a 1D line of susceptible voxels ahead of a converted front. A pull
rule converts a voxel at rate $\mu$ if a converted voxel lies within
Chebyshev distance $R$. Positions $1..R$ ahead of the front are all
eligible. The first conversion among them comes after an
$\text{Exp}(R\mu)$ wait and lands uniformly on $1..R$, so the front jumps
by $(R+1)/2$ on average. By memorylessness the new window is again $R$
fresh eligible voxels, so the front moves at

$$v = R\mu\cdot\frac{R+1}{2} = \frac{R(R+1)}{2}\,\mu\ \ \text{voxels/s}
= \frac{R(R+1)}{32}\,\mu\ \ \text{m/s}.$$

For $R = 1$ this is $\mu$ voxels per second ($v \approx h\,\Delta x$).
In 2D and 3D the front is a surface; along an
axis the 1D model applies per row, slightly underestimating the speed
because diagonal neighbours also contribute. Treat it as the tuning
formula and measure the real speed in the front-speed test.

## 7. Fire

### 7.1 Rule

The shape is Drossel and Schwabl's forest-fire automaton
made into a game rule: a pull rule on fuel, a per-neighbour hazard instead
of "ignites if any neighbour burns", a burn duration instead of one-tick
burning, and no spontaneous ignition. Fuel voxel $x$, evaluated every
$K_f = 2$ ticks (staggered, [§3](#3-staggered-periodic-work)), with burning
set $B$ = voxels that are `EMBER` or `EMBER_DYING`:

$$P_{\text{ign}}(x) = 1 - \prod_{y \in N_2(x)\cap B}\big(1 - p(x \leftarrow y)\big),\qquad
p(x\leftarrow y) = \min\!\big(1,\ \pi_{m(x)}\ \omega(\lVert\Delta\rVert_\infty)\ w(\Delta)\big)$$

with $N_2(x)$ the $5^3$ box around $x$ (124 neighbours), $\pi_m$ the
per-evaluation base ignition chance of material $m$, $\omega(1) = 1$,
$\omega(2) = 1/4$, and a direction weight shaped like Rothermel's surface
spread model, $R \propto 1 + \phi_w + \phi_s$:

$$w(\Delta) = 1 + \phi_s(\Delta_y) + \phi_w(\Delta),\qquad
\phi_s = \begin{cases}2 & \Delta_y > 0\ \text{(target above the flame: fire climbs)}\\ 0 & \Delta_y = 0\\ -0.6 & \Delta_y < 0\end{cases}$$

$$\phi_w(\Delta) = c_w\,\max\!\Big(0,\ \frac{\mathbf w_q \cdot \Delta_{xz}}{\lVert\mathbf w_q\rVert\,\lVert\Delta_{xz}\rVert}\Big)\min\!\Big(1, \frac{\lVert\mathbf w_q\rVert}{w_{\text{ref}}}\Big),\qquad c_w = 2,\ w_{\text{ref}} = 6\ \text{m/s}$$

$\mathbf w_q$ is the **quantised prevailing wind**, part of simulation
state (16 direction sectors, speed in 0.25 m/s steps), not the gusting
presentation field ([wind-math.md §2](wind-math.md#2-the-wind-field)):
`WindField::prevailing` of the world's wind
([wind-math.md §5](wind-math.md#5-the-rounded-wind-of-the-simulation)).
$\phi_w = 0$ when $\Delta_{xz} = 0$.

Integer evaluation: per offset the rule keeps the slope term, $\omega$
and, for each of the 16 wind sectors $j$, the clamped cosine
$c_j(\Delta) = \max(0, \lfloor 2^{16}\,\mathbf w_j \cdot \Delta_{xz} /
\lVert\Delta_{xz}\rVert\rfloor)$ (integer dot products and an integer
square root), built once. Each evaluation reads the world's current
$\mathbf w_q$ (it may change between ticks) and forms
$W = \omega\,(2^{16} + \phi_s + c_w\,c_j\,\min(1, s/w_{\text{ref}}))$
in Q16 for its sector $j$ and speed $s$. Per evaluation:

```
S = 65536                                       // survival, Q16
for y in N2(x) ∩ B, in offset order:
    p = min(65536, mul_q16(pi[m(x)], W[offset(y)]))
    S = mul_q16(S, 65536 - p)
ignite = (r(ρ_fire, x, t, 0) >> 16) < 65536 - S
```

Candidates are found with bit masks, not by scanning fuel: the burning
mask of the brick and its 26 neighbours is dilated by 2 voxels (separable:
x, then y, then z, each an OR of shifts by $\pm1, \pm2$; bit $y\cdot8+x$ of
word $z$, so x is a shift by 1, y a shift by 8, z a word offset) and
intersected with the fuel mask.

### 7.2 Burn-out

Ignition at tick $t_0$ schedules burn-out with payload $m(x)$ at

$$t_{\text{out}} = t_0 + \Big\lfloor T_m\Big(\tfrac34 + \tfrac{r \gg 16}{2^{17}}\Big)\Big\rfloor,$$

uniform jitter of $\pm25\%$ around the material's burn time $T_m$, and a
dimming entry at $t_0 + \lfloor\frac34 (t_{\text{out}} - t_0)\rfloor$ that
turns `EMBER` into `EMBER_DYING`. Products: foliage and flowers to air,
`WOOD` and `BARK` to `CHARCOAL`, ground `GRASS` to `ASH` (built: grass
regrows over ash, §8), mushrooms to air. A flame burning out over a
`GRASS` voxel scorches it to `ASH`, so a burnt meadow is ash even where
the ground itself never caught. An ember a command placed (unknown fuel)
burns with $T = 60$ and leaves air.

A burn-out of a fuel that holds things up or is a tree's foliage
($\text{settles}(m) = \text{supports}(m) \lor \text{tree}(m)$)
also emits `CommandKind::Settle` of $x$; the tick
gathers its settles' seeds and applies one settle after its other
commands, a consequence (the connectivity search of
[destruction-math.md §11.1](destruction-math.md#111-remnants-their-particles-and-the-burn-out-settle)).
Burning voxels support, so the search sees a burning log as whole.

### 7.3 Spread speed

Per evaluation the wait for ignition from one neighbour is geometric with
mean $K_f/p$ ticks, so one neighbour drives a speed of $p/(K_f\Delta t)$
voxels per second along the line to it. With the default pack's dry grass
($\pi = 0.015$, §16): on the ground beside a burning voxel $w = 1$, so
$p = 0.015$ and 0.15 voxels/s; up a blade ($w = 3$) $p = 0.045$ and 0.45
voxels/s; downwind at 6 m/s or more ($w = 3$) the same. Ignition is a
product over every burning voxel in the $5^3$ box, so a front in dense
fuel, with several burning neighbours and the reach-2 ring, runs much
faster than one neighbour's speed. `a_meadow_fire_spreads_downwind_and_burns_out`
(`tests/fire.rs`) checks the shape of the spread and the downwind and
upwind difference.

Ground grass has a low ignition chance (0.003): it mostly scorches under
burning blades rather than igniting. Tree fuels (bark 0.006, wood 0.003,
leaves 0.012, dark leaves 0.01) are high enough for a ground fire to climb
a trunk into the crown.

## 8. Grass

**Spread.** Random rule on `DIRT`. Voxel $x$ converts to `GRASS` on a
passing draw if it is disturbed (bit set in the `DisturbedMask`),
exposed (air above), and some `GRASS` voxel lies within $\pm R$
horizontally and $\pm1$ vertically ($R$ = `spread_reach`, 2). With
$p = 1/n$ ($n$ = `spread_one_in`) the 1D front of §6 moves at

$$\mu = \lambda p = \frac{0.156}{n}\ \text{s}^{-1},\qquad
v = \frac{R(R+1)}{2}\mu = 3\mu.$$

At $n = 2$, $v = 0.234$ voxels/s (0.88 m/min); `grass_front_speed` (a
one-voxel strip of disturbed dirt, run at $n = 2$ to check the model)
measures the front within 15 % of $3\mu\cdot600$ voxels after 600 s. A
crater fills faster than the 1D front: every voxel of the rim's band seeds
it, and a conversion anywhere in a 5-voxel-wide window advances the front
there, about $10\mu$ voxels/s in 2D. The rate is data-driven (`[growth]`
in `rules.toml`) with $n = 20$ by default, so that a 4 m crater greens
over in five to ten minutes (`a_crater_greens_over_in_five_to_ten_minutes`),
the blades following 30-90 s after each voxel. Spread also converts `ASH` (burnt
ground), except while an ember burns within its window
(`ash_waits_for_fire`), and each conversion wakes the bricks within its
reach (a dilation of one voxel would leave a sleeping brick two voxels
away unnoticed).

**Death.** OnNeighbourChange with delay 100 ticks: when the voxel above a
`GRASS` voxel changes, schedule a check; if the voxel above is then
opaque, `GRASS` becomes `DIRT`. The delay lets a briefly passing object
not kill grass.

**Sprouting.** Each conversion schedules a sprout at
$t + s_{\min} + (r \bmod (s_{\text{span}} + 1))$ ticks (600 and 1200
by default: 30 to 90 s). The sprout asks the
`GrowthSource` for the blade on that column (`GeneratorPipeline::blade_at`,
which builds the column the way chunk generation does for a column inside
its chunk, cached per chunk and thread; a pure function of seed and
column), and writes it into air only, rooted on the grass voxel (a crater
floor lower than the generated surface gets the same blade, lower).

**Regrowth of cut blades** (`blade_regrow`, id 13). OnNeighbourChange on `GRASS` with
delay $g_{\min}$ = `regrow_min_ticks`: when a face neighbour of a grass
voxel changes (the blade above it cut, burnt or dug), a check runs
$g_{\min}$ ticks later; if the voxel above is then air, it schedules a
sprout at $t + 1 + (r \bmod (g_{\text{span}} + 1))$ with $r$ the rule's
draw for (seed, rule, voxel, tick). So a cut blade is back between
$g_{\min} + 1$ and $g_{\min} + g_{\text{span}} + 1$ ticks after the cut
(2400 and 3600 by default: 2 to 5 minutes), each blade on its own tick,
as the generator grows it (a leaning blade into air only: where two
columns' blades lean into one voxel, the first to sprout keeps it). A
column the generator grows no blade on grows nothing; a generated
meadow nobody touched has no neighbour change and never runs the check
(`Triggered`).

## 9c. Foliage reach

`lithium_core::foliage`. Let $F$ be the voxels of foliage that
detaches (material reach $r_m > 0$), $W$ the wood (flagged `tree`, not
`foliage`) and the voxels of unloaded chunks (what the search cannot
see holds), and let steps go to the 26 neighbours. The wood distance of
$v \in F$ is the length $d(v) \ge 1$ of the shortest path $w, f_1, ...,
f_k = v$ with $w \in W$ and every $f_i \in F$ ($d = 1$ next to wood).
$v$ is detached when no such path exists or $d(v) > r_{m(v)}$.

**Reach.** On the example pack's generated forest (three seeds,
the tuning aid `lithium-content/tests/foliage_reach.rs`): with 26
neighbours every leaf has a path, the farthest 18-19 steps (leaf plates
up to 20 voxels long hang off one-voxel twigs); with 6 neighbours 3-6 %
of the leaves have none (thin plates touch only at edges and corners),
which is why the walk takes 26. At 1/16 m voxel resolution,
the reach is $r = 24$ steps (1.5 m), the smallest round number above the
generator's 19 with a margin, so no intact generated tree loses a leaf
and a crown cut from its wood goes. Grown leaf balls have radius 4-6
around a spent tip. In the default pack, every bush blob sits on a wood
stem so its leaves lie at most 19 steps from wood, and its 20 tree leaf
materials take 24. A few hundred leaves a patch (0.2-2 %, the
conifers' needles, dithered specks touching no other leaf) still have
no path; ferns and vines keep 0.

**The check of bricks** $B$ (a box). Let $R = \max r_m$ (at most 120 so
depths fit a byte). Seeds: $S = F \cap (B \text{ grown by one voxel})$.
Walk 1: breadth first from $S$ through $F$ to depth $2R$, giving $E$ and
the depth $e(v)$. Candidates: $C = \{v \in E : e(v) \le R\}$. Walk 2:
breadth first inside $E$ from the voxels of $E$ next to $W$ (distance 1)
to depth $R$, giving $d_E$. Detached: $v \in C$ with $d_E(v)$ missing or
above $r_{m(v)}$.

*Exact on $C$.* A path of length $\le R$ from wood to $v \in C$ has
every voxel within $R$ steps of $v$, so within $2R$ of $S$: it lies in
$E$, and $d_E(v) = d(v)$ whenever $d(v) \le R$. *Complete.* A voxel
whose last holding wood the command removed was within $r \le R$ steps
of it, through foliage starting next to that wood, which lay in $B$:
the path's first surviving voxel is in $S$, so $e(v) \le R$ and $v \in
C$. Foliage beyond reach before the command and within $R$ of $B$ is
detached too (the rule applies wherever something is checked). Past
$|E| > 2^{18}$ the check gives up and detaches nothing.

**Cost.** A brush through a trunk: $B$ of a few bricks, $E$ a crown's
foliage within $2R = 48$ steps, a few thousand to some ten thousand
voxels. Both walks go a depth at a time over the touched bricks' bit
masks (`foliage/search/layers.rs`): depth $k + 1$ is depth $k$ grown by
its 26 neighbours (shifts of eight words a brick, spilling into the
neighbour bricks) and cut to $F$ (walk 1) or $E$ (walk 2). Breadth-first
depths are shortest path lengths, so $E$, $e$ and $d_E$ do not depend on
the order, and both walks give up exactly when $E$ passes $2^{18}$
(the count then is the voxels reached by the depth that passed it;
`the_layers_detach_what_the_queue_walk_detaches` checks the layer walk
against a reference queue walk). The simulation's queued checks
are single bricks, searched together every `foliage_check_every` (5)
ticks: $B$ is the union of the queued bricks, and the detached set of
the union is the union of the bricks' own (each candidate's distance to
wood is a property of the world, and $E$ of the union holds every
brick's $E$). Only if that search passes $2^{18}$ do the checks run one
by one, stopping once their visits pass `foliage_search` (131,072) in a
tick, after at least one check.

**The fall.** A job of $n$ voxels removes $\lceil n / 60 \rceil$ a tick
(`FALL_TICKS`, 60: 3 s) in an order sorted by
`mix64(x ^ y << 21 ^ z << 42 ^ rotl(serial, 17))`, so it ends within 60
ticks unless the shared budget `foliage_writes` binds; jobs take their
shares in serial order.

**The budget.** A fallen voxel shows as a leaf with the share $s$
(`particles.toml` `detached_share`). A leaf costs a particle for its
flight $T = h / v$ ($v$ = `fall_m_s`, 0.7 m/s); over the cap, landed ones
go first. With a crown's mean height $h \approx 6.5$ m, $T \approx 9.3$ s,
longer than the 3 s the fall takes, so a crown of $n$ voxels has up to
$s\,n$ leaves in the air at once. The default pack's $s = 0.1$ keeps a
40,000-voxel crown near the particle cap (`MAX_PARTICLES`, 4,096), shared
with the wind's shed leaves and a blast's remnants; the example pack's
$s = 1$ suits small crowns. Everything is integer and on the main thread:
the same on any thread count (the hash map of the walks is lookups only,
the walks run in queue order from seeds in key order).

## 10. Data transform rules

A `transform` rule
is a random rule with threshold $\theta = \lfloor 2^{32}/n \rceil$ for
`one_in` $= n$ (`rng::threshold(1, n)`), so with $k$ draws per awake brick
a candidate voxel converts with probability

$$p_{\text{tick}} = \frac{k}{512}\cdot\frac{1}{n}$$

per tick while its conditions hold (`near` present, `away` absent, the
disturbed bit when asked), and its mean time is $512 n/k$ ticks: with
$k = 4$, $n = 8$ that is 1024 ticks, 51.2 s at 20 ticks per second. A drawn
candidate whose conditions hold converts and reports `Active`; one whose
conditions fail reports `Idle`, so its brick sleeps after the probe,
and the write that brings `near` or takes `away` wakes it: a
write touches the bricks around its voxels (their 26 neighbours). Its fixed-point class is
`NeedsDisturbed` with `disturbed = true`, else `NeedsForeign` of its
`near` material (or of `from` without one): the pack author vouches that
the generator never places that material (§14).

## 11. Frozen chunks pause

A chunk outside the loaded window (evicted, or its neighbourhood not
loaded) pauses: its simulation time stands still.

Write $t_f$ for the tick it froze at and $t_r$ for the tick it thaws at.
An entry due at $d$ when the chunk froze is stored with the delay
$\delta = d - t_f$ and runs at $t_r + \delta$; an entry scheduled into
the frozen chunk at tick $t$ for $d$ is stored with $\delta = d - t$
(as if it was scheduled at $t_f$), and the frozen-record digest
counts it at $t_f + \delta$, the due it would show there, so a record
hashes the same however it was filled. Entries with $\delta \le 0$ all run
at $t_r$, with that tick's other due entries. Awake bricks draw again from
$t_r$ with the tick's own random values. So the frozen chunk's history
is its history with the ticks $t_f .. t_r - 1$ removed: a fire burns on
from where it stopped, a sprout still lands its delay counted in ticks
the chunk ran.

## 12. The timing wheel

A hashed timing wheel (Varghese and Lauck, 1987) with $W = 256$
slots, plus an ordered overflow map for far entries:

```
struct Scheduled { due: u64, prio: i8, voxel: IVec3, rule: RuleId, payload: u16 }

insert(e):
    if e.due < now + W: slots[e.due % W].push(e)            // O(1)
    else:               overflow.insert(key(e), e)           // O(log n), BTreeMap

tick(now):
    // migrate entries that entered the horizon
    while overflow.first().due < now + W: move it into its slot   // O(log n) each, once per entry
    due = take(slots[now % W])                                    // all have due == now
    sort due by (brick, prio, voxel.z, voxel.y, voxel.x, rule)    // O(e log e), one sort of packed keys
    for e in due: if rule's precondition still holds: run(e)      // lazy cancellation
```

Every slot entry has $due < now + W$ when inserted, and slot `due % W` is
drained exactly at tick `due`, so a drained slot holds only entries due
now. **Cancellation is lazy**: entries are never removed early; the rule
checks at fire time that the voxel still is what the payload says. The
sort key, not insertion order, fixes execution order, so the result does
not depend on which worker scheduled first. Voxel keys order as
$(z, y, x)$, the same order as `propagate_changed` sorts
(`crates/lithium-core/src/propagate.rs:96`) and as the linear index
convention. `glam::IVec3` has no `Ord`, so keys use a wrapper ordered by
that tuple.

## 13. Budget arithmetic

Per tick, with $A$ awake bricks, $c_b$ worker time per awake brick, $T$
sim threads, $C$ changed bricks and $c_a$ main-thread apply cost per
changed brick (brick write plus propagation):

$$\tau_{\text{tick}} \approx \frac{A\,c_b}{T} + C\,c_a.$$

There is no per-frame tick budget: simulated time is never discarded
([simulation.md §7](simulation.md#7-time-and-slow-down)). In a window the
simulation thread runs a step when the pacer's backlog reaches one, so
the tick leaves the frames: a frame waits at most 4 ms for a running step
and is drawn without the world after that. Simulated time keeps up while
$\tau_{\text{tick}} + \tau_{\text{steps}} \le$ the tick period
($1/\text{TPS}$, 50 ms), $\tau_{\text{steps}}$ being the steps between
ticks; past it the world runs at $1 / (\tau_{\text{tick}} +
\tau_{\text{steps}})$ ticks a second, players included. Offscreen and
under `--simulate`, `Session::simulate` runs every step. Upload:
$C \cdot 576$ B; 1000 bricks is 576 KB.

`cargo test --release -p lithium-sim --test bench -- --ignored --nocapture`
prints the prepare, compute and apply times of a burning pine copse at
several thread counts.

**Backlog clamp.** The `StepPacer` keeps unrun steps as a backlog (a
wall-clock quantity, never simulation state); an update that stops early
(a step limit, a frame waiting for the world) returns its remaining
steps to it (`StepPacer::give_back`). The
backlog is capped at one second (120 steps); wall time beyond that is
dropped, simulated time is not.

### 13.1 The camera between the steps

`lithium_core::session::host`, `lithium-app/src/player.rs`. The
simulation thread runs a step when the pacer's backlog reaches one; let
$h = 1/120$ s be a step. After a run of steps that leaves the world at
step $S$ with a backlog of $b$ steps at time $t_0$, it publishes the
**beat** $(S, d)$ with

$$d = t_0 - b\,h,$$

the instant real time reached step $S$. A frame at time $t$ is

$$a = \frac{t - d}{h}$$

steps past the beat ($a \ge 0$; `Scene::ahead`). Presentation time
(wind, sway, water) is $(S + \min(a, 1))\,h$: continuous in $t$ while
steps arrive within a step of their due time, and standing when the
world does. The camera shows the player at step-time

$$\sigma = S - 1 + a - \tfrac12,$$

half a step (4.2 ms) behind the two-step interpolation a single-thread
loop would use (`CAMERA_SLACK_STEPS`): a step that starts up to half a
step late (the frame held the world for its 1 to 3 ms, or the thread
woke late) is published before $\sigma$ reaches it, so the camera never
runs out of steps to show and its speed is the player's. The feet at
$\sigma$ are read from a trail of the last four steps noted
$(s_i, x_i)$, straight between neighbours:

$$x(\sigma) = x_i + \frac{\sigma - s_i}{s_{i+1} - s_i}\,(x_{i+1} - x_i),
\quad s_i \le \sigma < s_{i+1},$$

clamped to the newest and the oldest. For $\sigma \in [S-1, S]$ this is
the lerp between the player's previous and current position, bit for
bit. Frames slower than steps leave gaps in the trail, which the line
bridges. Test: `the_camera_trail_runs_straight_between_the_steps_noted`.

## 14. The fixed-point obligation

Let $G$ be the generated world (every level 0 voxel equal to the
generator's output), with empty disturbed masks, no pending entries and
no awake bricks. **Claim:** with no commands, the state stays $G$
forever, and moreover every rule $\rho$ evaluated on any voxel of $G$
with any random value produces no output.

The first part is trivial (nothing is awake). The second part is the
real obligation, because a disturbance wakes bricks of generated terrain
around it, and rules then run on generated voxels. Each rule declares
how it meets it:

| Class | Condition | Examples |
|---|---|---|
| `Triggered` | Runs only from a scheduled entry, a neighbour change or a placement, none of which exist in $G$ | burn-out, grass death, sprouting, blade regrowth |
| `NeedsForeign(S)` | Its precondition requires a material in $S$ in the neighbourhood, and $S \cap M_{\text{gen}} = \emptyset$, where $M_{\text{gen}}$ is the set of materials the generator can emit | fire ignition ($S$ = embers) |
| `NeedsDisturbed` | Its precondition requires the target's disturbed bit | grass spread |

**How the test checks it.** Generate a region (a few chunks of meadow,
forest, slopes and snow), force every brick awake with empty disturbed
masks, and evaluate every registered rule on every voxel with $r = 0$,
so every threshold passes. Assert zero writes, wakes, schedules and
commands. Then run 10,000 ticks force-awake with normal hashes and assert
the per-chunk content hashes still equal the generator's. Separately,
compute $M_{\text{gen}}$ by scanning the generated region (and, as a
guard, the generator's material constants) and assert it is disjoint
from every `NeedsForeign` set. A game's rules get the same test through a
public test helper.


## 15. Determinism argument and state hashes

The tick function is

$$S_{t+1} = \text{apply}\Big(S_t,\ \text{cmds}_t,\ \big[f(S_t, w)\big]_{w \in W(S_t)}\Big)$$

where $W(S_t)$ is the work list sorted by key, $f$ is pure (it reads only
$S_t$ and hashes of $(s, t, v, \rho, d)$), and `apply` consumes outputs
in list order. $W$, each $f(S_t, w)$ and the order are independent of
thread count and timing, so $S_{t+1}$ is too.

**Per-tick hash** (rolling FNV-1a 64-bit checksum via
core's `StableHasher`, so it never changes with a standard library
release):

$$H_t = \text{FNV}\big(H_{t-1}\ \|\ t\ \|\ A_t\ \|\ E_t\ \|\ (\text{brick}, \text{changed voxel index}, \text{new material})\ \text{for every voxel the tick wrote, in application order}\big)$$

with $A_t$ the awake brick count and $E_t$ the number of entries run.
`World::sim_hash` $= \text{mix64}\big(H_t \oplus \text{rotl}(D, 17)\big)$, where
$D$ is the wrapping sum of the digests of **every pending entry**, in the
wheel or in a frozen record (absolute due ticks), so pending work is part
of `World::state_hash` and a chunk hashes the same whether it is active or
frozen (what makes a save made between ticks replay to equal hashes).
The water's and the heat's digests fold in after it (`Simulation::world_hash`).
Both are order-free: the heat's a wrapping sum of a mix per
cell kept as cells change, the columns' a wrapping sum of a mix per tile and
per body link, each seeded with its key, computed on the pool .
A sum detects a desync as well as a chain: any changed cell, span or link
changes its term.
`--sim-checksum` prints the state hash at every step and, offscreen,
before the frames and at the end of the run (offscreen the world
steps only under `--simulate SECS`, `--live-sim` or a simulating demo);
per-chunk content hashes (`World::chunk_hash`) remain the resync protocol.

**Where it runs.** Write $L_t$ for the set of level 0 chunks
loaded at tick $t$ (the streamer's window). The rules run in $c$ iff
$B_1(c) \subseteq L_t$ (its 26 neighbours loaded) and read only chunks
of $L_t$; the water runs in the window's chunks one in from its faces.
So $W(S_t)$ and every $f(S_t, w)$ depend on $(S_t, L_t)$: not on the
thread count (workers only read, results merge in key order), but on
what the streamer loaded. Two runs agree when their $L_t$ agree, which
a replay arranges by streaming in around each recorded anchor before it
runs on. Coarse levels are not in $S_t$, so propagation changes no hash.

**The simulation margin.** $L_t$ is level 0's whole window: the
traced cube of side $d$ chunks widened by a margin of $m$ chunks on
each horizontal face, $(d + 2m) \times d \times (d + 2m)$ chunks. With
the camera in chunk $0$ of the window (index $\lfloor (d+2m)/2
\rfloor$), the nearest horizontal face is $\lfloor (d-1)/2 \rfloor + m$
chunks away and the water runs one chunk in from it, so it moves at
least
$$R(m) = 4\,\mathrm{m} \cdot \left(\lfloor (d-1)/2 \rfloor + m - 1\right)$$
past the camera's chunk in every horizontal direction
(`config::sim_reach_chunks`); the setting's $R^*$ metres takes the
smallest $m$ with $R(m) \ge R^*$, at most 32 (`config::sim_margin_for`).
At $d = 31$: $R(0) = 56$ m and $R(10) = 96$ m (51-chunk window). The
tracers read only the cube, so a frame is a function of the cube's
chunks alone. Memory grows with the window's columns: level 0 holds
a budget of 7.0 mixed bricks per brick column (`WORST_BRICKS_PER_COLUMN_TENTHS`,
`LevelConfig::worst_bricks`), $(d + 2m)^2 \cdot 64 \cdot 7.0$ bricks:
$(51/31)^2 \approx 2.7$ times the cube's at $m = 10$.
$m$ is part of $L_t$, so a recording keeps level 0's window and a
replay with another one is refused.

**Shared budgets.** A budget shared over chunks (the water's far wakes,
the bodies' first sight and take-in) is spent in the order
$(\min_a d(c_a, B_0(c)),\ \text{key})$ over the anchor chunk centres
$c_a$, a total order that is a pure function of the state, $L_t$ and
the anchors: what happens near the player goes first.

**The simulation thread and the work pool.** Write
a step as $\sigma_s = \tau_s \circ \pi_s \circ \rho_s \circ \kappa_s$:
the commands due $\kappa_s$, the tick $\rho_s$ when $s$ starts one, the
players and physics $\pi_s$, the clock and the proposals $\tau_s$. The
world after $n$ steps is $\sigma_{n-1} \circ \dots \circ \sigma_0 (S_0)$
whichever thread runs each $\sigma_s$: the world and its session are
handed between the frame and the simulation thread whole, so a step
reads nothing another thread writes, and what a frame does to the world
between two steps (a command, a streamed chunk) is logged or recorded
at the step it happened before. So the states after every step, and the
hashes taken at each step's head, are those of the steps run on one
thread, whatever the frames' timing. The pool decides only when each
unit runs and on which thread: every unit's result is a function of its
inputs merged in key order, and the water's step $\omega_t$, run
between ticks, is joined before the tick $t+1$ reads it, so

$$\rho_{t+1}(S, \omega_t(W_t)) \text{ is the same whether } \omega_t \text{ ran on a back tier worker, on the tick's thread, or in the tick itself.}$$

Priorities change the wall time at which $\sigma_s$ completes, never
$\sigma_s$. Tests:
`the_simulation_thread_steps_a_lent_world_in_real_time` (the thread's
step hashes are those of the same steps in place),
`a_players_walk_replays_exactly` (a walking player, a pushed ball,
teleports, a replay) and `a_player_turning_every_frame_replays_exactly`
(an input every frame).

### 15.1 The time of day

`lithium_core::clock::day`. A time of day is a phase
$\phi \in [0, 2^{32})$, the fraction of a day in units of $2^{-32}$
(about 20 µs; $\phi = 2^{31}$ is noon, midnight wraps to 0). A
`DayCycle` holds an anchor step $s_a$, the phase $\phi_a$ there and the
steps per day $D = 120\,L$ for a day of $L$ seconds. At step $s \ge s_a$

$$
\phi(s) = \Big(\phi_a + \Big\lfloor \frac{(s - s_a)\,2^{32}}{D} \Big\rfloor\Big) \bmod 2^{32},
\qquad H(s) = 24\,\phi(s) / 2^{32},
$$

with a 128-bit intermediate (exact for any step count), and
$\phi(s) = \phi_a$ when $D = 0$ (stopped). `SetTime` sets
$(s_a, \phi_a) = (s, \phi_{\text{new}})$; `SetDayLength` sets
$(s_a, \phi_a, D) = (s, \phi(s), 120\,L')$, so $H$ is continuous across
a length change. Everything is integer, so the phase is the same on every
machine and in every replay; the hour in hours and the sun direction
derived from it (`SunPath::sun_dir`, `f32`) are presentation. The state
hash folds in $(s_a, \phi_a, D)$.

## 16. Constants as built

| Constant | Value | Justification |
|---|---|---|
| `SIM_TPS` | 20 | Slow ecological processes need no more; 6 physics steps per tick |
| `RANDOM_DRAWS` $k$ | 4 | $E[T] = 6.4$ s per voxel: fine grain for grass at about 4 hashes per brick per tick |
| `SLEEP_AFTER` | 40 ticks | 2 s without activity; the 100-tick grass check needs no wake (it is scheduled) |
| `FIRE_PERIOD` $K_f$ | 2 | 10 Hz fire evaluation: smooth fronts, half the per-tick load with stagger |
| $\pi_m$ (fire) | dry grass 0.015, blades 0.0075, light blades 0.009, flowers 0.0075, saplings 0.0075, leaves 0.012, dark leaves 0.01, ground grass 0.003, bark 0.006, wood and plank 0.003, mushrooms 0.0006 | Grass fronts at walking pace; tree fire climbs into crowns |
| $T_m$ burn time | dry grass 20, blades 30, leaves 60, ground grass 40, bark 200, wood 400 ticks | 1 s grass flashes to 20 s logs |
| $c_w$, $w_{\text{ref}}$ | 2, 6 m/s | Downwind spread up to 3 times, Rothermel's shape |
| Grass $p$, reach | 1/20, $\pm2$ h, $\pm1$ v (`[growth]`) | A 4 m crater greens over in 5-10 minutes |
| Grass death delay | 100 ticks | 5 s; a passing object does not kill grass |
| Blade regrowth $g_{\min}$, $g_{\text{span}}$ | 2400, 3600 ticks (`[growth] regrow_min_ticks`, `regrow_span_ticks`) | A mown meadow stays mown for 2 minutes and grows back slowly within 5, blade by blade (the sprout after a spread stays 30-90 s) |
| Wheel size $W$ | 256 | 12.8 s horizon covers burn-outs; longer delays use the overflow |
| Backlog clamp | 120 steps (1 s) | The `StepPacer`'s cap; then slow down |
| Sim threads | physical cores less two (at least one) | Machine setting; results do not depend on it |
| Work grain | 48 bricks per job | Balances scheduling overhead against parallel spread |
| Ember burn (placed) | 60 ticks, product air | A brush or the ignite item placed it; its fuel is unknown |

## 17. Tests

All headless (`cargo test`, no GPU), in `lithium-sim` unless noted;
[simulation.md §15](simulation.md#15-tests) lists the file that holds each.

| Test | What it proves |
|---|---|
| `thread_count_independent` | A scripted fire and grass scenario with sim pools of 1 and 8 threads: equal $H_t$ every tick |
| `replay_from_save` | Record commands, save part way, replay from the save: equal $H_t$ for the rest |
| `random_tick_rate` | Monte Carlo of the draw sampler: mean first-hit time within 3 standard errors of $1/q$ ($\operatorname{sd} = \sqrt{1-q}/q$); median 89 |
| `thresholds_are_exact` (`rng.rs`) | $r < \theta$ passes $\theta$ of $2^{32}$ values |
| `stagger_flat` | Each brick runs exactly once per $K$ ticks; per-tick counts match $N/K$ within $4\sigma$ |
| `grass_front_speed` | A 1D disturbed dirt strip: front position after 600 s within 15 % of $3\mu\cdot600$ voxels |
| `cut_blades_grow_back_slowly` (`grass.rs`) | §8: a mown 16 x 16 patch of the generator's blades is bare until $g_{\min}$ and every blade is back by $g_{\min} + g_{\text{span}} + 1$; grass under a slab dies to dirt |
| `nothing_but_grass_grows` (`grass.rs`) | The built-in rules are fire, the four grass rules and lava; a sapling stays a sapling for ten minutes while dug dirt beside it greens over |
| `a_meadow_fire_spreads_downwind_and_burns_out` (`fire.rs`) | A dry meadow with an ember: the burn scar is longer downwind than upwind; every ember burns out and the products match the fuel table |
| `burnt_out_leaves_drop_the_branch_they_held` | A branch held to its trunk only by leaves falls as one debris object when they burn out; the trunk stands (`fire.rs`) |
| `fixed_point_rules` | [§14](#14-the-fixed-point-obligation): $r = 0$ evaluation on a force-woken generated region produces nothing; 10,000 force-awake ticks keep generator hashes; $M_{\text{gen}}$ disjoint from foreign sets |
| `wheel_order` | Entries inserted in random order fire in key order; far entries migrate from overflow on time |
| `save_v3_round_trip` | Pending ticks, awake masks and attributes, in active chunks and a frozen record, survive save and load byte-identically; two saves of the same world are identical files |
| `a_chunk_outside_the_window_pauses_and_resumes` (`save_sim.rs`) | A chunk outside the loaded window changes nothing while it is away; back in, its entries run their remaining delays (§11) |
| `hazard_weights_follow_slope_and_wind` (`rules/fire.rs`) | §7.1: the per-sector cosines give the slope and wind weights |
| `a_cut_trunk_drops_its_crown_and_other_wood_keeps_its_reach` (`lithium-core/src/foliage/tests.rs`) | §9c against brute force: with one of two trunks under a leaf slab cut, exactly the leaves more than 24 (Chebyshev through the convex slab) from the other trunk fall, over at most 60 ticks, as particle sources; ground cover stays |
| `undo_brings_the_leaves_back_and_redo_lets_them_fall`, `a_replayed_check_detaches_the_same`, `a_cut_of_wood_and_a_brush_through_leaves_alone`, `queued_checks_run_together_on_a_round`, `a_save_in_the_middle_of_a_fall_goes_on_the_same` (`foliage/tests.rs`) | Undo mid fall and after it restores the hash before the step, redo the hash at undo; the recorded check replays to the same jobs; a cut into an object detaches, a brush through leaves does not, dirt holds nothing; one check per brick in key order, none off a round, all in one search on one; a save mid fall loads to the same state and falls the same |
| `example_trees_keep_every_leaf_within_reach` (`lithium-content/tests/foliage_reach.rs`) | §9c's reach: every leaf of a generated example forest patch has a 26-neighbour path to its wood within its material's reach, so an intact generated tree loses none |
| `a_cut_trunk_drops_its_crown_as_falling_leaves`, `a_burning_trunk_drops_its_crown_the_same_on_every_thread_count`, `undo_puts_the_crown_back_mid_fall`, `a_save_in_the_middle_of_a_fall_goes_on_the_same` (`lithium-sim/tests/foliage.rs`) | §9c in the tick: a crown falls within 60 ticks as leaf particles while the other tree keeps its own; fire takes the last holding wood (1 and 4 threads alike); undo, redo and a save mid fall |

## Read next

- [simulation.md](simulation.md): the high-level design these maths support.
- [water-math.md](water-math.md): the water step.
- [destruction-math.md](destruction-math.md): wear fades, [§14](destruction-math.md#14-wear-fade-schedule).
- [wind-math.md](wind-math.md): the wind field and the quantised prevailing term.
- [networking-readiness.md](networking-readiness.md): why determinism is held to this standard.
- [README.md](README.md): all systems.
