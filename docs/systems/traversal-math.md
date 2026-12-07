# Traversal: the maths

DDA initialisation and stepping, restart-style descent, the level loop,
uniform-cell hits, slab tests, the unloaded fallback, the solid-top clip,
the beam cone and its conservativeness, and iteration accounting behind
[traversal.md](traversal.md).

Paths are relative to the repository root. `trace.wgsl` and `beam.wgsl`
are in `crates/lithium-render/shaders/`, `raycast.rs` is
`crates/lithium-core/src/raycast.rs`.

## Notation

| Symbol | Meaning | Code |
|---|---|---|
| $\mathbf o, \mathbf d$ | ray origin and direction, world metres | `Ray` (`raycast.rs`) |
| $t$ | ray parameter, $\mathbf p(t) = \mathbf o + t\mathbf d$ | `t` |
| $s_L$, $h_L$ | voxels per metre and voxel edge at level $L$ | `voxels_per_m`, `voxel_size_m` |
| $\mathbf o', \mathbf d'$ | ray in level voxel space | `LevelRay.o`, `.d` |
| $\sigma$ | DDA cell edge in level voxels: 64, 8 or 1 | literals in each walk |
| $\mathbf c$ | current cell of a walk | `cell` |
| $\boldsymbol\varsigma$ | step per axis, $\operatorname{sign}(\mathbf d')$ | `step` |
| $\mathbf T$ | next boundary crossing per axis | `t_next` |
| $\boldsymbol\delta$ | crossing spacing per axis | `t_delta` |
| $t_e$ | entry parameter of the current cell | `t_enter` |
| $\epsilon_L$ | level switch step, $10^{-3} h_L$ | `LEVEL_SWITCH_EPS_VOXELS` |
| $r_L$ | trace distance of level $L$ | `max_trace_distance` |
| $\mathbf e_a$ | unit vector of axis $a$ | |
| $\alpha$ | beam cone half-angle | `sin_a`, `cos_a` |
| $\hat{\mathbf a}$ | beam cone axis | `axis` |

## 1. Ray spaces and the meaning of t

Level $L$ voxel space is world space scaled by $s_L = 16/2^L$. The CPU
scales the ray (`trace_level`, `raycast/walk.rs`):

$$
\mathbf o' = s_L\,\mathbf o,\quad \mathbf d' = s_L\,\mathbf d
\quad\Longrightarrow\quad
\mathbf o' + t\,\mathbf d' = s_L\,\mathbf p(t).
$$

The GPU also translates to the window's min corner $\mathbf B_L$ relative
to the render origin (`trace.wgsl`), so floats stay small:
$\mathbf o' = s_L(\mathbf o - \mathbf B_L)$. Neither scaling nor
translation changes $t$, so $t$ is the same distance at every level and in
object space (an affine map, `trace.wgsl`). With a unit direction
(`Ray::new` normalises) $t$ is in metres.

**Anchored CPU rays.** The CPU twin does the same with a
fixed lattice instead of the window corner: a `Ray` carries an anchor
$\mathbf A$ (a level 0 voxel on the 1,024 m lattice
`ANCHOR_LATTICE_VOXELS`, the nearest to the origin, `Ray::from_world`)
and $\mathbf o$ in metres from it; level $L$ works in
$\mathbf o' = s_L \mathbf o$ with integer cell coordinates shifted by
$\mathbf A \gg L$ (exact: the lattice is a whole number of chunks at
every level), and window bounds come from `Level::window_min_from(A)`.
Within 512 m of the world origin $\mathbf A = 0$ and the arithmetic is the
absolute one; far out $|\mathbf o| \le 512\sqrt 3$ m keeps a spacing of
at most $6 \times 10^{-5}$ m. The same relative scene translated by whole
lattices traces to the bit (`raycast/tests_far.rs`).

**Zero components.** `safe_dir` replaces an exact $0$ by
$\pm 10^{-20}$ with its sign (`raycast.rs`, `trace.wgsl`), so
$1/d'_a$ is finite ($\approx 10^{20}$), $\varsigma_a \ne 0$, and no
$0 \cdot \infty$ appears.

## 2. DDA initialisation and step

Each of the three walks is Amanatides & Woo (1987)
over a grid of cells of edge $\sigma$, entered at $t_0$ and limited to
$t_1$.

**Start cell**, clamped into the parent's range $[\mathbf{lo}, \mathbf{hi}]$:

$$
\mathbf c = \operatorname{clamp}\!\Big(\Big\lfloor \tfrac{\mathbf o' + t_0\mathbf d' - \mathbf{base}}{\sigma} \Big\rfloor,\ \mathbf{lo},\ \mathbf{hi}\Big).
$$

**First crossings and spacing** (`first_t_next`, `raycast.rs`,
`trace.wgsl`):

$$
T_a = \frac{\mathbf{base}_a + \sigma c_a + \sigma\,[\varsigma_a > 0] - o'_a}{d'_a},
\qquad
\delta_a = \frac{\sigma}{|d'_a|}.
$$

**Step.** Visit $\mathbf c$ at $t_e$; if nothing is found, advance on the
axis of the earliest crossing, ties broken x, then y, then z:

$$
a^\ast = \min\{a : T_a = \min_b T_b\},\qquad
t_e \leftarrow T_{a^\ast},\quad
c_{a^\ast} \mathrel{+}= \varsigma_{a^\ast},\quad
T_{a^\ast} \mathrel{+}= \delta_{a^\ast},\quad
\mathbf n \leftarrow -\varsigma_{a^\ast}\mathbf e_{a^\ast}.
$$

The walk ends when $t_e > t_1$, when $\mathbf c$ leaves its range, or at a
step cap. The tie order must be the same on both sides for exact parity:
`argmin` (`raycast.rs`) and the GPU's one-hot form (`argmin_mask`,
`trace.wgsl`)

$$
m_x = (T_x \le T_y) \wedge (T_x \le T_z),\quad
m_y = \neg m_x \wedge (T_y \le T_z),\quad
m_z = \neg m_x \wedge \neg m_y,
$$

with the cell, $\mathbf T$ and $\mathbf n$ updated by `select` on
$\mathbf m$ instead of a dynamic `v[axis]`.

## 3. Restart-style descent

When the parent walk visits a mixed cell entered at $t_e$ with exit

$$
t_x = \min\big(\min_a T_a,\ t_1\big)
$$

(`t_cell_exit`, `trace.wgsl`, `raycast/walk.rs`), the child walk runs
§2 from scratch on $[t_e, t_x]$ with $\sigma$ one level smaller,
$\mathbf{base}$ the parent cell's min corner, and the parent's last normal
as its entry normal. The point $\mathbf p'(t_e)$ lies on a face of the
parent cell; rounding can put $\lfloor\cdot\rfloor$ one cell outside, and
the clamp maps it back to the boundary cell, which is the cell actually
entered. No epsilon nudge is used, so no thin cell is skipped. The cost is
one `first_t_next` per descent.

## 4. The level loop

`trace_world` (`trace.wgsl`; CPU `raycast/levels.rs` without the clip):

```
d = safe_dir(dir); t = t_min; floor = min_level; resume = INF; it = 0
repeat at most MAX_LEVEL_SWITCHES (16) times:
    if t > t_max: break
    if t >= resume: floor = min_level; resume = INF
    L = finest level >= floor with  p(t) in window(L)  and  r_L >= t
    if none:
        if resume == INF: break              # left the world
        t = resume; continue                  # unloaded run with no coarser cover: air
    t_exit = min(t_max, exit of window(L), r_L, resume)
    eps = 1e-3 * h_L
    t_dda = t_exit
    if d.y > 0: t_dda = min(t_exit, (Y_top(L) - o.y) / d.y + eps)    # GPU only, §8
    run = none
    if t <= t_dda:
        h, run = trace_level(L, t, t_dda)     # chunk DDA, §2-§3
        if h is a hit: return h
    if run = [a, b]:                           # unloaded chunks, §7
        floor = L + 1; resume = min(resume, b + eps); t = a + eps
    else:
        t = t_exit + eps                       # into the next ring
    if it >= MAX_TOTAL_ITERATIONS: break
return miss
```

$r_L$ is the level's trace distance; with the hand-over blend (on by
default; traversal.md §3a) a primary ray reads

