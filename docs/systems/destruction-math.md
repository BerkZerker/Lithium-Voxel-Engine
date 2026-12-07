# Destruction and materials: the maths

Formulas, algorithms, bounds, constants and tests for the force-based
destruction described in [destruction.md](destruction.md).

## Contents

0. [Notation](#0-notation)
1. [Units and fixed point](#1-units-and-fixed-point)
2. [Step lengths and the 26-neighbourhood](#2-step-lengths-and-the-26-neighbourhood)
3. [Entry cost](#3-entry-cost)
   - [3a. Seams and fracture cells](#3a-seams-and-fracture-cells)
4. [Transfer and decay](#4-transfer-and-decay)
5. [Distance falloff](#5-distance-falloff)
6. [Why the fill has one exact answer](#6-why-the-fill-has-one-exact-answer)
7. [Break test, wear jump and halo](#7-break-test-wear-jump-and-halo)
8. [Bucket queue](#8-bucket-queue)
9. [Coarse brick pass](#9-coarse-brick-pass)
10. [Connectivity and the 512-bit dilation](#10-connectivity-and-the-512-bit-dilation)
11. [Classification, debris chunks and throw](#11-classification-debris-chunks-and-throw)
12. [Granular settle](#12-granular-settle)
13. [Collapse](#13-collapse)
14. [Wear fade schedule](#14-wear-fade-schedule)
15. [Determinism and invariants](#15-determinism-and-invariants)
16. [Complexity and worst cases](#16-complexity-and-worst-cases)
17. [Worked examples](#17-worked-examples)
18. [Test plan](#18-test-plan)

## 0. Notation

| Symbol | Meaning | Unit or range |
|---|---|---|
| $o$; $u \to v$ | origin voxel; one step between 26-neighbours | level 0 voxels |
| $\ell$, $\hat d$ | step length and unit direction | $\{1, \sqrt2, \sqrt3\}$ voxels |
| $F$ | tool force | force units |
| $m(v)$, $W(v)$ | material and wear of $v$ | palette id; $0..\tau_m$ |
| $H_m$, $H'_m$ | drain, and drain divided by the tool's strength $P_k$ for the material's tool class $k$ | units per metre |
| $w_m$, $\tau_m$, $h_m$ | halo ($\ge 1/16$ m), toughness, brittleness | m; wear points; $[0,1]$ |
| $S$ | wear stages of every material (`WEAR_STAGES`) | 3 |
| $\lambda_m$, $\eta_m$ | force kept per metre; noise amplitude | $(0,1]$; $[0,1)$ |
| $\xi(v)$ | hash of $v$ and the event seed | $[0,1)$ |
| $\hat g$, $k_\parallel$, $k_\perp$ | grain axis and cost factors along and across | |
| $\hat t$, $b$ | tool direction and bias | $b \ge 0$ |
| $\kappa(v)$ | confinement | $[0.8, 1.2]$ |
| $f(v)$, $\tilde f(v)$ | force label, and after falloff | force units |
| $R$, $T(v)$ | reach radius; break threshold | m; force units |
| $\rho_m$, $\theta_m$, $c_m$ | density, angle of repose, cohesion height | kg/m³, degrees, m |
| $\sigma(v)$ | support label | $[0,1]$ |
| $Q_{10}(x)$ | $\lfloor 1024\,x \rfloor$ as `u32` | |

## 1. Units and fixed point

One force unit drains one metre of DIRT, so a tool's force reads as
"metres of dirt it reaches". At 16 voxels per metre a step of length $\ell$
voxels is $\ell/16$ metres.

All labels are fixed-point `u32` with 10 fractional bits:

$$
f_q = Q_{10}(f) = \lfloor 1024 f \rfloor, \qquad F \le F_{\max} = 16 \;\Rightarrow\; f_q \le 16384 .
$$

Multipliers (decay powers, anisotropy, confinement, bias, noise) are `u32`
with 16 fractional bits, and every product is computed as
$(a \cdot b) \gg 16$ in `u64`, which floors. Flooring keeps every map
non-increasing and non-decreasing where §6 needs it. Per-event tables
(cost per material, stage and direction class; decay per material and
step length; bias per direction) are built once on the worker before the
fill, so the inner loop is table lookups, three multiplies and a compare.

## 2. Step lengths and the 26-neighbourhood

The 26 neighbours split into 6 faces ($\ell = 1$), 12 edges ($\ell=\sqrt2$)
and 8 corners ($\ell = \sqrt3$). In Q16 these are 65536, 92682 and 113512.

A path of such steps has chamfer length

$$
d_c(a,b,c) = \sqrt3\,c + \sqrt2\,(b-c) + (a-b), \qquad a \ge b \ge c \ge 0
$$

for a displacement sorted by component size. Every step's weight equals its
Euclidean length, so $d_c \ge d_E$ by the triangle inequality. The worst
relative overestimate, found by search over all displacements up to 60
voxels, is 12.8 % (direction about $(41,17,13)$). With 6 neighbours the
distance is the L1 norm, which overestimates the body diagonal by
$3/\sqrt3 - 1 = 73\,\%$. That error turns craters in uniform hard material
into octahedra, which is why the fill uses 26 neighbours despite the higher
cost per voxel.

## 3. Entry cost

Entering $v$ from $u$ along $\hat d$ costs

$$
c(u \to v) = \frac{\ell}{16}\; H'_{m(v)}\; a_{m(v)}\big(\hat d, \hat g(v)\big)\; \kappa(v)\; \beta(\hat d)\; \nu(v),
$$

| Factor | Formula | Range and constants |
|---|---|---|
| Grain | $a(\hat d,\hat g) = k_\parallel(\hat d\cdot\hat g)^2 + k_\perp\big(1-(\hat d\cdot\hat g)^2\big)$ | $a \equiv 1$ if isotropic. WOOD $k_\parallel = 0.35$, $k_\perp = 1.6$. |
| Confinement | $\kappa(v) = 1 + \alpha_c\Big(\dfrac{n_{\text{solid}}(v)}{26} - \dfrac12\Big)$ | $\alpha_c = 0.4$, so $[0.8, 1.2]$; a 27-entry table. |
| Tool bias | $\beta(\hat d) = 1 + b\,\dfrac{1 - \hat d\cdot\hat t}{2}$ | $[1, 1+b]$; pickaxe 2, shovel 1 (the tests' `testutil::tools::{blast, bore}` use 0 and 8). |
| Noise | $\nu(v) = 1 + \eta_{m(v)}\big(2\xi(v) - 1\big)$, $\xi = \operatorname{hash}(v,\text{seed})/2^{32}$ | $[1-\eta, 1+\eta]$, positive since $\eta < 1$. |
| Tool class | $H'_m = H_m / P_{k(m)}$ | Default-pack shovel: $P = 1$ on soil, 0.5 otherwise. |

- **Grain ratio.** About 4.6. Fracture data gives 6-10 for wood's
  toughness across versus along the grain; the ratio is tempered so wood
  still dents.
- **Confinement** makes exposed lips break before buried rock. It is the
  voxel echo of tension-only damage in CD-MPM and of compression
  strengthening in peridynamics. $n_{\text{solid}}$ counts the
  26 neighbours whose material conducts (solids and water, not air and
  not foliage, so grass does not toughen the soil under it), by a
  separable $3\times3\times3$ box sum over each brick plus a one-voxel
  border, once per brick the fill touches.
- **Noise on the cost, not the force.** Multiplying the
  transferred force by $1 + \eta(2\xi-1)$ can increase force along a
  path and breaks §6. Jittering the cost gives the same jagged edges (it is
  the jittered per-bond threshold of Levine et al. 2014) and keeps
  $c \ge 0$.
- **Tool class** folds per-class reach scaling into the drain, so a
  shovel reaches half as far into rock.

**Grain: stored, then inferred.** The axis $\hat g(v)$ of a
grained voxel $v$ is the one its structure byte stores (bits 0-3, $1..13$
naming $\hat e_{k-1}$ of the table below) when it has one, else its
brick's inferred axis. Both are a function of $v$ alone, fixed for the
event, so $c(u \to v)$ stays a per-edge cost and §6 holds unchanged; the
coarse pass (§9) and the brute-force reference use the same per-voxel
axis. Debris cells (§13) take the axis of their seed voxel the same way.

**Grain inference.** For each brick with a grained voxel without a
stored axis, take the positions $p_i$ of the grained voxels without a
stored axis (WOOD, BARK, PLANK, ... : every material with `grain`) in its
$3\times3\times3$ brick neighbourhood and form the structure tensor

$$
C = \frac1N \sum_i (p_i - \bar p)(p_i - \bar p)^{\mathsf T}, \qquad \bar p = \frac1N\sum_i p_i .
$$

Its principal eigenvector, from 8 power iterations in `f64` in a fixed
operation order, is the grain. The iteration starts at
$(0.3, 1, 0.2)$ normalised, not $(0,1,0)$: an axis-aligned log has a
diagonal tensor for which $(0,1,0)$ is already an eigenvector. If the top
eigenvalue is under 1.5 times the second, the grain is vertical. It is snapped to the nearest of
13 axes, $(1,0,0)$, $(0,1,0)$, $(0,0,1)$, $(1,\pm1,0)$, $(1,0,\pm1)$,
$(0,1,\pm1)$ and $(1,\pm1,\pm1)$, normalised, by largest
$|\hat g\cdot\hat e_k|$ with ties to the lowest $k$. That makes $a$ a
$13\times26$ table.

### 3a. Seams and fracture cells

Let $k(v) \in \{0,\dots,7\}$
be the piece colour of $v$'s structure byte (0: terrain or mortar).

**Seams.** An edge $u \to v$ with $k(u) \ne 0$, $k(v) \ne 0$ and
$k(u) \ne k(v)$ crosses a seam. Its cost is the weaker material's:

$$
c_{\text{seam}}(u \to v) = \min\big(c(u \to v),\; c'(u \to v)\big),
$$

where $c'$ is §3's formula with $m(u)$ in place of $m(v)$ in $H'$
and $a$ (the per-voxel factors $\kappa$, $\nu$ and the grain axis stay
$v$'s). A dry seam costs the weaker of the two
materials, so equal materials give no weaker seam. The cost is per edge,
at least 1 like every cost, so §6 holds unchanged.

**Fracture cells.** A material with cell edge
$s = \operatorname{clamp}(\operatorname{round}(16\,\texttt{fracture\_cell\_m}), 2, 64)$
voxels has one feature point per grid cell $g \in \mathbb{Z}^3$:

$$
p(g) = s\,g + \big(h \bmod s,\; \lfloor h/2^{11}\rfloor \bmod s,\; \lfloor h/2^{22}\rfloor \bmod s\big),
\qquad h = \operatorname{hash}(g,\ \text{seed}_{\text{fracture}}).
$$

For a global voxel $v$ in grid cell $g_v = \lfloor v/s \rfloor$, take
$F_1 \le F_2$, the two smallest of $\lVert v - p(g_v + n)\rVert^2$
over the 27 neighbours $n \in \{-1,0,1\}^3$ (integers; ties to the
first in $z, y, x$ order). Its cell is the $g$ of $F_1$. It lies on a
**wall** when $F_2 - F_1 \le s$. For two points a distance $L$ apart,
$F_2 - F_1 = 2L\delta$ at a distance $\delta$ from their bisector, so
the wall is $s/L$ voxels thick, about one voxel for neighbouring cells.
A natural voxel ($k(v) = 0$) of the material on a wall has

$$
\nu'(v) = \nu(v)\,w_m, \qquad w_m = \texttt{fracture\_weak} \in (0, 1],
$$

folded into the per-voxel multiplier (Q16, after $\kappa\nu$). Placed
pieces never take it. Measured with 0.3 m cells (5 voxels), about half
of all voxels are on a wall, so $w$ weakens rock overall: an explosive's
crater in stone grows 2.4x at $w = 0.6$, 1.6x at 0.75 and 1.18x at
0.85, the value the packs use. The 27 candidates use
$|p - v| < 3s$, so a jittered point is never missed for $F_1$; $F_2$
can in rare cases lie two cells out, which only moves a wall voxel, the
same on every machine. The fill computes all 512 voxels of a storage
brick once when it pages the brick in (`destruct::fracture::CellCache`).

## 4. Transfer and decay

The origin starts with the full force, $f(o) = F$. Every other voxel takes
the best force any single path brings:

$$
f(v) = \max_{\substack{u \in N_{26}(v)\\ u \text{ propagates}}} g_{u\to v}\big(f(u)\big),
\qquad
g_{u\to v}(f) = \lambda_{m(u)}^{\ell/16}\,\max\big(0,\; f - c(u\to v)\big).
$$

Decay is per metre. Applied per voxel step it is the fractional power
$\lambda^{\ell/16}$, tabulated in Q16 per material and step length.
At 16 voxels per metre, applying a factor like 0.85 per
voxel would keep only $0.85^{16} = 7\,\%$ after one metre, so decay is
parameterised per metre instead. The decay uses the
material being left ($u$), which is where the energy was dissipated.

**Foliage.** A material with `conducts = false` (grass
blades, flowers, leaves) labels and breaks like any other, but its
voxels relax only neighbours that do not conduct either: the edge
$u\to v$ exists iff $\text{conducts}(m(u)) \lor \lnot\text{conducts}(m(v)) \lor u = o$.
A blast clears the foliage around it, but force never re-enters the
ground through a meadow. Removing edges keeps both properties of §6, so
the fill still has one exact answer (the brute-force test applies the
same rule).

## 5. Distance falloff

Force fades linearly with straight-line distance from the origin, once, at
the test:

$$
\tilde f(v) = f(v)\, s(v), \qquad s(v) = \max\Big(0,\; 1 - \frac{\lVert v - o\rVert}{16\,R}\Big), \qquad R = \min(1.5\,F,\; 8\text{ m}).
$$

$\lVert v-o\rVert$ uses an integer square root of the squared voxel
distance, so it is exact and portable. Scaling by $1 - d/D$ with
path length $d$ at every voxel would multiply the factors along a path. With
$n$ voxels per metre, along a straight path to distance $r$:

$$
\prod_{i=1}^{nr}\Big(1 - \frac{i}{nR}\Big) \approx \exp\Big(-\frac{n r^2}{2R}\Big),
$$

which depends on the resolution. At $n = 16$, $R = 1.5$ m and $r = R/2$ it
is 0.018, against 0.5 applied once. Straight-line distance also stops the
crater from inheriting the grid metric's shape.

## 6. Why the fill has one exact answer

Each step map $g_{u\to v}$ has two properties:

1. It is non-decreasing in $f$: more force in never means less force out.
2. It never increases force, $g(f) \le f$, because $\lambda \le 1$ and
   $c \ge 0$.

Whether a voxel propagates (§7) depends on $\tilde f(u) = f(u)\,s(u)$ and
is monotone too. These are Knuth's conditions (1977) for the label-setting form of
Dijkstra's algorithm to solve a "best path" problem with non-additive
costs. Popping the voxel with the largest label is final: any other path to
it must leave the queue through a voxel whose label is no larger, and labels
never grow along a path. So the labels are the unique greatest solution of
the equations in §4. Any algorithm that reaches that fixed point gives the
same labels, including a brute-force relaxation that sweeps every voxel
until nothing changes. That is what the reference test in §18 uses.

Fixed point preserves this, because floor is non-decreasing and
$\lfloor x \rfloor \le x$. The seam edges and fracture walls of §3a
change costs, never the form of $g$, so they keep both properties (the
reference test runs worlds with pieces and fracture too). Putting noise on force would violate property
2, making the result depend on queue tie-breaking.

## 7. Break test, wear jump and halo

The threshold is the force needed to carry on through $w$ more metres:

$$
T_0(v) = H'_{m(v)}\, w_{m(v)}, \qquad T(v) = \max\Big(1,\ \Big\lfloor T_0 \,\frac{\tau_m - W(v)}{\tau_m} \Big\rfloor\Big),
$$

so a worn voxel breaks at the share of the threshold its toughness has
left ($W$ capped at $\tau_m - 1$).

At pop, each voxel is decided once:

- **Break** if $\tilde f \ge T$: it becomes air and propagates.
- **Wear** if $0 < \tilde f < T$ and $\tau_m \ge S$ (a material under three
  holds no stage and is left alone). After the Rankine rule of CD-MPM
  (Wolper et al. 2019), which grows damage with the stress overshoot, a
  near miss jumps the wear to the top of a later stage. With $s$ the
  stage $W$ shows now:

  $$
  s' = s + 1 + \Big\lfloor h_m\, S\, \frac{\tilde f}{T} \Big\rfloor, \qquad
  W' = \Big\lfloor \frac{s'\,\tau_m}{S} \Big\rfloor,
  $$

  and the voxel breaks (without propagating as a break) if $s' > S$ or
  $W' \ge \tau_m$. Brittle materials ($h \to 1$) skip stages; tough ones
  take one per hit. The voxel keeps its material.
- **Nothing** otherwise.

A voxel **propagates** if it broke at the threshold; or if $w_m > 1/16$ and
$\tilde f > 0$ (the brittle halo); or if it transmits without breaking
(water) and $\tilde f > 0$.

**Halo width.** In uniform material, ignoring decay and falloff, force
falls by $H'$ per metre, so it drops from $T$ to zero over
$T/H' = w$ metres: the cracked band is $w$ thick. Soft materials ($w$ =
one voxel) do not propagate from worn voxels, so their wear ring is
one voxel deep.

**Water:** $H' = 0.3$ per metre, $\lambda = 0.7$ per metre, no
stages. Its voxels label and propagate but are never written.

### 7a. Hits tools: wear

See [destruction.md "Hits to break"](destruction.md#hits-to-break).
A tool with power $p > 0$ changes three things.

**Cost.** For a breakable material, $H'_m = 1/P_{k(m)}$ (dirt's drain,
whatever the material), the halo is one voxel,
$w_m = 1/16$ m, so $T(v) = 1/(16 P_{k(m)})$, there is no decay
($\lambda_m = 1$) and the noise amplitude is one constant,
$\eta_m = 0.3$ (`HITS_NOISE`). The fill is §4-§6 unchanged: the swing
breaks the same voxels in every material for a given strength (a
material's own decay and noise made a stone crater 45% larger than a
dirt one; `tests_wear.rs`
`a_swing_breaks_the_same_voxels_in_dirt_as_in_stone`). The coarse pass (§9) never runs.

**Wear.** Let $W(v)$ be the voxel's wear before the hit and
$h_k = \max(1, \operatorname{round}(p P_k))$ the wear of a full hit
on class $k$. At pop,

$$
a(v) = \begin{cases} h_{k} & \tilde f \ge T \\ \lfloor h_{k}\, \tilde f / T \rfloor & 0 < \tilde f < T \end{cases}
\qquad W'(v) = W(v) + a(v),
$$

and $v$ breaks iff $W' \ge \tau_m$ (the material's toughness), else it
holds $W'$ and shows stage $s = \min(S, \lceil W' S / \tau_m \rceil)$.
A voxel with $\tilde f \ge T$ propagates whether or not it broke, a
halo voxel never: so every hit covers the same set $\{\tilde f \ge T\}$
on unchanged ground, and $n$ hits break it when $n h \ge \tau$, i.e.
after $\lceil \tau / h \rceil$ hits. Two powers $p_1, p_2$ that divide
$\tau$ break the same set after $\tau/p_1$ and $\tau/p_2$ hits: the halo
never reaches $\tau$, since $n\lfloor h r\rfloor < n h = \tau$ for
$r < 1$.

**Fade.** A worn voxel last hit (or faded) at step $t$ fades at
$t + f + (\xi \bmod (2j + 1)) - j$ with $f$ the hit's fade steps,
$j = \lfloor f/10 \rfloor$ and $\xi$ a hash of the voxel and $t$
(`wear::fade_due`). It drops to the top of the stage below,

$$
W'' = \min\Big(W - 1,\; \Big\lfloor \frac{(s - 1)\,\tau_m}{S} \Big\rfloor\Big)
\quad (s \ge 2), \qquad W'' = 0 \quad (s \le 1),
$$

so every voxel fades in at most $S = 3$ steps.

## 8. Bucket queue

Labels are integers in $[0, Q_{10}(F)]$, at most 16384 values, so the queue
is an array of buckets indexed by the exact label (Dial's algorithm) with a
two-level bitmap of non-empty buckets (256 words under 4 summary words).

```
push(v, f):            // f <= top, by section 6
    if f <= best[v]: return
    best[v] = f; bucket[f].push(v); set bit f
pop():
    while bucket[top] is empty:
        top = highest set bit at or below top   // leading_zeros on the bitmap
        if none: return None
    v = bucket[top].pop()
    if done[v] or best[v] != top: retry         // lazy deletion
    done[v] = true; return (v, top)
```

Because $g(f) \le f$, `top` only moves down, so scanning costs $O(F_q/64)$
words per event. Push and pop are $O(1)$; a voxel is pushed at most once
per propagating neighbour. Order within a bucket changes no label (§6). The
buckets are `Vec<u32>` kept in the worker and reused, so a stream of events
allocates nothing.

## 9. Coarse brick pass

The coarse pass is a monotone max-path dynamic programme over voxels,
not a bound on brick nodes (see the end of this section).

**Monotone lower bound.** In each of the 8 octants around the origin,
with signs $\sigma\in\{\pm1\}^3$ and a voxel $w = o + \sigma\odot(i,j,k)$,
let its predecessors be the up to seven voxels one step closer to the
origin on every axis that moves:

$$
P(w) = \{\, w - \sigma\odot(a,b,c) : (a,b,c)\in\{0,1\}^3\setminus\{0\},\ a\le[i>0],\ b\le[j>0],\ c\le[k>0] \,\}.
$$

The DP label is

$$
L(o) = F,\qquad L(w) = \max_{u\in P(w),\ u\text{ propagates under }L(u)} g_{u\to w}\big(L(u)\big),
$$

with the same $g$, costs, falloff and propagation rule as the fine fill.
$L$ is the best label over *monotone* paths, a subset of all paths, so
$L(w)\le f(w)$ by induction (§6: $g$ is non-decreasing and the
propagation test monotone). Voxels on an axis plane belong to several
octants and get the same label in each (their predecessors lie in the
plane). In solid material the best path is close to straight, so the
bound is tight.

The octant loops run $i$, then $j$, then $k$ outward and stop early: a
row stops once its label is zero past the extents of the three
neighbouring rows it could inherit from, a plane once its rows are zero
past the previous plane's extent, an octant once a whole plane is zero.
Cost per visited voxel: up to seven table-driven transfers, no queue.

**Interior bricks.** A uniform brick of a breakable material is
interior when every one of its 512 voxels breaks under $L$. Interior
voxels are final: broken, never popped. Their voxels that touch a
non-interior brick relax their neighbours with their $L$ labels, the
origin is pushed with $F$ unless it is interior itself, and the fine
fill runs over everything else. Every label is then a path label, so

$$
\text{Broken}_{\text{coarse+fine}} \subseteq \text{Broken}_{\text{exact}} .
$$

The coarse-inclusion test (§18) requires the pass to keep at least 95 %
of the exact broken voxels on uniform-heavy random worlds.

The octant pass reads the fill pages' multipliers (fracture walls
included) but charges every edge its own voxel's cost, never the cheaper
seam cost of §3a: seams only lower costs, so its labels stay lower
bounds and the inclusion holds.

**When it runs.** For reach $R > 4$ m (force above 2.67,
`COARSE_MIN_REACH_M`) and a force tool; below that reach the plain fill is
faster, and a hits tool breaks no whole brick.

**Why not brick nodes.** Bounding a uniform brick by
$f^-(B) = (\lambda^-)^{L_0/16} f(u) - c^+_m L_0$ with the worst-case
cost $c^+_m = \frac{H'_m}{16}\,a^{\max}\kappa^{\max}(1+b)(1+\eta)$ and
chaining it across face-adjacent bricks loses too much. In dirt
($\eta = 0.15$, $\kappa^{\max} = 1.2$) one hop of up to 20 voxels loses
about 0.2 force units against the exact labels, the losses add up hop by
hop, and a 5 % loss of crater volume allows about 0.07. It also never makes
a brick interior in stone (one hop costs more than $F = 4$). The voxel
programme has none of these losses.

## 10. Connectivity and the 512-bit dilation

Implemented in `destruct::connect` and `destruct::mask`. Let $X$ be
the set of voxels the event removed. Seeds are the supporting voxels
face-adjacent to $X$ (supporting: solid and transmitting; liquids,
foliage and air hold nothing). From each unlabelled seed a search over
**6-connected** supporting voxels grows a component $C$. Face contact
carries load; voxels touching only along an edge or at a corner separate.
That is the conservative choice for "does this fall".

$C$ is **anchored** as soon as any of these holds:

$$
\exists v\in C:\; v \text{ in a missing slot (unloaded chunk)},
\qquad \exists v\in C:\; v \text{ on the search box's faces},
\qquad \operatorname{span}_{\text{axis}}(C) \ge 64,
\qquad |C| > V_{\max} = 64^3/4,
$$

or $C$ reaches a voxel an earlier search marked anchored. The **search
box** is the region the event copies: the fill's box and the reach plus
$4$ m (`SEARCH_MARGIN_VOX` $= 64$) around $o$. Bricks of the outer part may
lie in unloaded chunks; they become *missing* slots that read as air and
anchor whatever touches them (an event is refused only when the fill's own
box is unloaded). Each test is a property of the whole component, so
whether $C$ is anchored does not depend on the search order, and stopping
early is safe; the voxels seen by an anchored search are remembered, so
later seeds of the same component stop at once.

A search that runs out of voxels found a **floating** component. A search
anchored by the box, the span, the size or a missing slot while
$C \subseteq G$, the tree wood (supporting voxels of colour 0 whose
material is flagged `tree` or whose structure byte has grain
$1 \le g \le 13$), is **unresolved**:
its seed goes to `DestroyPlan::tall`, and `World::fell_tall` repeats the
search over the world with the plan's writes, brick by brick with the
same masks, anchoring $C$ when

$$
C \not\subseteq G,\qquad C \text{ meets an unloaded chunk},\qquad
\operatorname{span}_{\text{axis}}(C) \ge 256,\qquad |C| > 2^{18};
$$

otherwise $C$ is one debris piece. Worlds without stored grain have
$G = \emptyset$, nothing is unresolved, and every plan is as before (the
golden plan hash holds). After the
granular settle (§12), the voxels the settle emptied seed a second search,
so a stone that rested against a sand column that slumped away falls too.

**Bricks as nodes.** A uniform supporting brick is one node whose six faces
are full. A mixed brick floods through its occupancy bits. Words are
$W[z]$, `u64`, bit $y\cdot8 + x$:

$$
\begin{aligned}
D_x(W) &= \big((W \ll 1)\ \&\ \texttt{0xFEFE\_FEFE\_FEFE\_FEFE}\big)\ |\ \big((W \gg 1)\ \&\ \texttt{0x7F7F\_7F7F\_7F7F\_7F7F}\big)\\
D_y(W) &= (W \ll 8)\ |\ (W \gg 8)\\
L_{k+1}[z] &= \Big(L_k[z]\ |\ D_x(L_k[z])\ |\ D_y(L_k[z])\ |\ L_k[z-1]\ |\ L_k[z+1]\Big)\ \&\ S[z]
\end{aligned}
$$

where $S$ is the brick's supporting-solid mask and out-of-range $z$ words
are 0. The x masks drop bits that wrapped between rows; y shifts fall off
the word ends on their own. Iterate until $L_{k+1} = L_k$. The number of
iterations is the longest shortest path inside the brick: at most 21 for
convex shapes (the Manhattan diameter) and at most 511 for a pathological
serpentine. Each iteration is about 80 word operations for 512 voxels.
Across bricks, a face is a 64-bit plane extracted from the 8 words, for
example $x = 0$ is `W[z] & 0x0101_0101_0101_0101` gathered per $z$, and is
handed to the neighbour brick as its seed. The search's cost counts
$\lvert\text{visited}\rvert/64$ units against the event's in-place budget.

## 11. Classification, debris chunks and throw

**Classification** (`destruct::debris::classify`) of the pieces
an event cut loose (floating components, §10, and detached cells, §13),
largest first (ties by the voxel key of the seed that found them), with
$n_{\text{orphan}} = 16$ voxels:

| Condition | Result |
|---|---|
| $\lvert C\rvert < n_{\text{orphan}}$ | removed; its granular voxels join the settle's deposits, the rest are remnants (§11.1) |
| more than half its voxels `Granular` | removed and re-deposited by §12 |
| more than half its voxels `Vanish` (foliage, bark) | removed; remnants |
| fewer than $k_{\text{obj}} = 1024$ objects made and the command carries debris serials | `World::object_from_voxels` |
| otherwise | removed (granular voxels deposited, the rest remnants) |

A command without serials (`DestroyCommand::serial = None`) makes no
objects. The authority reserves $k_{\text{obj}}$ consecutive serials per
event (`World::allocate_object_serials`); piece $i$ of the plan gets
`serial + i`. Objects are made from the voxels' materials as they are (debris is
fresh rubble and an object's voxels carry no wear).
They are made in plan order; a piece the world has no room for (its
`MAX_OBJECTS` live objects, or a full pool) is refused and its voxels
join the event's remnants, so past the world's cap the plan's last
pieces fall as remnants. The plan itself does not depend on the
world's object count, so a replay recomputes the same plan and refuses
the same pieces.

**Mass**, with $16^3 = 4096$ voxels per cubic metre:
$M = \sum_{v\in C}\rho_{m(v)}/4096$, centre of mass
$\mathbf c = \sum_v \rho_{m(v)}(v + \tfrac12) / \sum_v \rho_{m(v)}$ voxels.
Inertia is in [objects-physics-math.md](objects-physics-math.md).

**Broken as particles or chunks.** The command's `ToolParams::broken`
decides what the broken set $X = \bigcup_m X_m$ becomes; the writes are
the same either way (the chunks are cut from voxels already broken), and
so are the pieces cut loose and their classification above.

- `Particles` (the default, every digging tool): no chunk is made.
  $X$ is removed, and the plan keeps the sample
  $S = \{x_{(1)}, x_{(1+k)}, x_{(1+2k)}, \dots\}$ of $X$ sorted by
  $(z, y, x)$, with $k = \lceil \lvert X\rvert / 512 \rceil$
  (`DestroyPlan::chips`, `MAX_PLAN_CHIPS`), each with its base material:
  a pure function of the job, presentation only. The particle store
  throws $c = \min(48, \lvert S\rvert)$ of them, the $\lfloor i \lvert S\rvert / c \rfloor$-th
  for $i < c$ (`[chips] per_event`), at
  $\hat{\mathbf u} = \operatorname{normalize}\big((1-\sigma)(-\hat{\mathbf d}) +
  \sigma\,\hat{\mathbf r} + 0.35\,\hat{\mathbf y}\big)$ with the tool's
  direction $\hat{\mathbf d}$, a hashed unit $\hat{\mathbf r}$ and the
  spread $\sigma = 0.6$, at speed $2.5 \times (0.6 + 0.8u)$ m/s,
  $u \in [0, 1)$ hashed.
- `Chunks` (a blast): part of each brittle material's $X_m$ becomes
  chunks as follows.

**Chunk sizes.** For a material with chunk fraction $\varphi > 0$ and
broken set $X_m$, sizes follow Rosin-Rammler (Weibull), the standard size
law for crushed rock:

$$
\Pr(x' \le x) = 1 - \exp\Big(\ln(0.2)\big(\tfrac{x}{P_{80}}\big)^{n}\Big),
\qquad x = P_{80}\Big(\frac{\ln(1-u)}{\ln 0.2}\Big)^{1/n},\quad u = \xi(m, i).
$$

$x$ is the edge of an equal-volume cube, so a draw has $(16x)^3$ voxels,
rounded and clamped to $[1, V_{\max}]$. Draws $i = 0, 1, \dots$ (at most
64) continue until their total reaches $\varphi\,\lvert X_m\rvert$; the
draws of at least the floor ($n_{\text{orphan}}$ = 16 voxels, 8 for `Shatter`) are kept, largest
first, as many as the event's object budget has left. `ln` and `pow` are
fixed-order series (`destruct::fixed`), so the sizes are the same on every
machine. With $x_0 = P_{80}/(-\ln 0.2)^{1/n}$ the mean is
$\bar n = 4096\, x_0^3\, \Gamma(1 + 3/n)$. Values of the default pack
(`crates/lithium-content/pack/materials.toml`):

| Material | $P_{80}$ | $n$ | $\varphi$ | $\bar n$ (voxels) | Median (voxels) |
|---|---|---|---|---|---|
| STONE | 0.35 m | 1.2 | 0.25 | 178 | 21 |
| WOOD, PLANK | 0.30 m | 0.8 | 0.30 | 308 | 5 |
| GLOW (`Shatter`) | 0.12 m | 2.0 | 0.50 | 4.6 | 2 |

Most draws fall below the floor (two thirds for stone) and vanish as dust.
Crystal uses the 8-voxel shard floor: at 64 no shard would ever show.

**Cells.** $X_m$ excludes the crater's *skin* (broken voxels face-adjacent
to a supporting voxel that stays): a chunk starts clear of the walls, or
contact friction stops it where it is. It is sampled down to
$10^5$ voxels by a fixed stride. Seeds $q_k$ for stone and wood are the
voxels at or beyond the median distance from $o$ with the smallest hashes;
for crystal they sit on shells $r_i = r_0\,1.6^{\,i \bmod 3}$ around $o$
($r_0$ half the median distance) in hashed unit directions (integer-hash
rejection sampling, no trigonometry). Each voxel goes to

$$
\operatorname{frag}(v) = \arg\min_k\, \mu(v - q_k) \quad (\text{ties to the lowest } k),
\qquad
\mu(d) = \begin{cases}
\lvert d\rvert^2 & \text{stone (isotropic)}\\
16\,\lvert d\rvert^2\lvert g\rvert^2 - 15\,(d\cdot g)^2 & \text{wood: } 16\lvert g\rvert^2\,\lVert A d\rVert^2,\ A = I - \tfrac34\hat g\hat g^{\mathsf T}\\
\lfloor 256\,\lVert d\rVert^2 \rfloor & \text{crystal}
\end{cases}
$$

with $g$ the integer grain axis of the seed voxel (§3, one of 13 axes:
stored, else its brick's inferred axis):
distance along the grain counts a quarter ($\alpha = 1/4$), so wood cells
are splinters. Each cell keeps its $n_k$ voxels nearest the seed, within
$\pm 31$ voxels of it (an object grid). Stone ranks its cell by a
Chebyshev distance with hashed axis scales in $[0.75, 1.25)$ instead of
$\mu$, so rubble is blocky and of varied shape. Cells under the
floor vanish. Cost $O(\lvert X_m\rvert k)$.

**Throw.** Each object of an event with throw $\gamma > 0$ (explosives,
$\gamma = 1$; digging tools 0, so the pieces they cut loose start at rest) gets

$$
\mathbf v_0 = \min\Big(\frac{\gamma F J_u}{M},\; v_{\max}\Big)\,
\frac{\mathbf w}{\lVert\mathbf w\rVert},\qquad
\mathbf w = \big(0.5\,\hat c_x,\ \max(\hat c_y, 0) + 1,\ 0.5\,\hat c_z\big),\qquad
\hat c = \frac{\bar v - o}{\lVert \bar v - o\rVert},
$$

$J_u = 200$ N·s, $v_{\max} = 20$ m/s, $\bar v$ the mean voxel of the piece:
an ejecta cone 63° to 90° above the horizon (thrown straight
away from the charge, chunks in a crater would fly into its walls and
stop). Spin is hashed per axis up to 2 rad/s. Velocities are stored in
1/4096 m/s. Floating pieces of an explosive event are thrown too. Example:
a 178-voxel stone chunk weighs 113 kg and an explosive ($F = 4$) gives it
7.1 m/s.

### 11.1 Remnants, their particles and the burn-out settle

**Remnants** $R$ of a plan: the non-granular
voxels of removed pieces (the table above), the components the second
connectivity search drops, and the foliage `clear_hanging_foliage`
removes: hanging foliage whose material does not detach by reach;
foliage that does is left in place for the foliage checks,
which drop it as leaves, the same for a destroy and a settle. Foliage is *hanging* (`tree` flag: leaves) or *standing*
(blades, flowers, saplings). A hanging foliage region next to the event's
air is held if any of its voxels touches a supporting voxel, a missing
slot or the box edge; a standing voxel only if the voxel directly below
it supports (or is held standing foliage below it). $R$ is sorted
by $(z, y, x)$, each voxel once, and thinned to
$\lvert R\rvert \le 4096$ (`MAX_PLAN_REMNANTS`) by the stride
$\lceil \lvert R\rvert / 4096 \rceil$.

**Particles** (`lithium_sim::particles`, presentation, `f32`; positions
in voxels, $g = 9.81 \cdot 16$ voxels/s²). A batch of origin $o$, force
$F$ (force units) and throw $\gamma$ drops at most
$n_{\text{event}} = 1024$ voxels (stride
$\lceil \lvert R\rvert / n_{\text{event}} \rceil$). A voxel at $p$ with
hash draws $u_i \in [0, 1)$ and $\hat j$ a random unit vector:

$$
s = \min(3\,\gamma F,\ 9)\ \text{m/s}, \qquad
\hat d = \operatorname{norm}\big(0.5\,\hat u_x + 0.3\,\hat j_x,\ \max(\hat u_y, 0) + 1,\ 0.5\,\hat u_z + 0.3\,\hat j_z\big),
\qquad \hat u = \operatorname{norm}(p - o),
$$

$v_0 = 16\, s\, (0.5 + u_0)\, \hat d$ when $s > 0$, else a horizontal
drift of at most 0.2 m/s; spin $\omega = \hat k\, 8\, u_1$ rad/s (30 %
without a throw). Each frame of $\Delta t$: $v_y \mathrel{-}= g\,\Delta t$,
$q \leftarrow \exp(\omega \Delta t)\, q$, and the move $v\,\Delta t$ in
$n = \min(\lceil \lVert v\Delta t\rVert_\infty \rceil, 16)$ substeps,
axis by axis; entering a non-air voxel on axis $a$ reflects
$v_a \leftarrow -0.3\, v_a$ (a liquid voxel ends it). After a floor
contact $v_{xz} \mathrel{\times}= 0.6$, and at $\lVert v\rVert < 2$
voxels/s it lands: a material $m$ with a deposit $d(m)$ (by base
material, the pack's table) adds $(\lfloor p \rfloor, d(m))$ to the
frame's deposit and ends; any other lies flat ($q \leftarrow$ its yaw)
for 3 s. Life 12 s. At most $N_{\max} = 4096$ live particles: the frame's
new ones append and the oldest are dropped.

**Leaves.** With wind $w$ at the camera, $\lVert w\rVert \ge 1$ m/s, the
frame probes $P = 20\,000\, \min(\lVert w\rVert / 6, 3)\, \Delta t$
voxels uniformly in the box $\pm 20$ m around the camera, $-4$ to
$+24$ m in height; a probe that finds hanging foliage over air sheds a
plate of edge 2.5 to 4 voxels and a quarter of that thick. A leaf
relaxes towards $v^* = 16\,(0.6\, w_x,\ -0.7,\ 0.6\, w_z)$ voxels/s,
$v \leftarrow v + (v^* - v)(1 - e^{-3\Delta t})$, with the wind sampled
at the leaf (gusts and emitters included), turns at up to 6 rad/s and
lies 4 s after landing; at most 400.

**Drawing** (`crates/lithium-render/shaders/spray.wgsl`). A cube or plate covers the pixels of
its bounding sphere's projection (at most 48 px, else it is skipped);
per pixel the camera ray, turned into the particle's frame by $q^{-1}$,
meets the box $[-h, h]$ by the slab test at
$t_n = \max_a \min(t_{0,a}, t_{1,a})$ with the face normal
$-\operatorname{sign}(d_a)\,e_a$ of the axis that attains it. Each point
stores a sunlit colour $c_s = \rho\, E_\odot V$ ($V$ one shadow ray from
its centre) and a sky-lit one $c_a = \rho\,(L_{\text{sky}}(\hat y) + 0.25\,E_\odot \max(\ell_y, 0))$;
the pixel keeps $\max(n \cdot \ell, 0)$ and $0.35 + 0.65\,(n_y + 1)/2$ in
8 bits each and shows $c_s \cdot$ the first $+ c_a \cdot$ the second.
The resolve pass matches the pixel's nearest depth within $10^{-5}$
relative (the two pipelines may round the hit differently).

**Deposit** (`CommandKind::Deposit`, integer, the authority's): voxels in
ascending $(y, z, x)$ order; voxel $v$ with material $m$ is written when
it lies in a loaded chunk, is air, and the voxel below supports (one
written before it in this order counts), else skipped.

**Burn-out settle** (`CommandKind::Settle`). A burn-out at tick $t$ of
fuel $f$ with $\text{settles}(f) = \text{supports}(f) \lor (\text{tree}(f) \land \lnot\text{foliage}(f))$,
or tree foliage with a face neighbour that is not air, foliage or burning,
adds its voxel to the tick's seed set $S_t$ (sorted, deduplicated, at
most 4096). $S_t$ is split into groups in seed order, each seed joining
the first group whose brick box stays within 16 bricks per axis with it
(a group reaching an unloaded chunk splits per level 0 chunk). Per group,
in order, with $B$ the bounding box of its seeds' bricks: the region $B \pm 8$ bricks is copied
(its inner $B$ must be loaded), the search of §10 runs from the seeds and
their six neighbours, floating components are classified as above
(objects at rest, serials from the world's counter), the seeds join the
event's air, and the foliage pass above runs. `ember` and `ember_dying`
support. The groups are planned at once on the pool against the world
before any writes (from two groups); a group whose $B \pm 8$ holds a
brick an earlier group changed is planned again in its turn, so every
plan reads what the serial order would.

### 11.2 Splitting into pieces

Implemented in `destruct::split`. Every
floating component (§10) and detached cell (§13), and every component
of the burn-out settle, is split before classification. With
$P = [\exists v \in C: k(v) \ne 0]$ (the component holds a piece) and
$s_m$ the fracture cell edge of material $m$ (0: none):

1. If $P$ is false and no natural voxel of $C$ has $s_{m(v)} > 0$, $C$
   is returned whole (held by a golden hash test).
2. If $P$, every voxel of a `mortar` material leaves $C$ as a remnant
   (§11.1; the deposit table lands it as gravel).
3. The rest gets a key $\kappa(v) = (k(v), 0)$ for a piece voxel,
   $(0, s, \text{cell}(v))$ for a natural voxel of a fracture material,
   $(0, 0)$ otherwise, and splits into 6-connected regions of equal key,
   in the order of their smallest $(z, y, x)$ voxel. Each region is a
   piece with key its smallest voxel id.

Mortared pieces never touch (mortar is colour 0) and touching dry pieces
never share a colour (the placer's rule), so a region is one piece.
Classification (§11) then ranks the pieces as before. The mortar test is
a material flag rather than "granular and colour 0", so natural granular
material stuck to a wall still deposits through §12.

**Fracture chunks.** For a material with $s > 0$, the brittle chunks of
§11 are not grown around seeds: the broken voxels (skin removed) are
keyed by cell, split into 6-connected parts, parts under
$n_{\text{orphan}}$ dropped, and the rest taken in order of
$\operatorname{hash}(\text{seed}, \text{first voxel})$ until they cover
the chunk fraction of the broken volume or the object budget runs out.
So rubble faces are cell walls. Cells are looked up storage brick by
storage brick, so each brick's cell cache is built once.

**Bytes.** A destroy write that turns a voxel into another solid
material, $\operatorname{base}(m_{\text{old}}) \ne \operatorname{base}(m_{\text{new}})$,
both non-air, clears its structure byte (landed granular material is
natural); air clears it anyway.

**Prepared objects.** The job packs each debris piece into an object
grid with its structure pages (read from the region copy, whose pages
the plan's region check covers) and measures it with the same `measure`
as the world, from the job's density table; the apply only inserts it.

## 12. Granular settle

Implemented in `destruct::granular`. The settle runs inside the event's
plan (one command, one undo step, an exact replay), not one sweep per
tick.

**Input.** The event's air $X$ (with $X_s \subseteq X$ the voxels that held
a supporting material; cleared foliage is in $X$ but not in $X_s$) and the
deposits $D$: the voxels (base materials) of granular-majority pieces and
the granular voxels of deleted pieces.

**Box.** With $[\ell, h]$ the bounds of $X_s \cup D$, the settle copies
the columns $\ell_{xz} - M \dots h_{xz} + M$ with

$$
M = \min\big(\lfloor 7(h_y - \ell_y + 1)/4 \rfloor + J,\ 96\big)
$$

(as far as a 30° slope, the shallowest repose angle, reaches from the
event's deepest point, at most 6 m), from $\ell_y - 64$ (a dropped voxel
looks 4 m down for a floor) to $h_y + J$, raised over the top of every
granular run that reaches that ceiling (so a sand tower dug out at its
base comes down whole), all clipped to the event's region.

**Drop.** In each column, bottom up: a voxel is *loose* if it is a deposit,
or if it is granular or foliage and the voxel under it is event air or
loose. Loose voxels fall, in order, onto the first voxel below that
supports and is not loose; foliage on them goes; a loose voxel with no
floor in the box vanishes. Columns without event air or deposits are
skipped (nothing in them can be loose).

**Relax.** Let $h(x)$ be one above the top supporting voxel of column $x$
(capped columns, whose top reaches the box's ceiling, neither give nor
take). For each of the 8 horizontal directions $\hat e$ ($|\hat e| \in
\{1,\sqrt2\}$, fixed order) and baseline $j = 1..J$, $J = 8$, the allowed
rise for top material $m$ is

$$
A_j(\hat e) = \max\Big(1,\; \big\lfloor j\,|\hat e|\,\tan\theta_m \big\rfloor + C_m\Big), \qquad C_m = \lfloor 16\,c_m \rfloor ,
$$

with $\tan$ from a fixed-order series. A column whose top voxel is
granular **violates** if $h(x) - h(x + j\hat e) > A_j(\hat e)$ for some
target; its top voxel moves onto the target with the largest excess (ties:
direction order, then the nearest $j$), foliage standing on it goes. One
sweep visits the unstable columns in $(z, x)$ order and moves each at most
once; sweeps repeat until no column moves.

**Who is unstable.** At the start, the columns the event touched (holding
a voxel of $X_s$, a deposit, or changed by the drop) and the columns within
$J$ of them (a square). A move lowers its source $x$ and raises its target
$x'$; only $x$, $x'$ and the columns on $x$'s 8 rays within $J$ can have
become steeper than allowed (a column's test looks only along its rays,
and a raised target only shrinks the drops towards it), so exactly those
are marked. A steep slope elsewhere in the box moves only if a slump
reaches it (only displaced voxels move). Sweeps scan only the
span of column indices that holds marks.

With integer heights and a single-step rule, slopes below 45° cannot
exist: a difference of 1 is either allowed (45°) or makes two columns swap
forever. Over a baseline of $j$ columns the allowed rise is
$\lfloor j\tan\theta \rfloor$, so the mean slope approaches $\theta$ within
$\arctan(1/(j|\hat e|))$. Cohesion lets a face stand $C$ voxels: 8 for
dirt (0.5 m), 12 for turf (0.8 m), 4 for snow (0.3 m), 0 for sand,
gravel and mortar. Repose angles of the default pack: sand 34°, stone rubble 37°,
gravel and snow 38°, dirt and mortar 40°, turf 45°.

**Termination.** With $\Phi = \sum_x h(x)^2$, a move from height $h$ onto
$h'$ has $h - h' > A \ge 1$, so

$$
\Delta\Phi = (h-1)^2 + (h'+1)^2 - h^2 - h'^2 = 2(h' - h + 1) \le -2 ,
$$

and the relaxation stops within $\Phi_0/2$ moves with the voxel count
unchanged. A deterministic cap of 250 000 moves per event
(`MAX_SETTLE_MOVES`) bounds the worst case; a capped settle is still the
same on every machine (the report says so).

## 13. Collapse

Natural terrain overhangs are not checked for support at run time. What
falls is what connectivity cuts loose (§10), a felled tree (§10, tree
wood), and placed pieces past their load limit (§13.2).

### 13.1 Generated collapsed caverns (`lithium-gen`)

Implemented in `terrain::collapse`. At most one
site per $64 \times 64$ m cell $(c_x, c_z)$: with $h_0 =$
`hash2(seed ^ 0xE9B5_DBA5, c_x, c_z)`, the cell has a site if

$$
h_0 < \min\Big(\Big\lfloor \frac{n_{\text{km}^2}\cdot 64^2 \cdot 2^{32}}{10^6} \Big\rfloor,\ 2^{32} - 1\Big),
$$

so $n_{\text{km}^2}$ (`per_km2`, default 40) sites per square kilometre
where they are allowed, saturating at 244. Hashes chained from $h_0$ give
the centre $\mathbf p$ (uniform in the middle 60 % of the cell), the
radius $r$ and depth $d$ (uniform in `radius_min_cm..radius_max_cm` =
3-9 m and `depth_min_cm..depth_max_cm` = 5-12 m; a `shaft_permille`
share of the sites are shafts and draw them from the `shaft_*` ranges
instead), the cone apex
$\mathbf a = \mathbf p + r/4\,(\text{uniform in } [-1,1]^2)$ and two wall
harmonics (axes $\hat u_2, \hat u_3$ in hashed directions, amplitudes
$a_2, a_3$ uniform in $\pm 0.2$). A site is dropped unless the cave region
field is positive at $\mathbf p$ (collapsed *caverns*), the height range
$h_{\max} - h_{\min}$ over $\mathbf p$ and the four points $\mathbf p \pm r
\hat x, \pm r\hat z$ is under $0.6 r$ (not on cliffs), $h_{\min} \ge 2$ m
(no pits in beaches) and the floor stays 2 m above the cave band's bottom.
The floor is $y_f = h_{\min} - d$.

A column at horizontal point $\mathbf q$ with natural surface $h$, distance
$\rho = \lVert \mathbf q - \mathbf p\rVert$ and direction $\hat e$, has the
wall radius

$$
r_w = r\big(1 + a_2(2(\hat e\cdot\hat u_2)^2 - 1) + a_3(4(\hat e\cdot\hat u_3)^3 - 3\,\hat e\cdot\hat u_3)\big)
      + 0.6\,(2V_{0.9}(\mathbf q) - 1) + 0.15\,(2V_5(\mathbf q) - 1),
$$

($\cos 2\phi$ and $\cos 3\phi$ written as polynomials of the dot product, so
no trigonometry per column; $V_f$ value noise at frequency $f$ per metre),
and its surface becomes

$$
h' = \begin{cases}
\min\big(h,\ y_f + \max(0.5,\ c - s\,\lVert \mathbf q - \mathbf a\rVert)\big) & \rho < r_w \quad\text{(rubble, gravel surface, no grass)}\\
h - \delta\,(1 - (\rho - r_w)/(0.3 r))^2 & r_w \le \rho < r_w + 0.3 r \quad\text{(slumped lip)}\\
h & \text{otherwise}
\end{cases}
$$

with cone height $c = 0.6\,d$ (`cone_permille`), slope $s = 0.7$ (35°,
`cone_slope_permille`, under gravel's 38° repose, so the runtime settle
leaves the cone standing) and lip depth $\delta = \min(0.1 d, 1)$ m. Inside
the wall the voxels from $y_f$ to the new surface are rubble: STONE where
`hash3` of the voxel's 0.5 m block (offset 0.37) is below
`stone_permille` (300 ‰), GRAVEL elsewhere; the rubble also plugs caves
that run under the floor. Overlapping sites take the lowest surface. A tree
or prop whose base lies within the site's reach $r_{\max}(1.7) + 0.75$ m
(plus its footprint) is not placed. Everything is a pure function of the
column in metres (the rubble of the voxel), so every level shows the same
pits, chunk borders agree, and `GeneratorPipeline::height_at` includes them.

### 13.2 Structural load per piece

Implemented in `destruct::load`; see [destruction.md](destruction.md#structural-load-per-piece)).

**The graph.** Over the storage bricks $B$ reached by a face flood from
the bricks a command wrote (only bricks holding a piece or joint voxel;
$|B| \le 2^{15}$), each brick gives masks $P$ (piece voxels: built,
colour $c \ne 0$), $J$ (joints: built, colour 0, a `mortar` material),
$G$ (other supporting voxels, residue excluded: built, colour 0,
grain field 15; a face neighbour outside $B$ contributes its supporting
voxels less its residue, an unloaded one all of them) and, per colour, the
6-connected components of $P_c$ (a bit flood). Components of one colour
touching across a brick face are joined (union-find); a piece is a
class, numbered in the order of its first component (sorted bricks,
then lowest voxel index), at most $2^{17}$. With $\sigma_f(M)$ the
voxels whose neighbour across face $f$ lies in $M$ (in-brick shift plus
the neighbour brick's face layer),

$$
R^{(1)}_f = \sigma_f(P), \qquad R^{(d+1)}_f = \sigma_f\big(J \cap R^{(d)}_f\big), \quad d \le 2 :
$$

$R^{(d)}_f$ holds the voxels from which $d - 1$ joint voxels and then a
piece voxel follow along $f$. For $f \in \{+x, +y, +z\}$, component $A$
gets an edge to every component met by $A \cap R^{(d)}_f$ shifted $d$
voxels along $f$ ($d = 1, 2, 3$); along $+y$ the far piece rests on the
near one, otherwise they are side by side. Piece $p$ is grounded when
some component of $p$ meets $\bigcup_{f,\, d \le 3} R^{(d)}_f$ built with
$G$ in place of $P$, in all six directions. A brute-force test walks the
same lines voxel by voxel (`tests_graph.rs`).

**Support and hops.** $S_0$ = grounded pieces; $S$ = $S_0$ closed under
"rests on" (upward). For $p \notin S$ and sector $s \in \{+x,-x,+z,-z\}$,
$h_s(p)$ is the least cost of a path from $S$ to $p$ whose first step
leaves its support piece in sector $s$:

$$
\text{cost}(q \to p) = \begin{cases} 0 & p \text{ rests on } q\\ 1 & \text{side by side}\\ 2 & p \text{ hangs below } q,\end{cases}
\qquad s(q \to p) = \arg\max_{\pm x,\, \pm z} \big|c_p - c_q\big|,
$$

with centroids $c$ compared exactly ($\Sigma x_p \, n_q - \Sigma x_q \, n_p$
in `i128`; ties go to $x$). A bucket queue over integer costs gives the
unique least $h$ (costs are non-negative); $h > 254$ counts as no path.
With $C(m)$ = `cantilever_pieces` and $S(m)$ = `span_pieces` of the
piece's base material (unset: no limit), $p$ holds iff

$$
p \in S \;\lor\; \min_s h_s(p) \le C(m) \;\lor\; \exists\, \{s, \bar s\}:\; h_s(p) + h_{\bar s}(p) - 1 \le S(m),
$$

or it rests on a held piece; $\min_s h_s = \infty$ always fails.
Failing pieces leave the graph and the round repeats (at most 64 rounds;
each removes at least one piece and only lengthens paths, so it
converges). The result is sorted by $(-\min_s h_s, \text{id})$: outermost
first, then key order.

| Material (example pack) | $C$ | $S$ |
|---|---|---|
| brick, stone | 2 | 6 |
| plank | 4 | 12 |
| glass | 1 | 4 |
| mortar and every other material | none | none |

A one-course stone beam on a pillar keeps the brick on the pillar and two
beyond it; a deck of 4-voxel planks spans 12 unsupported boards between
two pillars (3 m) and, past that, keeps four boards out from each pillar.

**After rule writes.** A tick's rule and partitioned writes
$(v, m')$ with $\text{holds}(m(v)) \wedge \neg\,\text{holds}(m')$, where
$\text{holds}(m)$ = `supports` and `transmits`, give the set $K$ of their
storage bricks, kept where a structure page lies in the $3^3$ bricks
around. $K$ sorted by $(z, y, x)$ is cut greedily into boxes: each key
joins the first box whose extent with it stays under $16$ bricks per
axis, else opens one. Each box with piece or joint voxels within one
brick issues the check above, in box order, after the tick's settle.
$K$ is a set and the order is fixed, so 1 and $N$ threads issue the same
checks. A box scan reads at most $18^3$ pages.

## 14. Wear fade schedule

A worn voxel's fade is the schedule of §7a ("Fade"): the voxel last hit or
faded at world step $t$ fades at
$t + f + (\xi \bmod (2j + 1)) - j$, $f$ the tool's fade steps
(`ToolParams::fade_steps()`, 2 s by default), $j = \lfloor f/10 \rfloor$,
and `World::step_wear` runs the due fades in key order in the tick. A
fade writes no voxel.

## 15. Determinism and invariants

| # | Invariant |
|---|---|
| I1 | The result is a pure function of the scratch copy and the command. |
| I2 | Labels, thresholds and stages use integer arithmetic only. The grain estimate uses `f32` with a fixed operation order and no fused multiply-add, then snaps to 13 axes. |
| I3 | Noise is a hash of the voxel coordinate and the event seed. |
| I4 | Components and chunks are processed largest first, ties by smallest voxel key. |
| I5 | Results apply in (step, command order). The app queues events in issue order and applies each at the first step after it is ready. |
| I6 | A plan applies only if its whole region is unchanged since the copy (`Region::matches`); otherwise the command is recomputed against the world at the apply step. |
| I7 | After apply, no floating component under $n_{\text{orphan}}$ that touches $X$ remains, and every new object spans fewer than 64 voxels on each axis (a felled tree, §10: fewer than 256). |
| I10 | The settle moves only granular voxels: per material the voxel count is conserved, except loose voxels that find no floor within 4 m (deleted); no granular voxel the settle wrote stands on air. |
| I11 | Debris objects of a plan are named `serial + i` in plan order; undo deletes them by serial, redo recreates them under the same serials (`EditHistory::destroy`). |
| I12 | Generated collapsed caverns are a pure function of (seed, `TerrainConfig`, column), so chunks of any level and any alignment agree. |
| I8 | Wear never changes a voxel's material; it is in saves, join snapshots and the state hash, not in the edited-chunk store; a store that changes a voxel's material drops its wear, and a `Restore` writes back the wear its brick patches hold. |
| I9 | Occupancy bits match materials in every written brick (the existing `Brick` invariant). |
| I13 | Remnants are a pure function of the plan (sorted, each voxel once); particles never change the world except through a logged `Deposit`, and a `Settle` is a pure function of the world and its seeds. |

## 16. Complexity and worst cases

For a 2 m event:

| Step | Bound |
|---|---|
| Copy-in (main thread) | $O(\text{mixed bricks in the box})$ |
| Coarse pass | $O(\text{voxels within reach})$, up to seven table-driven transfers each, no queue |
| Interior clear | $O(\text{interior bricks})$ brick writes |
| Fine fill | $O(26A)$, $A$ = non-interior reached voxels |
| Connectivity | $O(\sum_C \min(\lvert C\rvert, V_{\max}))$ |
| Debris cells | $O(\lvert X_m\rvert k)$ |
| Objects | $O(\text{voxels})$, at most 1,024 per event |
| Granular | box setup $O(\text{box})$ plus at most $\Phi_0/2$ moves (cap 250,000) |
| Apply and upload | as edits |

**Worst cases and caps.**

- *Explosive in crystal.* The reached shell for $F = 4$ is about 1.3 m in
  radius. Caps: $R \le 8$ m and $V_{\text{fine}} = 500\,000$ pops per event
  (`MAX_FINE_POPS`). At the cap the remaining queue counts as unreached.
  The result is still deterministic but no longer the unique answer of
  §6, so reference tests stay below the cap.
- *Large copy-in.* At $R = 8$ m the box is 24 m wide and its mixed bricks
  may reach several MB of main-thread copying.
- *Long beams and trunks* hit $V_{\max}$ or the 64-voxel span and count as
  anchored.
- *Sand avalanches* are bounded by the settle box (the footprint plus up
  to 6 m) and 250 000 moves. Granular ground is the costliest case: every
  voxel that slides is a move.

`--destroy-bench N` (offscreen) times N events of every break preset
around the crosshair and prints the median region copy, fill, plan and
apply times with the broken and damaged counts; `--destroy
"box:stone,19,1,-4,27,5.5,4"` builds a platform of one material to dig
into.

### One path to the pool

The app computes every event on the work pool (`destroying.rs`: a
`Priority::Physics` lane, one plan at a time) and applies its plan at
the first frame it is back. The frame that sends an event waits up to
`APPLY_WAIT` (0.5 ms) for it, so a tool's dig, which computes well under
that, applies in the frame that issued it; a shovel in sand or an
explosive applies a frame or more later and no frame waits for it.

## 17. Worked examples

In uniform isotropic material, on a straight line, without noise or
confinement, the step rule $f_{n+1} = \lambda^{1/16}(f_n - H/16)$
compounds the decay on the drained force. Its continuous form
$\mathrm d f/\mathrm d r = -H - f\ln(1/\lambda)$ gives

$$
f(r) = \Big(F + \frac{H}{\ln(1/\lambda)}\Big)\lambda^{r} - \frac{H}{\ln(1/\lambda)} .
$$

With confinement $\kappa = 1.2$ inside solid material the formula gives
1.95 m for the zero of $f$ in dirt at $F = 4$, matching the measured
crack edge. **Measured** (explosive preset with the given
force, buried in a block of one material, farthest broken and damaged
voxel):

| Event | Broken voxels | $r_c$ (breaks) | $r_h$ (damaged) |
|---|---|---|---|
| $F = 1$ on DIRT | 3 657 | 0.63 m | 0.72 m |
| $F = 4$ on DIRT | 104 443 | 1.95 m | 2.03 m |
| $F = 1$ on STONE | 1 | origin only | 0.29 m |
| $F = 4$ on STONE | 5 302 | 0.77 m | 1.15 m |
| $F = 1$ on SAND | 13 757 | 0.97 m | none (no stages) |
| $F = 1$ on WOOD (grain axis vertical, blast across) | 117 | 0.38 m | 0.88 m |
| $F = 4$ on GLOW | 13 705 | 1.09 m | none (no stages) |
| $F = 1$ on SNOW | 25 238 | 1.19 m | none |
| $F = 1$ on GRAVEL | 6 798 | 0.80 m | none |

## 18. Test plan

All tests run headless under `cargo test` (no GPU).

| Test | What it checks |
|---|---|
| Reference fill | Random $48^3$ worlds (random materials, wear, grain, seeds). Brute-force relaxation of §4 until nothing changes equals the bucket-queue labels exactly, with the coarse pass off. |
| Monotone maps | For every material, direction, wear and Q10 force: $g(f) \le f$ and $g$ is non-decreasing. |
| Coarse inclusion | With the coarse pass on: broken set $\subseteq$ exact broken set, and at least 95 % of its size, on uniform-heavy worlds. |
| Thread-count determinism | A recorded command log replayed with 1 and with N worker threads gives equal per-tick world hashes and equal object lists. |
| Undo round trip | Event, undo: world bytes equal the pre-event world, and the created objects are gone. Redo: equal to the post-event world. |
| Connectivity | Labels match a union-find over the whole small world, with the caps disabled. |
| Seams and fracture | The reference fill on random worlds with piece colours in 4x2x4 blocks and fracture stone; the cell cache equals the from-scratch cell lookup; a mortared wall blasted at its base frees at least 20 whole bricks, no object holds mortar or two bricks, the mortar falls as remnants; the same wall mortared to a post frees no whole brick; loose fracture rock and fracture rubble chunks each lie in one cell; worlds without pieces or fracture keep the baseline plan hash; prepared debris gives the same state hash as packing at apply; moved granular material never carries another material's byte. |
| Stored grain | The reference fill on random worlds with random stored axes on half the wood and bark (bricks mix stored and inferred), with and without seams; a plank floor splits along its stored axis (x or z); two plank layers laid at 90° each split along their own axis; a plank log without bytes splits along its inferred axis and with stored z grain along z; a brick holding a trunk and a stored-x board infers the trunk alone and prices the board along x; plank chunks are longer along the stored axis. `destruct/tests_grain.rs`. |
| Structure byte rewrites and the load check after rules | A voxel whose material changes keeps only its built bit, air clears it, neighbours untouched (`attr/structure/tests_rewrite.rs`); `removes_support` and `load_checks_near` sort, filter and cluster (`load/tests_sim.rs`); a stone beam on a plank post whose embers burn out falls as two objects, the same hashes on 1 and 4 threads; planks the fire rules turn to embers and charcoal become residue (`lithium-sim/tests/fire_load.rs`). |
| Residue grounds nothing | A beam on charcoal residue posts drops its three pieces, on plank posts or a brush's charcoal it stands; a burnt piece voxel becomes residue and stays residue (`load/tests_residue.rs`); a stone beam on two plank posts set alight falls while embers and charcoal still stand, a beam on natural stone beside a burning post stands (`fire_load.rs`). |
| Bitmask dilation | Equals a scalar 6-connected search on random bricks, including wrap cases at $x = 0/7$ and $y = 0/7$. |
| Granular | Terminates; voxel count conserved; the final state satisfies every slope inequality of §12. |
| Rosin-Rammler | Sampled sizes match the CDF (Kolmogorov-Smirnov, $10^4$ draws). |
| Wear fades | Worn voxels fade a stage at the due step and write no voxel; saves and packed chunks hold no wear (`tests_wear.rs`, `tests_world.rs`). |
| Water | Force crosses a water layer and breaks the bed; water voxels are unchanged. |
| Refusal | An event whose reach touches an unloaded chunk changes nothing. |
| Fixed point | $F = 0$ changes nothing; voxels outside the reach are byte-identical. |

The core fill tests are `destruct::tests` and
`destruct::tests_world` in `lithium-core`:
`fine_fill_matches_brute_force_relaxation` (labels and outcomes on random
$32^3$-$48^3$ worlds with uniform bricks, water, foliage, worn voxels, a
trunk and a log), `step_maps_never_add_force_and_are_monotone`,
`coarse_pass_is_a_large_subset_of_the_exact_fill`,
`plans_are_pure_functions_of_the_job`,
`zero_force_changes_nothing_and_reach_is_bounded`,
`force_crosses_water_and_breaks_the_bed`,
`wood_splits_further_along_its_grain`, `stone_cracks_before_it_breaks`,
`undo_and_redo_of_a_destroy_restore_the_voxels`, the wear tests of
`tests_wear.rs` and `tests_world.rs` (fades, no wear in saves),
`events_touching_unloaded_terrain_are_refused`,
`a_stale_plan_is_recomputed`,
`destroy_commands_round_trip_through_recordings`,
`replays_match_with_1_and_8_threads` (a scripted session with plans
computed on 1 and 8 threads gives equal logs and per-step hashes; a
replay of the log matches every step),
`foliage_is_cleared_but_carries_no_force_into_the_ground`,
`the_aim_skips_foliage_and_air`, `object_mass_follows_material_density`,
plus unit tests of the queue, fixed point, grain snapping and the
material registry (and its file parser).

Connectivity, debris, settle and generated-collapse tests (`destruct::tests_debris`, `tests_brute`, `tests_pieces`,
`mask`, and `lithium-gen`'s `terrain::collapse` tests):

| Test | What it checks |
|---|---|
| `connectivity_matches_brute_force_labelling` | Floating components of the search equal a brute-force labelling of every 6-connected component on random porous worlds (box edge, missing slots, span and size caps). |
| `bitmask_dilation_equals_a_scalar_search`, `grow_never_wraps_rows`, `faces_hand_over_the_touching_plane` | The 512-bit flood against a scalar search, row wrap at $x = 0/7$, face planes. |
| `granular_settle_reaches_the_angle_of_repose` | Piles of sand, gravel and dirt: voxels conserved, every slope inequality of §12 holds, the peak is the cone of its volume at the repose angle plus cohesion. |
| `the_settle_meets_the_slope_rule_on_random_terrain` | Random granular terrain with random deposits: every footprint column meets the rule towards every column within $J$, each material is conserved, nothing granular stands on air. |
| `a_tower_of_sand_falls_whole_when_its_base_goes` | No sand left hanging above the box's ceiling. |
| `the_settle_leaves_slopes_it_does_not_reach` | A steep wall in the box, out of reach of the slump, stays. |
| `rosin_rammler_sizes_follow_the_cdf` | Kolmogorov-Smirnov on $10^4$ draws for the three $(P_{80}, n)$ pairs; `draw_sizes` keeps the budget and the floor. |
| `brittle_chunks_keep_their_contract` | Random broken balls: chunks are disjoint subsets of the broken voxels within the budget, floor and object grid; wood cells 2.5x longer along the grain, stone ones compact. |
| `a_cut_loose_piece_becomes_an_object_and_undo_takes_it_back` | A piece cut loose becomes an object; undo restores the voxels and deletes it, redo brings it back under its serial. |
| `without_serials_pieces_are_deleted_not_kept`, `explosives_throw_chunks_outward`, `nothing_small_is_left_floating` (I7) | Fates, throw direction, the orphan rule. |
| `replays_match_with_1_and_8_threads` | With debris objects: equal logs and per-step hashes, and a replay matches. |
| `terrain::collapse::tests` (7) | Sites and ranges; an open pit with rubble down to its floor; the cone's slope; unaligned boxes equal aligned chunks; levels 0 and 2 agree; no tree in a pit; the config round-trips through TOML and hashes every field. Golden chunk hashes. |

Remnant, settle, particle and dig-chip tests (`destruct::tests_settle`, `lithium-sim`'s
`tests/particles.rs` and `tests/fire.rs`):

| Test | What it checks |
|---|---|
| `a_canopy_whose_last_hold_burnt_falls_as_leaves` | A leaf block whose one contact burnt out: the settle queues foliage checks and removes no leaf; the trunk stands. |
| `leaves_a_destroy_cuts_loose_fall_as_leaves_not_remnants` (foliage) | A pickaxe frees a leaf ball's wood: no leaf is a remnant, every leaf left falls through the foliage job. |
| `a_tree_whose_foot_burnt_away_falls_as_one_object`, `a_small_piece_left_without_support_falls_as_remnants`, `a_settle_of_held_voxels_changes_nothing` | Settle fates; a settle is a consequence (not logged); charcoal holds. |
| `deposits_land_on_support_only`, `deposits_and_settles_round_trip_through_recordings` | The deposit rule; the codec round trip. |
| `burnt_out_leaves_drop_the_branch_they_held` | End to end: a branch held by leaves falls as an object when they burn; the trunk stands as charcoal. |
| `blast_remnants_fly_up_land_and_stamp_gravel`, `wood_remnants_lie_then_vanish`, `dig_chips_fly_back_out_and_never_land_as_voxels`, `leaves_fall_in_wind_and_not_in_calm`, `the_cap_recycles_the_oldest` | The particles. |
| `the_digging_tools_break_into_particles`, `a_dig_removes_what_it_breaks_without_debris`, `cracks_still_come_before_breaks`, `what_a_dig_cuts_loose_still_falls`, `chips_are_a_pure_function_of_the_job` (`destruct/tests_dig.rs`) | Digging tools (§11 "Broken as particles or chunks"): the same writes as a chunks tool and no chunk; the chips a sorted sample of the broken voxels with base materials, gone from the world; one undo step; cracks first, chips on the break; a slab on a post the pick cuts falls as an object; chips equal from fresh and warm scratch. `broken_names_particles_or_chunks` (`tools_file.rs`) and the codec round trip of both. |

## Read next

- [destruction.md](destruction.md): the high-level design this page
  supports.
- [objects-physics-math.md](objects-physics-math.md): inertia, contacts and
  stamping of debris.
- [simulation-math.md](simulation-math.md): ticks, timer wheel and hashed
  randomness.
- [water-math.md](water-math.md): what floods the crater.
- [editing-math.md](editing-math.md): undo snapshots and propagation.
- [README.md](README.md): index of all system pages.