$$
r_L(u) = r_L\,(1 - b\,u), \qquad b = \texttt{LOD\_BLEND\_BAND} = 0.25,
$$

with its pixel's cut $u \in [0, 1)$ this frame, $u = \operatorname{fract}(
\operatorname{IGN}(x, y) + 0.618034\,(f \bmod 1024))$ and
$\operatorname{IGN}(x, y) = \operatorname{fract}(52.9829189\,
\operatorname{fract}(0.06711056\,x + 0.00583715\,y))$. A surface at
distance $t \in [(1-b) r_L, r_L]$ is read at level $L+1$ when $r_L(u) <
t$, i.e. with probability $P = (t - (1-b) r_L) / (b\,r_L)$ for $u$
uniform: a linear ramp across the band that the TAA averages. Every
other ray, and the CPU twin, has $u = 0$, $r_L(0) = r_L$ exactly
(`level_reach` selects $r_L$ itself when $u = 0$). The beam pre-pass
with the blend on stops its level list at the first level covering the
segment with $(1 - b) r_L \ge t_{hi}$ instead of $r_L \ge t_{hi}$.

$\epsilon_L$ moves the point strictly past the boundary just left, so the
next selection sees the next ring. It is a thousandth of the level's voxel
and is applied only between levels, never inside a walk.

## 5. Uniform cell hits

A uniform chunk ($n = 64$) or brick ($n = 8$) with min voxel $\mathbf m$
is fully solid, so the first solid voxel on the ray is the first voxel of
the cell it touches: the one containing $\mathbf p'(t_e)$
(`uniform_cell_hit`, `raycast/walk.rs`, `trace.wgsl`):

$$
\mathbf v = \mathbf m + \operatorname{clamp}\big(\lfloor \mathbf p'(t_e) - \mathbf m \rfloor,\ \mathbf 0,\ (n-1)\mathbf 1\big),
\qquad t_{\text{hit}} = t_e .
$$

The clamp matters on faces crossed in the negative direction: entering
through the face at $m_a + n$ gives $\lfloor\cdot\rfloor = n$, and the
voxel actually entered is $n - 1$.

**Normal.** If a step entered the cell, $\mathbf n = -\varsigma_{a^\ast}
\mathbf e_{a^\ast}$ from §2. If not (the trace started inside the cell, or
a level switch landed inside it), it is resolved at voxel size from the
slab rule: a ray enters a box when the last of its three slabs begins, so
with $\mathbf T$ the voxel's crossings from §2 ($\sigma = 1$) and
$\delta_a = 1/|d'_a|$,

$$
a^\dagger = \operatorname*{arg\,max}_a\ (T_a - \delta_a)\ \ \text{(ties x, y, z)},
\qquad \mathbf n = -\varsigma_{a^\dagger}\,\mathbf e_{a^\dagger}
$$

(`entry_face`, `raycast.rs`, `trace.wgsl`). The voxel walk uses
the same rule for a hit in its first cell. Since $\varsigma_a \ne 0$ the
normal is never zero. Tested by `ray_starting_inside_solid_hits_at_t_min`.

## 5a. Crossing translucent voxels

A ray with the translucent flag treats a cell $c$ of a
translucent material $m$ (a uniform chunk or brick, or one occupied
voxel) that it enters at $t_e$ as empty and records it over

$$
[t_e,\ t_x],\qquad t_x = \min\big(\min_a T_a,\ t_1\big),
$$

the cell's exit (the smallest next crossing of the walk at that cell, §2)
clipped to the span $t_1$ the walk is tracing. With the material's tint
$\tau_m$ (transmittance of one level 0 voxel, $\ell = 1/16$ m) and
absorption $\sigma_{a,m}$ and scattering $\sigma_{s,m}$ per metre, its
extinction per channel is

$$
\sigma_m = \sigma_{a,m} + \sigma_{s,m} + \frac{1}{\ell}\ln\frac{1}{\max(\tau_m,\ 10^{-4})},
$$

so one voxel of stained glass passes exactly its tint at normal
incidence. The trace accumulates

$$
L = \sum_c (t_x - t_e), \qquad
\boldsymbol\Lambda = \sum_c \boldsymbol\sigma_{m(c)}\,\lambda_c, \qquad
\mathbf T = e^{-\boldsymbol\Lambda}
$$

where at level $\ell > 0$ a crossing of a solid (not liquid)
translucent cell counts $\lambda_c = (t_x - t_e) - \theta_c(1 - 2^{-\ell})$
in place of its length, $\theta_c = \operatorname{clamp}(\sqrt3\,\delta_\ell
- r_c,\ 0,\ t_x - t_e)$ the part of it within the first $\sqrt3$ voxels
($\delta_\ell$ the level's voxel, `CROSS_THIN_VOXELS`) of its run, $r_c$
the run's path before it; a run continues while a crossing starts within
$0.01\,\delta_\ell$ of the last one's exit (`CROSS_RUN_GAP`: the ray-query
walk enters the next brick at a box entry computed apart from the last
exit). At level 0, and for liquids, $\lambda_c = t_x - t_e$.
The any-rule makes a one-voxel pane a whole coarse voxel thick, so
without $\lambda$ a shadow ray that reaches the pane at level $\ell$ would
multiply its tint $2^\ell$ times (a red pane's 0.92 would become 0.26 at
level 4). With $\lambda$ a thin pane passes its tint at every level, also
obliquely across two coarse cells (the run's path, not its cells, is scaled: no seams on the cell
grid), and a thick block keeps all its depth past the first $\sqrt3$
coarse voxels (a 1 m block at level 2 counts 10.8 of its 16 voxels; a
pane up to one coarse voxel thick counts as one voxel there). Liquids
keep their length: their coarse voxels need half their children
(majority rule), so they are volumes.

Both sums run in walk order across levels (`trace_translucent_t`,
`trace_optical_depth`; `Transmission`). The walks stop at a translucent
cell $c$ (a uniform chunk, $n = 64$; a uniform brick, $n = 8$; else a
voxel, $n = 1$, with min voxel $\mathbf m$) entered at $t_e$. A voxel cell
in a pool brick is extended into a run: while the
voxel's next crossings have a single minimum (no two within the
`CORNER_TIE` gap below) and the voxel across that plane lies in the same
brick and holds the same material, the run steps into it, at most
`RUN_STEPS` = 22 times (the most voxels a ray crosses in an $8^3$ brick);
$\mathbf m$ is the run's last voxel. A grazing ray under a surface then
spends one crossing per brick instead of one per voxel; the crossing
runs to its exit plane $t_x = \min(\min_a T^{(c)}_a, t_1)$ ($T^{(c)}$ the
cell's next crossings, §2, with $\sigma = n$) and the level walk restarts at

$$
t_r = t_x + 10^{-3}\,\delta_{a_x},\qquad a_x = \operatorname*{arg\,min}_a T^{(c)}_a ,
$$

a thousandth of a voxel past the exit plane along the exit axis (a fixed
margin in $t$ would not cross the plane for a ray nearly parallel to it).
When several planes meet the exit (an edge or corner, $T^{(c)}_a \le t_x +
10^{-6}\max(|t_x|, 1)$, `CORNER_TIE`), $\delta$ is the largest of theirs:
otherwise, far from the origin, the slow axis's step of $10^{-3}\delta_{a_x}
|d_a|$ voxels rounds away in f32 and the restart lands back in the old
cell on that axis, and the crossings run out at $t \approx 0$.
A restarted walk that reports a hit at $t_r$ started inside its cell, so
the ray entered that cell at $t_x$: its hit (or its next crossing) is
taken at $t_x$, and the path length has no gaps. Sums of $t$ differences are
independent of how a region is cut into cells, so a uniform water chunk
crossed in one step gives the same $L$ as its voxels crossed one by one,
up to rounding. $\mathbf T$ is Beer-Lambert per channel; for water
($\sigma_a = (0.45, 0.06, 0.02)$, $\sigma_s = 1$ m⁻¹) one metre passes
$(0.24, 0.35, 0.36)$ ([water-math.md §15](water-math.md#15-optics)).

## 6. Ray-box slab test

For a box $[\mathbf{lo}, \mathbf{hi}]$ and $\mathbf{inv} = 1/\mathbf d$:

$$
\mathbf t^{lo} = (\mathbf{lo} - \mathbf o) \odot \mathbf{inv},\quad
\mathbf t^{hi} = (\mathbf{hi} - \mathbf o) \odot \mathbf{inv},
$$

$$
t_{\text{near}} = \max_a \min(t^{lo}_a, t^{hi}_a),\qquad
t_{\text{far}} = \min_a \max(t^{lo}_a, t^{hi}_a),
$$

and the ray meets the box on $[t_{\text{near}}, t_{\text{far}}]$ iff
$t_{\text{near}} \le t_{\text{far}}$. The level loop needs only the exit
of the window box it is inside, $t_{\text{far}}$ (`ray_box_exit`,
`raycast.rs`, `trace.wgsl`). Objects use both ends, clipped to
$[t_{\min}, t_{\text{best}}]$: a world-space cull box, then the solid
voxel bounds in object space (`trace.wgsl`). The brute-force test
uses the same rule per voxel (`voxel_slab`,
`crates/lithium-core/src/raycast/tests.rs`).

## 6a. Object candidates

**What the loop returns.** For objects $k = 0 \ldots n-1$ with first hits
$t_k$ (none: $\infty$), the loop over every object keeps a hit only when
$t_k < t_{\text{best}}$ and walks each object only up to $t_{\text{best}}$.
An object's walk finds the same $t_k$ whatever its upper bound, as long as
$t_k$ is below it. So the loop returns the lexicographic minimum of
$(t_k, k)$ over the objects whose box the ray meets on
$[t_{\min}, t_{\max})$. Any candidate set that contains all of those, tested
in any order with ties going to the lower index, returns the same hit.

**Object grid (every object ray).** Over the union box
$[\mathbf L, \mathbf H]$ of the $n$ boxes, $d_a$ cells per axis with
$d_a = \operatorname{round}(e_a / s)$, $s = (e_x e_y e_z / T)^{1/3}$
($e$ the extent, each axis at least 1 % of the longest), clamped to
$1 \ldots 64$ and to 32,768 cells in all, starting from $T = 8n$. Each
box, widened by $p_c = 1\%$ of a cell, is listed in every cell it
overlaps; when that lists more than $32n$ (object, cell) pairs, $T$ is
halved and the grid rebuilt (`the_item_budget_coarsens_the_grid`). With
the budget binding, $T$ barely matters (2, 8 and 32 cells per object
measured the same at 1,024 objects). The GPU's mover grid is the same
construction over the boxes widened by 0.25 m (`OBJECT_GRID_PAD`) with
a budget of $8n$; its queries stop at the first padded box they meet.

A ray is clipped to the grid (widened by $10^{-3}$ of a cell) on
$[t_a, t_b]$ with $t_b = \min(t_{\text{grid}}, t_{\max})$ and walked by
the DDA of §2 over the cells. Cell $c$ covers $[t^c_0, t^c_1]$ of the ray
(its entry and exit). An object is tested in cell $c$ only when its box
entry $t_e = \max(t_{\text{near}}, t_{\min})$ lies in

$$
W_c = [t^c_0 - \varepsilon,\ t^c_1 + \varepsilon],\qquad
\varepsilon = \frac{0.005\, \min_a s_a}{\lVert \mathbf d \rVert},
$$

open-ended below at the first cell and above at the last. The windows
cover the ray, so every entry falls in some $W_c$, and the cell holding
the entry point lists the object because $\varepsilon$ (half a percent of
a cell) is below the listing pad $p_c$: rounding at a cell face can make
an object be tested in two neighbouring cells (the same hit twice), never
in none (`every_box_a_ray_crosses_is_tested`). A hit is kept when
$t < t_{\text{best}}$ or $t = t_{\text{best}}$ with a lower index. The
walk stops after the cell with $t^c_1 > t_{\text{best}}$: an object whose
entry is in a later cell has $t_e \ge t^c_1 - \varepsilon$, and its hit
$t_k \ge t_e$; one with $t_k \le t_{\text{best}}$ has
$t_e \le t_{\text{best}} < t^c_1$ and was tested by then. So the walk
returns the minimum of $(t_k, k)$ above
(`the_walk_finds_the_nearest_hit_like_a_loop_over_every_object`,
`the_broad_phase_finds_the_hits_of_the_loop_over_every_object`, and on
the GPU `gpu_traces_a_brick_pile_like_the_cpu`: 1,000 bricks, 50,000 rays,
all exact).

Primary rays do not use per-tile cones (each 8x8 tile's cone against
each object's bounding ball, a bitmask per tile): that work grows with
tiles times objects, and the grid walk measured as fast at 32 objects.

## 7. Unloaded fallback

`trace_level` reports a run of `UNLOADED` chunks (not at the coarsest
level) as $[a, b]$: $a$ the entry of the first unloaded chunk, $b$ the
entry of the first loaded chunk after it, or $\min(t_e, t_1)$ if the walk
ends inside the run (`trace.wgsl`). The loop
then traces $[a + \epsilon_L, b + \epsilon_L]$ with `floor` $= L + 1$ and
drops back to `min_level` at `resume`. Nested runs keep the smallest
`resume`. Each run costs two level switches.

**Equivalent definition.** Let $\Lambda(\mathbf p, t)$ be the finest level
$\ge$ `min_level` whose window contains $\mathbf p$, with $r_\Lambda \ge t$,
and whose chunk at $\mathbf p$ is loaded, with the coarsest level accepted
even when unloaded (`sample_level`, `raycast/levels.rs`). Then the trace
returns the smallest $t \in [t_{\min}, t_{\max}]$ at which
$\mathbf p(t)$ lies in a solid voxel of level $\Lambda(\mathbf p(t), t)$,
up to the boundary steps $\epsilon_L$. The brute-force stepper is built on
exactly this definition (`sample`, `raycast/tests.rs`).

## 8. The solid-top clip

For level $L$ let $R_L$ be one past the highest absolute chunk row of the
window holding a chunk that is not `EMPTY` (`solid_top_row`,
`crates/lithium-render/src/gpu_world.rs`; if every chunk is empty,
$R_L$ is the window's bottom row), and
$Y_L = R_L \cdot 4 \cdot 2^L - y_{\text{render}}$ in render-relative metres
(`gpu_world.rs`). For $d_y > 0$,

$$
t_{\text{top}} = \frac{Y_L - o_y}{d_y}, \qquad t > t_{\text{top}} \Rightarrow p_y(t) > Y_L .
$$

Every chunk above $Y_L$ in that level is `EMPTY` (unloaded counts as not
empty, because the walk must see it to fall back), so on
$(t_{\text{top}}, t_{\text{exit}}]$ the chunk walk could only step through
empty chunks and return a miss. Ending it at
$t_{\text{dda}} = \min(t_{\text{exit}}, t_{\text{top}} + \epsilon_L)$ and
continuing at $t_{\text{exit}} + \epsilon_L$ changes no hit
(`trace.wgsl`). If $t > t_{\text{dda}}$ the level is skipped
outright.

## 9. Secondary-ray segments

`trace_secondary_world` (`secondary.wgsl`) traces a ray from a
hit at level $L$ in segments. With first-segment length $S$ voxels
($S = 160$ for sun, bounce and bounce shadow, `secondary.wgsl`,
`lighting.wgsl`; shorter first segments let the coarse any-rule seal
canopies),
segment $k$ is traced with `min_level` $L + k$ over

$$
[t_k, t_{k+1}),\qquad t_k = S\,h_L\,(2^k - 1),
$$

so its length $S h_L 2^k = S h_{L+k}$ is exactly $S$ voxels of its own
level. The coarsest level's segment runs to $t_{\max}$. The ray starts
$0.02\,h_L$ off the surface along the normal (`SPAWN_OFFSET_VOXELS`,
`secondary.wgsl`). Because each segment's `min_level` is at least $L$,
no part of a secondary ray reads a level finer than its origin's
(§6 of [traversal.md](traversal.md#6-secondary-rays-start-at-the-hits-level)).

## 10. The beam pre-pass

**Cone.** For an $8 \times 8$ tile, let $\mathbf u_{00}, \mathbf u_{10},
\mathbf u_{01}, \mathbf u_{11}$ be the unit directions through the centres
of its corner pixels (`camera_ray_dir`, `frame.wgsl`; primary rays
use pixel centres, no jitter). Then (`beam.wgsl`)

$$
\hat{\mathbf a} = \frac{\sum \mathbf u_{ij}}{\lVert \sum \mathbf u_{ij} \rVert},\qquad
\sin\alpha = \max_{ij} \lVert \hat{\mathbf a} \times \mathbf u_{ij} \rVert + 10^{-5},\qquad
\cos\alpha = \max\!\big(\sqrt{1 - \sin^2\alpha},\ 10^{-3}\big).
$$

The rays through the tile's pixel centres are positive combinations of the
corner rays (a pinhole camera maps the tile's convex pixel quadrilateral
to the convex cone they span). A circular cone of half-angle
$\alpha < 90^\circ$ is convex and contains the four corner rays, so it
contains every pixel ray of the tile.

**Segment box.** A march step covers axial distances $[s, s_1]$ with
$s_1 = s + \ell \cdot 8\,h_{L_f}$, where $\ell \in \{1, 2, 4\}$ bricks and
$L_f$ is the finest level whose distance reaches $s$ (`beam.wgsl`).
With $\mathbf a_0 = \mathbf o + s\hat{\mathbf a}$,
$\mathbf a_1 = \mathbf o + s_1\hat{\mathbf a}$ and
$\rho = s_1 \tan\alpha + 10^{-3}$, the box is

$$
B = \big[\min(\mathbf a_0, \mathbf a_1) - \rho,\ \max(\mathbf a_0, \mathbf a_1) + \rho\big].
$$

*Claim 1: every point of a cone ray with axial coordinate
$\zeta \in [s, s_1]$ lies in $B$.* Such a point is
$\mathbf o + \zeta\hat{\mathbf a} + \mathbf q$ with
$\mathbf q \perp \hat{\mathbf a}$ and
$\lVert\mathbf q\rVert = \zeta\tan\theta \le s_1\tan\alpha < \rho$. The
first term lies on the segment $[\mathbf a_0, \mathbf a_1]$ and each
component of $\mathbf q$ is at most $\lVert\mathbf q\rVert$.

*Claim 2: such a point has ray parameter $t \in [s, s_1/\cos\alpha]$.* A
unit ray at angle $\theta \le \alpha$ to the axis has $\zeta = t\cos\theta$,
so $t = \zeta/\cos\theta \in [\zeta, \zeta/\cos\alpha]$.

**Level set tested** (`beam_blocked`, `beam.wgsl`). By §7 the tracer
reads point $\mathbf p$ at parameter $t$ from $\Lambda(\mathbf p, t)$.
For $\mathbf p \in B$ and $t \in [t_{lo}, t_{hi}] = [s, s_1/\cos\alpha]$,
$\Lambda$ is never finer than the first level with $r_L \ge t_{lo}$, and
never coarser than the first level $L^\ast$ whose window contains all of
$B$ with $r_{L^\ast} \ge t_{hi}$ (if $L^\ast$'s chunk is unloaded the test
already counts it as blocked). `beam_blocked` tests exactly these levels.

**Per-level test** (`beam_level_blocked`, `beam.wgsl`): the box,
clipped to the window, is mapped to voxel and chunk ranges. `EMPTY`
chunks, and `UNLOADED` at the coarsest level, are clear; `UNLOADED` at
other levels and uniform chunks are blocked; a box spanning 2 or more
chunks on an axis is blocked (`BEAM_MAX_SPAN`); otherwise the chunk's brick
mask over the box (brick granularity), or each overlapped brick's voxel
mask over the box (voxel granularity, uniform bricks blocked), decides,
using the slice masks of
[world-model-math §3](world-model-math.md#3-occupancy-masks). Every
approximation answers "blocked" when unsure.

**Conservativeness.** The march returns the start $s$ of the first
blocked segment at voxel granularity (or $s$ after 48 tests). Every
earlier segment was clear, so by Claims 1 and 2 no cone ray reads a solid
voxel at axial coordinate below $s$. A ray's first hit therefore has
$\zeta \ge s$ and $t \ge \zeta \ge s$. The march also returns $+\infty$
when the segment box lies wholly outside the coarsest window (windows are
convex and contain the camera, so the rays have left the world) or when
every ray climbs ($\hat a_y > \sin\alpha$) and the box is above every
level's $Y_L$ (§8).

**Policy** (`beam_march`, `beam.wgsl`): $\ell$ starts at 1, doubles
after a clear test up to 4, halves after a blocked one; a blocked 1-brick
test switches to voxel granularity, which then stays on with 1-brick
segments; a blocked voxel test ends the march.

**Primary margin** (`primary.wgsl`):

$$
t_{\text{skip}} = \max\big(s\,(1 - 10^{-4}) - 2 \times 10^{-3},\ 0\big),
$$

against rounding between the box tests and the tracer's cell exits.

## 11. Why the restart is bit-identical

Under `TRACE_RESTART` the chunk walk computes crossings from the cell
alone (`trace.wgsl`). With
$F_a = 64[\varsigma_a > 0]$ and $N_a = 64 - F_a$:

$$
T_a(\mathbf c) = (64c_a + F_a - o'_a)\,\mathrm{inv}_a,\qquad
t_e^{\text{restart}}(\mathbf c) = \max\Big(t_0,\ \max_a\,(64c_a + N_a - o'_a)\,\mathrm{inv}_a\Big)
$$

(`trace.wgsl`). In the full walk, a step on axis $a$ from
$\mathbf c - \varsigma_a\mathbf e_a$ enters $\mathbf c$ at
$T_a(\mathbf c - \varsigma_a \mathbf e_a) = (64c_a - 64\varsigma_a + F_a -
o'_a)\,\mathrm{inv}_a$. For $\varsigma_a = +1$ the bracket is
$64c_a + 0 = 64c_a + N_a$; for $\varsigma_a = -1$ it is $64c_a + 64 =
64c_a + N_a$. These are integers below $2^{24}$, exact in `f32`, so both
walks evaluate the same float expression and get the same bits. The axis
the full walk stepped on is the one whose entry plane is latest (§5), which
is the maximum the restart takes. From that cell on both walks compute
identical crossings, so every later $t$, cell and hit agree. The first
cell's normal is unknown in the restart and is recovered by the entry-face
rule of §5, which agrees except at exact ties.

**Descend-skip.** A chunk or brick whose exit $t_x$ is below
$t_{\text{skip}}$ is not entered (`trace.wgsl`). Any
hit inside it would have $t \le t_x < t_{\text{skip}} \le s$, which §10
rules out.

## 12. Chebyshev jumps

Implemented in `jump_empty_cube` (`trace.wgsl`) and its CPU twin in
`raycast/walk.rs` (distance field in
`crates/lithium-core/src/raycast/distance.rs`).

**The field.** For every cell $\mathbf c$ of a level window, over window
coordinates (never across the toroidal wrap),

$$
k(\mathbf c) = \min_{\mathbf c' :\ \text{ref}(\mathbf c') \ne \texttt{EMPTY}}\ \lVert \mathbf c - \mathbf c' \rVert_\infty ,
$$

with `UNLOADED` counted as not empty (§7, §8). If $k(\mathbf c) \ge 2$,
every window cell of the cube $Q = [\mathbf c - (k-1)\mathbf 1,\ \mathbf c +
(k-1)\mathbf 1]$ is `EMPTY`. The field is computed exactly by repeated
$3 \times 3 \times 3$ dilation of the occupied set: with $O_0$ the occupied
cells and $O_{j} = O_{j-1} \oplus [-1,1]^3$, a cell is at distance $j$ iff
it is in $O_j \setminus O_{j-1}$, because the $L_\infty$ ball of radius $j$
is the $j$-fold Minkowski sum of the unit cube. Each dilation is separable
(one bit row per window $(y, z)$: shifts along $x$, ORs of the $y$ and $z$
neighbour rows); a dilation visits only the rows not yet fully covered,
since a full row dilates to itself (31-wide cube field: 68 µs,
`field_timing`). `distance_field_matches_brute_force`
checks it against the definition on 300 random windows. The GPU mirror
stores $k$ in the `EMPTY` entries of the uploaded table as
`REF_EMPTY_FAR` $| \, k$ for $k \ge 2$ (`gpu_table_entry`,
`gpu_world.rs`), recomputed whenever a table is uploaded and the set of
`EMPTY` cells or the origin changed (`LevelDistances::update`; for an
unmoved window `LevelDistances::update_slots` rereads only the occupancy
rows holding a changed slot, `slot_updates_match_a_full_update`). After a
window step, or a change that only emptied cells, the uploaded $k$ may
for a frame or two be a lower bound $k' \le k$
([streaming-math §2.2a](streaming-math.md#22a-table-uploads-after-a-move-or-an-insert)):
the cube of half-width $k' - 1$ lies inside the exact one, so it is empty
too and the jump below stays sound, only shorter.

**Where the walk leaves $Q$.** Write the crossing values the chunk walk
would use on axis $a$ from the current state as a sequence
$T_a(0), T_a(1), \dots$ with $T_a(0)$ the current `t_next`:

$$
\text{accumulating:}\quad T_a(j+1) = \operatorname{fl}\big(T_a(j) + \delta_a\big),
\qquad
\text{\texttt{TRACE\_RESTART}:}\quad T_a(j) = \operatorname{fl}\Big(\big(64(c_a + \varsigma_a j) + F_a - o'_a\big)\,\mathrm{inv}_a\Big).
$$

Each sequence is strictly increasing ($\delta_a = 64/|d'_a| \ge 4/|\mathbf d|$
is never lost to rounding at the $t$ magnitudes of a window), and the step
rule of §2 takes crossings in lexicographic order of $(T_a(j), a)$: the
smallest value first, ties x, then y, then z. The walk's $j$-th step on axis
$a$ moves it to $c_a + \varsigma_a(j+1)$, so it is inside $Q$ until some
axis takes its $k$-th step. The exit crossing is therefore

$$
X = \min_{\text{lex}}\ \big(T_a(k-1),\ a\big),\qquad
n_a = \big|\{\, j \ge 0 : (T_a(j), a) \le_{\text{lex}} X \,\}\big| ,
$$

where $n_a$ is the number of steps axis $a$ has taken when the walk enters
the cell after $X$ ($n_{a_X} = k$, $n_a < k$ otherwise). The new state is

$$
\mathbf c \leftarrow \mathbf c + \boldsymbol\varsigma \odot \mathbf n,\quad
T_a \leftarrow T_a(n_a),\quad
t_e \leftarrow T_{a_X}(k-1),\quad
\mathbf n_{\text{face}} \leftarrow -\varsigma_{a_X}\mathbf e_{a_X}.
$$

Both are computed with the walk's own float operations (the same additions
in the same order, or the same closed form), so they are bit for bit the
values the step-by-step walk holds at that cell. Every cell the jump skips
is `EMPTY` inside the window, where the walk only steps. If the walk would
have left the window or passed $t_1$ inside $Q$, the jumped state is
outside the window or past $t_1$ too (each $T_a$ and $c_a$ is monotone), so
the level trace ends with a miss either way; a jump never happens inside
an unloaded run (an `EMPTY` cell ends the run first). The only
difference is the iteration count: a jump counts as one step. Cost: $k-1$
vector additions (accumulating; none under `TRACE_RESTART`) plus at most
$k$ iterations of the counting loop.

## 13. Per-chunk tight brick bounds

Implemented in `trace_chunk` with `TRACE_BOXES` (`trace.wgsl`),
`trace_chunk_in_box` (`raycast/walk.rs`), and `BrickBox`
(`crates/lithium-core/src/raycast/bounds.rs`). For a
mixed chunk let $[\mathbf b^{lo}, \mathbf b^{hi}]$ be the box of its
non-empty bricks. It follows from the brick mask: $b^{lo}_z, b^{hi}_z$ are
the first and last non-zero words, and with $U = \bigvee_z W_z$ the $y$
range is the non-zero bytes of $U$ and the $x$ range the set bits of the OR
of its bytes. Six 3-bit values fit in one `u32` per chunk pool slot
(`chunk_boxes`, written with every chunk upload).

Per axis let $f_a$ and $\ell_a$ be the box's first and last cell in the
walk's direction ($f_a = b^{lo}_a$, $\ell_a = b^{hi}_a$ if $\varsigma_a >
0$, the other way round otherwise). A cell is **before** the box iff
$(c_a - f_a)\varsigma_a < 0$ for some $a$, and **past** it iff
$(c_a - \ell_a)\varsigma_a > 0$ for some $a$. Cells before or past the box
are outside it and so `EMPTY`; the plain walk only steps through them.
The clipped walk

1. ends at once if the start cell is past the box;
2. steps over the cells before the box with the walk's own step (§2), but
   without the mask read and without counting an iteration, ending if a
   step goes past the box or $t_e > t_1$;
3. walks the rest as before, ending at the first cell past the box
   instead of at the chunk edge.

Each $c_a$ only moves in the direction $\varsigma_a$, so once past the box
on an axis the walk stays past it: no later cell is in the box, and the
plain walk would find nothing more in this chunk. The cells, $\mathbf T$,
$t_e$ and normals of every cell the clipped walk reads equal the plain
walk's, so the hit is bit-identical.

A conservative slab test against the padded box (skip the chunk when the
ray misses it) is not used: it cost more in both passes than it saved.

## 14. Iteration accounting and caps

Every cell visited by any of the three walks adds one to the step count
(`*it += 1u` in each walk), so for a ray

$$
I = N_{\text{chunk}} + N_{\text{brick}} + N_{\text{voxel}}\ (+\ \text{object walks}).
$$

That is what `--debug-view iterations` shows and what `--bench` reports
per pixel. The exact skips count only what they read: the
brick cells a tight box steps over are not counted, and a Chebyshev jump
counts as one chunk step (§12, §13), so the same hit can report fewer
iterations in a pass that takes the skips. When objects exist, the winning hit (world or object) carries
the world walk's steps plus the object walks', on both tracers. A straight line through an $n \times n \times n$ grid visits at
most $3n - 2$ cells (each step changes one coordinate by one, at most
$n - 1$ times per axis), and through a $D_x \times D_y \times D_z$ window
at most $D_x + D_y + D_z - 2$.

| Cap | Value | Bound it covers |
|---|---|---|
| `MAX_VOXEL_STEPS`, `MAX_BRICK_STEPS` | 24 | $3 \cdot 8 - 2 = 22$ |
| `MAX_CHUNK_STEPS` | 96 | $32 + 12 + 32 - 2 = 74$ for the default window |
| `MAX_LEVEL_SWITCHES` | 16 | one per level ($\le 6$) plus two per unloaded run |
| `MAX_TOTAL_ITERATIONS` | 4096 | runaway rays: reported as a miss with $I = 4096$ |

**Invariant for custom windows.** If $D_x + D_y + D_z - 2 > 96$, a long
diagonal ray would stop its chunk walk early and the level loop would jump
to the level's exit, skipping geometry in between. `WorldConfig::validate`
therefore rejects any level with $D_x + D_y + D_z >$ `MAX_WINDOW_DIM_SUM`
$= 98$ (`ConfigError::WindowTooLarge`), and `World::new` refuses such a
config. A larger window needs the cap raised on both sides
(`raycast.rs` and `common.wgsl`).

**Measured:** primary iterations per pixel drop from 79.2 without the
beam to 41.2 with it at the default camera. Per-tier breakdown at the
default view: sky rays average 63 chunk, 43 brick and 5 voxel steps;
level 0 hits average 7, 40 and 32. The 40 brick steps of level 0 hits
are the target of §13.

## 15. Constants

| Constant | Value | Rust | WGSL |
|---|---|---|---|
| `MAX_LEVEL_SWITCHES` | 16 | `raycast.rs` | `common.wgsl` |
| `MAX_CHUNK_STEPS` | 96 | `raycast.rs` | `common.wgsl` |
| `MAX_BRICK_STEPS`, `MAX_VOXEL_STEPS` | 24 | `raycast.rs` | `common.wgsl` |
| `MAX_TOTAL_ITERATIONS` | 4096 | `raycast.rs` | `common.wgsl` |
| `LEVEL_SWITCH_EPS_VOXELS` | $10^{-3}$ | `raycast.rs` | `common.wgsl` |
| `MIN_DIR_COMPONENT` | $10^{-20}$ | `raycast.rs` | `common.wgsl` |
| `BEAM_TILE` | 8 px | `passes/beam.rs` | `beam.wgsl` |
| `BEAM_MAX_STEPS` | 48 | - | `beam.wgsl` |
| `BEAM_MAX_LEN` | 4 bricks | - | `beam.wgsl` |
| `BEAM_MAX_SPAN` | 2 chunks | - | `beam.wgsl` |
| beam margin | $10^{-4} s + 2$ mm | - | `primary.wgsl` |
| `SPAWN_OFFSET_VOXELS` | 0.02 | - | `secondary.wgsl` |
| first-segment voxels: sun, bounce, bounce shadow | 160 each | - | `secondary.wgsl`, `lighting.wgsl` |
| infinite trace distance on the GPU | $10^{30}$ | `gpu_world/uniform.rs` (`INFINITE_DISTANCE`) | - |
| `INF` (no hit) | $3 \times 10^{38}$ | - | `common.wgsl` |
| `REF_EMPTY_FAR` (GPU tables: `EMPTY` at distance $k \ge 2$) | `0xC000_0000` $\mid k$ | `gpu_world.rs` (`REF_EMPTY_FAR`, `gpu_table_entry`) | `common.wgsl` |
| `MAX_CHUNK_DISTANCE` | 255 | `raycast/distance.rs` | - |
| packed brick box | `lo.xyz, hi.xyz`, 3 bits each from bit 0 | `raycast/bounds.rs` (`pack_brick_box`) | `trace.wgsl` (`unpack_box_lo`, `unpack_box_hi`) |

## 16. Tests

| Test | Where | Checks |
|---|---|---|
| `raycast_matches_brute_force_single_level`, `raycast_matches_brute_force_two_levels` | `crates/lithium-core/src/raycast/tests.rs` | DDA against a stepper of $0.01$ level 0 voxels with 40-step bisection; same voxel and level, $t$ within $10^{-3}$ voxel; corner clips and edge ties classified |
| `unloaded_chunks_fall_back_to_the_coarser_level` | same | §7 |
| `ray_starting_inside_solid_hits_at_t_min` | same | §5 normals and $t = t_{\min}$ |
| `min_level_skips_finer_levels` | same | `min_level` |
| `iterations_are_reported_and_misses_are_cheap` | same | §14 |
| `gpu_trace_matches_cpu_raycast` | `crates/lithium-render/tests/gpu_trace.rs` | GPU against CPU, 50,000 rays, two worlds, two render origins (GPU, `--ignored`) |
| `gpu_traces_objects_like_the_cpu` | `gpu_trace.rs` | object path |
| `restarted_traces_are_bit_identical` | `gpu_trace.rs` | §11 |
| `beam_prepass_keeps_frames_identical` | `gpu_trace.rs` | §10-§11 on whole frames |
| `lithium --offscreen --beam-check --camera CAM` | app | G-buffer bits and image bytes with and without the beam |
| `exact_skips_keep_hits_bit_identical`, `chebyshev_jumps_keep_hits_bit_identical`, `surface_chunks_skip_the_air_above_their_box` | `raycast/tests.rs` | §12-§13 on the CPU: every combination of boxes and jumps gives the plain walk's hits bit for bit (`t` bits, voxel, normal, material, level) with no more iterations, on one-level, two-level and sparse worlds |
| `box_matches_brute_force_on_random_masks` | `raycast/bounds.rs` | §13 box from the mask |
| `distance_field_matches_brute_force`, `level_rows_match_the_generic_rows`, `window_slots_match_slot_of`, `level_field_reads_the_toroidal_table` | `raycast/distance.rs` | §12 field against the definition, over window coordinates |
| `gpu_tables_carry_exact_chunk_distances` | `gpu_world/upload/tests.rs` | §12 encoding in the uploaded tables |
| `exact_skips_keep_traces_bit_identical` | `crates/lithium-render/tests/gpu_trace.rs` | §12-§13 on the GPU: boxes, jumps and both against the plain walk, accumulating and `TRACE_RESTART`, on four worlds (GPU, `--ignored`) |
| `tracing_through_translucent_matches_brute_force`, `uniform_water_is_crossed_whole`, `exact_skips_keep_translucent_traces_identical`, `liquids_are_not_solid_glass_is`, `a_grazing_ray_under_a_surface_crosses_the_runs` | `crates/lithium-core/src/raycast/tests_translucent.rs` | §5a on the CPU: the first opaque hit behind water and glass and the path inside them against a stepper; a uniform chunk crossed whole; boxes and jumps exact with the flag; a grazing ray through a long run of water voxels reaches the wall |
| `gpu_trace_matches_cpu_raycast`, `gpu_traces_objects_like_the_cpu` (water and glass worlds) | `gpu_trace.rs` | §5a on the GPU: the translucent pipeline stopping at and crossing translucent voxels against the CPU |
| `ray_query_backend_matches_cpu_within_tolerance` | `gpu_trace.rs` | §17: the ray-query backend against the CPU within its tolerance on five worlds; skipped without hardware ray queries (GPU, `--ignored`) |
| `slot_coords_invert_slot_of`, `diff_queues_changed_cells_and_chunk_marks_follow_the_built_cell`, `one_aabb_per_non_empty_brick_clamped_to_its_voxels` | `lithium-render/src/accel/{cells,gather}.rs` | §17's structures: which cells rebuild, the AABBs of a chunk |

## 17. The ray-query backend

`trace_rq.wgsl` keeps the level loop of §4 and replaces each
level segment's chunk walk by one hardware query over $[t, t_{dda}]$ of
that level's instances (mask $2^l$). For a candidate AABB of chunk $c$,
brick $b$ (box $[\mathbf{lo}, \mathbf{hi}]$ in level-local voxels: the
brick cell, the hardware tested the tighter box of its solid voxels):

$$t_e = \max\Big(t,\ \max_i \min(a_i, b_i)\Big),\quad
t_x = \min\Big(t_{best},\ \min_i \max(a_i, b_i)\Big),\quad
a_i = \frac{lo_i - o_i}{d_i},\ b_i = \frac{hi_i - o_i}{d_i}$$

(§6), and the brick walk of §2 runs from $t_e$ with an unknown entry
normal (§5's entry-face rule derives it at the hit). A hit $t_h \le
t_{best}$ is committed and becomes $t_{best}$, which the hardware uses
to cull later candidates. The result is the nearest hit of the segment,
as the walk's, but $t_e$ is a slab entry where the compute walk
accumulates $t$ along the chunk and brick walks, so the two differ by
rounding; a crossing ray continues the voxel walk through translucent
voxels where the compute walk restarts at the crossed cell's exit plus
`CROSS_RESUME` (§5a), and a ray that grazes a brick box within float
noise may not be reported by the hardware box test at all.

**Crossing order.** §5a's $\lambda_c$ depends on $r_c$, the run's path
before crossing $c$, so the crossings must be added in increasing $t$;
the hardware reports candidates in an order of its own (on Metal often
not front to back: summing them as reported lost up to 20 % of the
optical depth). When the first walk crossed anything, the
crossing pass re-runs the query over $[t, \min(t_{best}, t_{unloaded})]$
in rounds. A candidate's key is $(t_e, \text{instance}, \text{primitive})$,
ordered lexicographically (a total order: two boxes can share $t_e$ only
when the ray runs along their common face); round $k$ keeps the
`RQ_ORDER_K` $= 4$ smallest keys greater than the last key round $k-1$
walked, then walks those candidates in key order, accumulating. The
query's $t_{min}$ is the last walked $t_e$, so each round sees fewer
candidates. Bricks of one level are disjoint boxes, so their crossing
intervals are disjoint and key order is $t$ order. At most
`RQ_ORDER_ROUNDS` $= 64$ rounds (256 candidates) are taken.

**Tolerance** (`ray_query_backend_matches_cpu_within_tolerance`,
`gpu_trace.rs`): a ray matches when both miss, or both hit the same
voxel, level, material and object with

$$\frac{|t_{cpu} - t_{rq}|}{v_L}\,|\mathbf{d}\cdot\mathbf{n}| \le 10^{-2}$$

($v_L$ the hit level's voxel edge, $\mathbf{n}$ the entered face; §16's
$10^{-3}$ widened tenfold), or both hit at an edge tie (§16), and for a
crossing ray when the path and optical depth agree within the same
widened tolerance. At least 99.9 % of the rays must match; the others are
listed. Measured on desktop Vulkan (50,000 rays, five worlds, two render
origins each): every ray of the random, open-sky, water-and-glass
(stopping) and object worlds matches, all but one within $10^{-3}$
voxel; crossing water and glass, 2 rays of 50,000 hit the right voxel
0.016 voxel late. On Apple Silicon (Metal): without crossing order, 140
of 7,554 crossing rays had their optical depth up to 20 % low; with it,
every ray of every world matches at both render origins (max $t$ error
$1.3 \cdot 10^{-4}$ voxel).

## Read next

- [traversal.md](traversal.md): the high-level page for this system.
- [world-model-math.md](world-model-math.md): masks, references and
  toroidal slots the walks read.
- [lighting-math.md](lighting-math.md): how secondary rays are sampled.
- [objects-physics-math.md](objects-physics-math.md): object space and the
  object trace.
- [README.md](README.md): all systems.
