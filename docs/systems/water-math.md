# Water: the maths

Formulas, algorithms, bounds, constants and tests for the water
simulation and water rendering described in [water.md](water.md).

The column-and-body water core is the engine's water simulation: §21
to §38 describe its units, scene harness, bodies, columns, hand-offs,
streams, pressure, lips and still bakes, consumers, drawing, spray,
scheduling, rest and drying; §39 and §39a describe the sea. §1 (units and
state), §9 (the ledger), §12 (coarse levels), §13 (porous ground), §14
(still water's surface and waves), §15 (optics), §16 (buoyancy, drag and
flow), §17 (objects and blasts) and §18 (constants) cover the shared
ground. Water enters only from terrain generation or explicit commands
(no implicit springs or sinks).

## Contents

0. [Notation](#0-notation)
1. [Units, mass and state](#1-units-mass-and-state)
9. [Mass conservation and the ledger](#9-mass-conservation-and-the-ledger)
12. [The coarse-level water rule](#12-the-coarse-level-water-rule)
13. [Porous ground and the absorbed budget](#13-porous-ground-and-the-absorbed-budget)
14. [Rendering: still surfaces, spray, waves](#14-rendering-still-surfaces-spray-waves)
15. [Optics](#15-optics)
    - [15a. Foam](#15a-foam)
    - [15b. Under water: depth](#15b-under-water-depth)
    - [15c. Caustics](#15c-caustics)
    - [15d. Water met by a second ray](#15d-water-met-by-a-second-ray)
16. [Buoyancy, drag and flow](#16-buoyancy-drag-and-flow)
17. [Objects and blasts](#17-objects-and-blasts)
18. [Constants](#18-constants)
19. [Cost](#19-cost)
20. [Tests](#20-tests)
21. [The water core: units and the scene harness](#21-the-water-core-units-and-the-scene-harness)
22. [The water core: bodies](#22-the-water-core-bodies)
23. [The water core: columns](#23-the-water-core-columns)
24. [The water core: hand-offs and settling](#24-the-water-core-hand-offs-and-settling)
25. [The water core: fall streams and impulses](#25-the-water-core-fall-streams-and-impulses)
26. [The water core: flooded passages and pressure](#26-the-water-core-flooded-passages-and-pressure)
27. [The water core: lips, rivers and still bakes](#27-the-water-core-lips-rivers-and-still-bakes)
28. [The water core: consumers](#28-the-water-core-consumers)
29. [The water core: drawing columns and streams](#29-the-water-core-drawing-columns-and-streams)
30. [The water core: presentation events, GPU drops, edges, rings and waves](#30-the-water-core-presentation-events-gpu-drops-edges-rings-and-waves)
31. [The water core: scheduling and budgets](#31-the-water-core-scheduling-and-budgets)
33. [The water core: bounded refreshes, seas and the frontier](#33-the-water-core-bounded-refreshes-seas-and-the-frontier)
34. [The water core: falls off lips and ledges](#34-the-water-core-falls-off-lips-and-ledges)
35. [Surface solidification](#35-surface-solidification)
36. [The water core: rest on gentle ground](#36-the-water-core-rest-on-gentle-ground)
    - [36b. A sea's frontier](#36b-a-seas-frontier)
37. [Derived body-link and CFL caches](#37-derived-body-link-and-cfl-caches)
38. [Stray water dries](#38-stray-water-dries)
39. [The sea](#39-the-sea)
    - [39a. The sea at a place](#39a-the-sea-at-a-place)

## 0. Notation

| Symbol | Meaning | Unit or value |
|---|---|---|
| $F$ | fill of one full voxel | 1024 (Q10) |
| $l$ | voxel edge | 1/16 m |
| $\rho_w$ | water density | 1000 kg/m³ |
| $g$ | gravity | 9.81 m/s² |
| $h$ | head above an outlet | m |
| $C_d$ | discharge coefficient | 0.6 |

## 1. Units, mass and state

- All water is integer fill: $F = 1024$ fill units a voxel (`FILL`), so
  every transfer between bodies, columns, streams and the ledger is
  exact (§9). A full voxel of water weighs $\rho_w l^3 = 0.244$ kg.
- The simulation's state is the core's: the bodies (ids, levels, seeds,
  the still water per chunk as pieces), the columns (every tile's spans
  and faces, the body links, the solver's counters), the fall streams'
  delay lines, the water parked at the window's edge, the still bakes,
  the objects in the water and the absorbed budget (`WaterRecord`,
  water.md "Saves and determinism"). Its digest folds into
  `World::sim_hash`. Foam, spray, ripples, white rings, the flow
  snapshot, the height and fall pages and the sea's fields are derived
  or presentation.

## 9. Mass conservation and the ledger

All water is integer fill units:

$$
Q = F N_w + \sum_b \beta_b + C + S,
$$

with $N_w$ the world's `WATER` voxels (a body writes every layer its
level is inside of whole, §22), $\beta_b$ each body's balance (its
volume less its written voxels), $C$ the columns' fill and $S$ the
fall streams' water in flight (`WaterCore::fill`). Every creation or
destruction outside a transfer is a ledger entry (`Ledger`:
`evaporated`, `commands`, `sea`, `basins`, `soaked`, `reactions`,
`displaced`, `parked`; positive when water left), so

$$
Q(t) + L(t) = Q(0) + L(0)
$$

exactly. A placement's displaced water is a transfer, not an
entry: a solid a command writes into a body keeps the body's volume and
raises its level (§22), displaced from the journal, so it is counted
once (`a_wall_laid_into_a_v2_pond_raises_it_once` in
`tests/water_place.rs`); only a sealed body full to its ceiling books
what it cannot hold to `displaced`. `soaked` is water porous ground
took out of the world. Tests check equality, not tolerance: the scene
harness's drift (§21), a closed box, sand soaking.

## 12. The coarse-level water rule

For the 8 children of a coarse voxel:

$$
\text{coarse} = \begin{cases}
\text{solid, majority solid material} & \text{if any child is a non-liquid solid}\\
\text{WATER} & \text{else if at least 4 children are water}\\
\text{air} & \text{otherwise.}
\end{cases}
$$

A flat surface written by the generator at level $L$ is off by at most
half a coarse voxel; propagated level by level the error adds to
$2^L - 1$ fine voxels, just under one coarse voxel (44 cm at level 3).
The water's writes go to coarse propagation with the tick's other
changes, once a tick (`propagate_changed_in` in the simulation's tick).

## 13. Porous ground and the absorbed budget

- **Soaking.** Column water on porous ground soaks at the rates of
  §28's "Soaking"; stray water drying over porous ground soaks whole
  voxels. The tick's soak $s$ (columns and stray bodies) leaves the
  world into the ledger's `soaked`.
- **No ground stores.** Soaked water is accounted directly in the ledger
  and the absorbed-water budget, without per-region groundwater stores.
- **Absorbed budget.** Each tick $A \leftarrow A + s$. A threshold $T$
  yields one crossing at the tick $A$ goes from $< T$ to $\ge T$;
  spending $x$ sets $A \leftarrow A - \min(x, A)$. $A$ is bookkeeping: it
  is not in the mass sum, and is hashed only when nonzero (worlds that
  soak nothing keep their hashes).

## 14. Rendering: still surfaces, spray, waves

**Moving water** is drawn from height pages and fall pages (§29).

**Still surfaces.** The world's trace still draws a body's part-full top
voxel whole from display level $\lambda \ge 128$ and not at all below
(`liquid_drawn`, `liquid_top`), but wherever the wave maps are
drawn (whenever the world holds water, at the first two levels) the
surface the primary ray meets is the maps' patch, which at level 0
stands at the body's level to the eighth of a voxel the GPU mirrors
(below). Past the maps the flat face is shaded as the waves there would
be (`wave_far`).

**Spray.** The water's drops live on the GPU (§30), flown and drawn by
the spray pass's box kernels.

**Waves.** Still water's surface is a smooth height field over its
columns with a smooth normal, displaced by the FFT ocean at the first two
levels and shaded by it out to level 4.

*The sea.* The drawn sea is the world's (§39: `World::sea`,
the pack's `wind.toml [sea]`, its `SeaParams` taken at the frame's
hold). For wind speed $U$ m/s its significant height is $H_m =
\min(c\,U^p, H_{\max})$ metres, in whole centimetres ($c$ `height_per_ms`, $p$
`height_power`, $H_{\max}$ `height_max_m` $\le 4$; the default pack 0.01325,
2.17, 3.75: 0.14 m at 3 m/s, 3.75 m at a storm's 13.5 m/s, close to a
grown sea's $H \propto U^2$), $H = 16 H_m$ level 0 voxels.
The sea is Froude-scaled: its peak wavelength is $L_p = \max(H_m/s,
0.5)$ m ($s$ `steepness`, the default pack 0.06: 2.4 m calm, 62 m in a
storm), so calm chop and storm swell have the same shape at different
sizes ($\omega_p = \sqrt{2\pi g/L_p}$). The directional wavenumber
spectrum is JONSWAP (Hasselmann et al. 1973) in angular frequency,
$\gamma = 3.3$, spread $D(\theta) \propto \big(\tfrac{1 + \cos\theta}{2}\big)^{s_d}$
around the wind ($s_d$ `spread`, 6), turned to wavenumber by deep-water
dispersion $\omega^2 = g k$:

$$
S(\mathbf k) = \alpha\,\frac{g^2}{\omega^5} e^{-\frac54(\omega_p/\omega)^4}\gamma^{r}\,
D(\theta)\,\frac{g}{2\omega k},\qquad
r = e^{-(\omega-\omega_p)^2/(2\sigma^2\omega_p^2)},\ \sigma = 0.07\ (\omega \le \omega_p),\ 0.09,
$$

with $\alpha$ set on the CPU so the variance is $m_0 = (H_m/4)^2$:
$\alpha = m_0 / (\int S_\omega\,d\omega \int D\,d\theta)$ (`SeaParams::parts`,
core's `sea/spectrum.rs`, both integrals numeric; `ocean_uniform` sends them). A **swell** carries the share $\beta$ (`swell`,
the default pack 0.8) of the variance: the sum of two such spectra, the wind
sea's of height $H\sqrt{1-\beta}$ as above and the swell's of height
$H\sqrt\beta$ with its own steepness $s_s$ (`swell_steepness`, 0.05: a
75 m swell in a storm), $\gamma = 7$ (a narrower band) and spread
$s_d$ = `swell_spread` (48: long, parallel crests), each with its own
$\alpha$. In the 421 m tile the swell lives in a few dozen modes: long,
regular trains that roll across the sea under the wind sea's chop.
Measured over that tile by summing the modes on the CPU
(`a_storms_biggest_swells_stand_over_five_metres`, `water/ocean.rs`),
The default pack's storm, $H = 60$, draws crest-to-trough heights whose
highest hundredth (the biggest of a view's hundred or so swells)
averages 84 voxels, 5.25 m (the test holds it within 80-92). Three cascades $c$ of $N = 256$ modes per side
cover tiles $T_c$ = 160, 1,077 and 6,733 level 0 columns (10, 67.3 and
420.8 m), each keeping only its band of wavelengths, $[0.25, 2)$,
$[2, 16)$ and $[16, T_2]$ m, so no wave is counted twice and the shortest
spans at least two texels. Mode $\mathbf k = 2\pi(n, m)/T_c$ ($n, m \in
[-128, 128)$) has $h_0(\mathbf k) = \boldsymbol\xi\,\sqrt{S(\mathbf k)\,\Delta k^2/4}$,
$\boldsymbol\xi$ a complex standard normal pair from a hash of $(c, n, m)$
and a seed (Box-Muller), and at time $t$

$$
h(\mathbf k, t) = h_0(\mathbf k)\,e^{-i\omega' t} + \overline{h_0(-\mathbf k)}\,e^{i\omega' t},\qquad
\omega' = \tfrac{2\pi}{3600}\Big\lfloor \frac{\sqrt{g k}}{2\pi/3600} \Big\rfloor,
$$

the frequency quantised to whole cycles per hour (Tessendorf 2001), so
the sea is exactly periodic in the hourly wave clock. The transforms
sum $e^{+i\mathbf k\cdot\mathbf x}$, so $h_0(\mathbf k)$ turning by
$e^{-i\omega' t}$ is the wave along $\mathbf k$, downwind, as in §39's
sum. The phase is
$2\pi\,\mathrm{fract}\big(((q t_s) \bmod 3600 + q t_f)/3600\big)$ with $q$
the cycle count, $t_s$ the clock's whole seconds (an exact integer
product) and $t_f$ its fraction. The variance is $\sum_{\mathbf k}
\tfrac12(S(\mathbf k) + S(-\mathbf k))\Delta k^2 = m_0$ up to the bands'
ends (tested within 15 % at 2.3, 8 and 20 voxels). Displacement and its
derivatives are $\mathbf D = i\hat{\mathbf k}h$, $\partial_b D_a = -k_a
k_b h / k$; two real fields share one complex inverse transform ($a +
ib$), three transforms a cascade (radix-2, 256 points in a workgroup's
4 KB). The fields (`assemble`) are the height $\eta$, the displacement
$\lambda\mathbf D$ ($\lambda$ `choppiness`, 1.3) in level 0 voxels and
$J - 1$ with $J = (1 + \lambda D_{x,x})(1 + \lambda D_{z,z}) -
\lambda^2 D_{x,z}^2$, with box mips.

*Per column.* Each level $L$'s **water columns** hold, per column, the
first air layer $y_s$ over the topmost liquid voxel that has air over
it, the liquid depth $d$ under it (level voxels, $\le 255$) and the
openness $o_c$ of each cascade: the share of 8 probes at $y_s - 1$, 1, 6
and 24 m away, that are liquid (outside the traced box: liquid),
quantised to thirds ($0..3$). A wave map's texel holds the surface's
height at its column's low corner (least $x$ and $z$), $\mathbf p = 2^L
\mathbf c$ level 0 columns, by the water of the column itself or,
without any, of the first with open water among the columns before it
along $x$, along $z$ and along both (the same choice from every column
round the corner, so their patches meet):

$$
\eta = \sum_c a\,o_c\,F_c\big(\mathbf p - \mathbf D(\mathbf p)\big),\qquad a = \min\!\big(2^L d / d_f,\ 1\big),
$$

one fixed-point step of the displaced surface ($\mathbf x = \mathbf p_0
+ \mathbf D(\mathbf p_0)$ solved for $\mathbf p_0 \approx \mathbf p -
\mathbf D(\mathbf p)$: sharp crests, broad troughs), each cascade
sampled bilinearly, repeating, at $uv = \mathbf p / T_c + \tfrac{1}{2N}$
(texel $i$ is the sea $i$ texels from the tile's corner and a sampler
has it at $i + \tfrac12$; a box mip keeps that half texel of mip 0), at mip $\log_2(2 v_0 / \tau_c) - \tfrac12
+ L$ ($v_0$ the level 0 voxel, $\tau_c$ the cascade's texel): waves
shorter than about four voxels of the level average out instead of
aliasing. $d_f$ is `shoal_depth_m` in level 0 voxels (3 m). At level 0
the ripple rings add $1.5 \sum s\, e^{-x^2} e^{-\tau/1.2}
\cos(1.6(r - 8\tau))/\sqrt{1 + 2\tau}$ and a river's flow
$\mathbf u$ scrolls $\mathbf p$ by $-16\mathbf u t$. Shoaling caps it:
$\eta \le \kappa\,2^L d$ ($\kappa$ `shoal_ratio`, 0.45; real waves break
near $H/d = 0.78$), $\eta \ge -(2^L d - 2^L)$ (a trough leaves a voxel
of water), and $\lvert\eta\rvert
\le R = \min(H + 1.5 s_{\max}, 64)$ (`wave_reach`; 64 voxels is
`MAX_WAVE_HEIGHT`, the 4 m of `MAX_SEA_HEIGHT_M`). The corner stands at
$h = y_s + \ell + \eta/2^L$ level voxels, $\ell = (q - 256)/256$ at
level 0 where the top voxel is part full ($q$ its level byte, as the GPU
mirrors it: eighths of a voxel) and 0 elsewhere. Corners outside the
level's ring ($[0.85 r_{L-1}, 1.1 r_L]$ from the camera) stay at rest,
and the last level with maps ($L = 1$) brings $\eta$ down to 0 over the
last quarter of its trace distance, $\eta \leftarrow \eta\,
\operatorname{clamp}((r_L - \rho)/(0.25 r_L), 0, 1)$. Foam: $w =
\operatorname{clamp}(4(j_w - (1 + \sum_c a o_c (J_c - 1))), 0, 1)$ times
`whitecaps` where $\eta > 0$, $j_w = 0.6 \operatorname{clamp}((U -
4)/8, 0, 1)$ (none to 4 m/s), and 1 where $\eta$ reaches $0.8$ of its
shoaling cap (breaking); surf $s = \sigma\,\operatorname{clamp}(R/6, 0,
1)\,\operatorname{clamp}(\tfrac12 + \eta_o/R, \tfrac14, 1)\,\max(1 - o_1,
(1 - a)^2)\,(1 - \tfrac12 g)$, $\sigma$ `surf` (1), $\eta_o = \eta/a$
the open sea's height there, $o_1$ the 1 m openness, $g$ a hash of the
column in $[0, 1]$; the texel keeps $\max(w, s)$ in 4 bits. Between the
corners the foam is bilinear, and the surface is white water of foam
$0.9\,\operatorname{smoothstep}(0.3, 0.8, \cdot)$ (lit on its own face,
times `foam_light`, the default pack 3). Crest spray:
$\operatorname{round}(96\,\psi\,\operatorname{clamp}((U - 8)/6, 0, 1))$
samples a frame ($\psi$ `spray`, 1), each a column of level 0 at radius
$512 u^{3/2}$ columns and angle $\pm 0.9$ rad round the view; open water
with foam of 0.4 or more throws 4 drops from its surface at $\mathbf u
(\tfrac13 + \tfrac13\xi) + (0, 16 + 24\xi, 0) + 8\hat{\boldsymbol\xi}$
voxels a second ($\mathbf u$ the wind), living $0.5 + 0.7\xi$ s. The map
is `R32Uint`: $h$ in 1/1024 voxel modulo $2^{26}$ (26 bits; decoded from
the level's origin, so any height a window holds), whether the texel's
own column has open water (1), whether the corner has a height (1), the
foam (4); 0 is no water.

*What is drawn.* Cascade $c$ is sampled at level $L$ only where its own
significant height $H_c = H\sqrt{\int_{\Omega_c} S/\int S}$ ($\Omega_c$
its band's frequencies) is at least $2^L/16$ level 0 voxels and its
longest wave spans four of the level's columns (`wave_bands`; shorter
ones average out in the level's mip). The field pass draws a tile of
$32^2$ texels (a workgroup) when the water columns under it, or the
columns just before it along $x$ and $z$ (its low corners follow them:
the bake tells the next tiles), were baked again since its last draw, or
when it has open water and its level has a cascade or ripple rings to
draw (or had last frame); else the tile keeps what it holds (a calm
level is drawn once, when its water changes). The maps are drawn
whenever the world holds water.

*The surface and its bound.* Over column $\mathbf c$ the surface is the
bilinear patch of its four corners $h_{00}, h_{10}, h_{01}, h_{11}$
(texels $\mathbf c$, $\mathbf c + \hat x$, $\mathbf c + \hat z$,
$\mathbf c + \hat x + \hat z$): $P(u, v) = \operatorname{mix}(
\operatorname{mix}(h_{00}, h_{10}, u), \operatorname{mix}(h_{01}, h_{11},
u), v)$. A pyramid texel of level $l$ bounds the surface over a square
of $2^{l+1}$ columns (`R32Uint`), in eighths of a voxel: the highest
corner $\lceil 8h\rceil / 8$ (16 bits, modulo), how far under it the
lowest of the corners and the columns' flat surfaces $y_s$ lies (14
bits), and whether a column of the square has no open water. (Whole
voxels bound a calm sea's ripples, under a voxel high, no better than
the level's highest crest: a ray then looks at every column under
it.) Level 0's squares of $2 \times 2$ columns read
$3 \times 3$ corners (the field pass computes the row and the line of
texels past its tile for them, 6 % more); each further level joins four
squares.

*The walk* (`wave_hit`; CPU twin `lithium_render::water::walk`, checked
against a ray marched in steps of 0.002 voxel over ponds with waves to
6 voxels). Every primary ray, whatever the world trace hit first, walks
the levels with maps in order, level $L$ over its ring of the view
$[r_{L-1}, r_L]$ cut to where the ray is between the level's highest and
lowest surface (the pyramid's top texel), up to the world hit when that
is not still water. It starts at the level $\lceil \log_2 n\rceil - 1$
whose squares are about as long as the $n$ columns the ray crosses
between those two heights. It descends the pyramid where the ray is neither
over a square's highest corner nor under its lowest, and at a column
with open water takes $g(t) = y(t) - P(u(t), v(t))$ at the column's two
sides and half way: along a ray $g$ is a quadratic, whose first root is
the hit ($g \le 0$ within 0.02 voxel at the entry: on it). A ray that
enters such a column more than 0.02 under its patch from a column
without water has met the water's side (a crest standing beside a bank,
or the body's own side where the world holds liquid). Past the flat
world's water (the first hit, when it is still water) the ray is in a
trough: squares with a dry column are not passed, and in a dry column
the world's voxel there is the hit (the bed, or water under a cover). At
most 160 steps a level (76 at most in the twin's test). The camera
inside a crest sees out of it. A point on a column's side is counted in
the column the ray moves into.

*The normal.* Each corner's slope is the central difference of the
corners beside it, $\partial_x h_{ij} = (h_{i+1,j} - h_{i-1,j})/2$ (a
missing neighbour: the corner itself), and the hit's slope is the
bilinear mix of the four at $(u, v)$; $\hat{\mathbf n} =
\operatorname{normalize}(-\partial_x h, 1, -\partial_z h)$ goes to the
G-buffer (8 more texel reads a water pixel). A point under the flat
surface $y_s$ marks $4 n$ in the albedo's alpha, $n = \lceil 8
\min(d, 8) + 4 \max(d - 8, 0)\rceil$ steps for $d = y_s - y$ voxels
(`TROUGH_ALBEDO_ALPHA`, `trough_steps`: eighths of a voxel, whole ones
showed as bands of shade, quarters past 8 voxels, so the deepest
trough, 64 voxels, is 288 steps and the alpha stays under 2048, where a
half float still holds the foam beside it).

*In a trough* (the CPU side in §39a). The world holds the
still water flat to its rest level, so a trough's air is water voxels.
A camera there is not under water: the app gives the renderer $o$ =
`Sea::trough_over` (metres of the world's water over it, §39a) as
`WaterWaves::over_m`, and where $o > 0$ the primary pass takes the
medium as air, traces with the translucent voxels skipped up to $t =
(o + 0.05 s)/d_y$ ($d_y > 10^{-6}$, $s$ the voxel), then on, and walks
the waves as from the air. What floats in a trough, in the object
pipelines: with $t_f$ the flat water's hit and $t_w$ the waves' (or
none), the objects are traced over $[t_f, t_w)$; a hit at $t_o$ is the
pixel's, marking $n$ = `trough_steps`$(d)$ for $d = 16 \max(-d_y (t_o -
t_f), 0)$ voxels of water over it (from a camera in a trough $d = 16(o
- d_y t_o)$), and the lighting (`load_surface`) raises that pixel's ray
origin by `trough_depth`$(n)$ voxels, to the flat surface, as a
trough's reflection starts. Without objects nothing of this runs.

*Past the maps* (`wave_far`): a hit on flat still water at a level up to
4 that the walk did not replace is shaded as the waves there would be:
$\eta$ as above at the hit point (no rings, no flow), its slope by
forward differences one level column each way as the normal, $\max(-
\eta, 0)$ as the trough's depth and the whitecaps' $w$ as foam. In the
last level's fade the same terms are added times $1 - $ the fade, so
the shading does not change where the surface comes down to rest.

*Light.* The surface is shaded by its own normal: where
$\hat{\mathbf v}' \cdot \hat{\mathbf n} < \epsilon$ ($\hat{\mathbf v}'$
towards the camera, $\epsilon = 0.02$, `WAVE_GRAZE`) the normal becomes
$\operatorname{normalize}(\hat{\mathbf n} + (\epsilon - \hat{\mathbf v}'
\cdot \hat{\mathbf n})\hat{\mathbf v}')$, and a reflection with $r_y <
\epsilon$ is turned up to the horizon, $\operatorname{normalize}(r_x,
\epsilon, r_z)$. The sun on a wave's face: the scattered sun is times
$\operatorname{clamp}((\hat{\mathbf n} \cdot \hat{\mathbf s} +
w)/(\max(s_y, 0) + w), 0, 2.5)$, $w = 0.25$ (`WAVE_SUN_WRAP`; 1 on flat
water). A trough: the ambient, the scattered sun and the reflection are
times $e^{-\beta d}$, $d$ the metres under the flat surface ($\beta$
`trough_shade`, the default pack 1.1 per metre).

*Anchoring.* Nothing needs an origin: a
cascade is sampled at $(\mathbf p \bmod T_c)/T_c$ with $\mathbf p$ an
integer column (exact at any distance), the frequencies are whole
cycles per hour, and the clock wraps hourly ($t_b = 3600\lfloor t/3600
\rfloor$). Rings and the river scroll are measured from the frame's
anchor column and $t_b$; the scroll steps once an hour.

## 15. Optics

Shared lighting formulas are in [lighting-math.md](lighting-math.md).

| Term | Formula | Constants |
|---|---|---|
| Fresnel (Schlick) | $F(\theta) = F_0 + (1-F_0)(1-\cos\theta)^5$, $F_0 = \big(\frac{n_1-n_2}{n_1+n_2}\big)^2$ | $F_0 = 0.020$ |
| Refraction (Snell) | $\hat t = \eta\hat d + (\eta\cos\theta_i - \sqrt k)\,\hat n$, $k = 1 - \eta^2(1-\cos^2\theta_i)$ | every liquid. $\eta = 1/1.33$ from air, $1.33$ from inside; $k<0$ is total internal reflection |
| Extinction (Beer-Lambert) | $T_c(d) = e^{-\sigma_{t,c} d}$, $\sigma_t = \sigma_a + \sigma_s + 16\ln(1/\text{tint})$ | `material_extinction` |
| Surface | $L = F L_{\text{refl}} + (1-F)\big(T(d) L_{\text{refr}} + (1 - T_s(d)) C_{\text{body}} E_{\text{amb}}\big)$ | one reflection, one refraction ray |
| Clarity, depth cutoff | $\sigma_{a,s} \to \sigma_{a,s} / c$; $d \le \min(X / {-t_y}, d_{\max})$ ($X$ a depth below the surface, $t_y$ the transmitted ray's vertical component), and at the limit in water: $L_{\text{refr}} = 0$, $T = e^{-\sigma_t d}$ | liquids, `look.toml` `[water]` `clarity` $c$ (on the GPU palette) and `depth_cutoff_voxels` $X$ (still water seen from above; 0: none) |
| Foam (moving voxels) | $L' = (1-\phi) L + \phi\, C_{\text{foam}} \big(E_{\text{sun}}(\mathbf n) + E_{\text{sky}}(\mathbf n)\big)$ | $\phi$ = foam / 255 (§15a) from the G-buffer albedo's alpha; for $\phi \ge 0.5$, $E_{\text{sun}}$ through one shadow ray from the voxel's face $\mathbf n$ and $E_{\text{sky}}$ the radiance cache's entry for that face (else the secondary sky estimate), the transmitted ray skipped ($L_{\text{refr}} = 0$); below, $E_{\text{sun}}$ unshadowed and $E_{\text{sky}}$ the sky ambient |
| Moving water's depth | $\tau \mathrel{+}= \sigma_t\, \max(t_{\text{hit}} - d_{\text{world}}, 0)$ | on a moving water pixel (albedo alpha $\ge 2$: primary adds 2 to $1 - \phi$), the transmitted ray's length to its hit beyond the world's translucent voxels $d_{\text{world}}$ is column water (the world holds air under a column surface): its optical depth $\sigma_t$ (the surface material's extinction) and its length join $T$ and the path $d$; on any liquid pixel seen from outside, since a still surface's ray can run on under moving water and a wave's crest is air in the world |
| Trough's reflection | $\mathbf o_r \mathrel{+}= \mathbf r\, d\, v_0 / r_y$ for $r_y > 0$, $d$ = `trough_depth`$(n)$ | on a point in a wave's trough (albedo alpha $\ge 4$: primary adds $4n$ for $n$ = `trough_steps` of the world's water over the point, §14, which the waves draw as air), the reflection ray starts where it rises out of that water ($v_0$ the voxel size), so it sees the sky rather than the water the world holds there |
| Sun on the bed | $E_{\text{bed}} = E_{\text{sun}}(1 - F(\theta_{\text{sun}}))\,T(d_{\text{sun}})$ | unrefracted shadow ray |
| Shallow bed (liquids) | $L_{\text{refr}} \leftarrow L_{\text{refr}}\,(1 + s\,e^{-d/1.4\,\text{m}})$ | `shallow` $s$ = 2; from above only |
| Scattered light | $E_{\text{amb}} = E_{\text{sky}}(\hat y) + E_{\text{sun}}\,[\text{sun up}]\,v_{\text{sun}}$ | no cosine on the sun: a low sun crosses more water per metre of depth; $v_{\text{sun}}$ = 0 when the bed's own sun ray and a sun ray from the surface point are both shadowed (the shade starts above the water) |
| Camera inside | $L = T(t)\,L_{\text{hit}} + (1 - T_s(t))\,C_{\text{body}} E_{\text{amb}}$ | $t$: the pixel's depth, all of it medium; $L_{\text{hit}}$ is the opaque surface, or the surface from inside (the row above with the reflection ray in the medium: $L_{\text{refl}} \leftarrow T(d_r) L_{\text{refl}} + (1 - T_s(d_r)) C_{\text{body}} E_{\text{amb}}$) |

The default pack's water has $\sigma_a = (0.9, 0.12, 0.06)$ m⁻¹,
$\sigma_s = 0.2$ m⁻¹, body (0.02, 0.15, 0.35), shallow 2 and foam
(0.92, 0.96, 0.97) (`materials.toml`).

### 15a. Foam

Foam is a wet span's (§29, `span_foam`): graded from the
liquid's `foam_threshold` to twice it, white at a drop of `FOAM_DROP`,
scaled by a film's depth; falling water is white and its streaks ride
with it (§29). Still water's foam is the waves' whitecaps and surf
(§14).

### 15b. Under water: depth

From inside, the light the medium scatters toward the camera comes from
light that has already crossed the water above it: at depth $z$ the
sky's light is dimmed by $e^{-\sigma_t z}$ (red goes first, so deep water
turns blue). The camera is $z_c$ under the surface (a column scan of
the world each frame, `water::camera_depth`) and looks along $\hat d$, so
a source at distance $s$ lies $z_c - s\,d_y$ deep. The veil is single
isotropic scattering: the sky's irradiance $E$ (its radiance $E/\pi$ over
the upper hemisphere) gives a source $\sigma_s E/(2\pi)$ a metre, the
sun's $E_\odot$ gives $\sigma_s E_\odot/(4\pi)$, both dimmed by their
depth, and the view keeps $e^{-\sigma_t s}$ of each:

$$
L_{\text{veil}} = \sigma_s\Big(\frac{E}{2\pi} + \frac{E_\odot}{4\pi}\Big)
e^{-\sigma_t z_c}\,\frac{1 - e^{-a t}}{a},\qquad a = \sigma_t (1 - d_y).
$$

Looking down ($d_y < 0$) is darker than looking up, and the veil dims as
the camera sinks. There is no body gain (that is the look from above);
the colour is the extinction's.

The surface from inside always bends: Snell's window,
$\theta_c = \arcsin(1/1.33) = 48.8°$ (a 97° cone) with the sky and clouds
in it and total internal reflection ($F = 1$) outside.

**The exit face**. The view from inside leaves
the medium at $\mathbf p = \mathbf c + \hat d\,L$ ($L$ the crossed path).
Its normal is the face of the last medium voxel $\mathbf v$ (the voxel
holding $\mathbf p - \epsilon\hat d$) that the view leaves through and
whose voxel beyond is not the medium: of the axes $a$ with $d_a \ne 0$
and $\mathrm{mat}(\mathbf v + \operatorname{sign}(d_a)\mathbf e_a) \ne m$,
the one whose exit plane of $\mathbf v$ is nearest $\mathbf p$, with
normal $-\operatorname{sign}(d_a)\mathbf e_a$ (the nearest face of any
kind if none qualifies). The plain nearest face would be wrong at voxel edges:
the crossing walk's restart margin (traversal-math §5a) can step past a
sliver of the next voxel and end the crossing on a side plane just under
the top, lighting a hairline with a side normal at every voxel edge.

### 15c. Caustics

A rippled surface focuses the sunlight into a moving network of bright
lines on the bed. `caustics.wgsl` draws it procedurally: two layers of
cells (3x3 neighbourhood, feature points circling $0.4$ cell around
their centres at angular speed $2\pi v$, `caustic_speed` $v$), each
giving $b = (1 - \min(F_2 - F_1, w)/w)^3$ with $w = 0.22$ cells, summed
$c = \min(b_1 + 0.7 b_2, 1.6)$ (the second layer at 1.6 times the
frequency). The plane mean of $c$ is $\bar c = 0.225$ (measured), and
the sun on a surface $\delta$ m under the water takes the gain

$$
g = \max\Big(1 + \tfrac{k}{2}\,f(\delta)\,n_y\,\big(c/\bar c - 1\big),\ 0\Big),\qquad
f(\delta) = (1 - e^{-\delta/0.25\,\text{m}})\,e^{-\delta/6\,\text{m}}
$$

(mean 1: the light is moved, not added; $k$ = `caustics`, 1). $c$ is
sampled per level 0 voxel centre $\mathbf p$ at the point where the
refracted sun ray through it left the surface, $\mathbf p_{xz} +
\hat r_{xz}\,\delta / r_y$ with $\hat r = \text{refract}(-\hat s,
\hat y, 1/1.33)$, scaled by `caustic_size_m` (0.8 m a cell). The point is render-relative,
so the cell index adds the render origin's whole cells and its fraction
(per layer, the second scaled by 1.6 and offset by (3.1, 7.7) cells),
split in `f64` on the CPU: $\lfloor o/s \rfloor$ as a wrapping `i32`
and $o/s - \lfloor o/s \rfloor$ as `f32` (exact 1,000 km out). From
above $\delta$ is the surface pixel's height minus the bed hit's (the
transmitted ray in `translucent.wgsl`, on the sun term of the bed's
light); from inside it is the camera's surface ($y_c + z_c$) minus the
pixel's point, on the denoised direct light in `shade.wgsl` (exact for
a flat surface). The shallow-bed gain ($1 + s e^{-d/1.4}$) stays: it is
the mean brightening, the caustics its pattern.

### 15d. Water met by a second ray

(`water_view.wgsl`, `translucent.wgsl`, `reflect.wgsl`;
water.md "What else sees the surface".) A view ray of the lighting
module (the reflection off water, glass or a glossy floor, the ray
through glass) goes through `trace()`, where still water is voxels up
to its flat rest surface and moving water is air.

**The hit** (`view_water`). With moving water bound, the walk of §29
up to the trace's hit; a patch or a piece met first is the hit, with
its normal $\mathbf n$ and foam $\phi$. Else, on a liquid's up face
at level $\ell$ and point $\mathbf p$: $\mathbf n$ and $\phi$ are
the waves' there (`wave_surface_at`: the slope of the wave map's
corners around the column and the map's foam; flat and none where
level $\ell$ draws no waves or the column is dry). Any other face
keeps its own normal.

**Its light** (`view_water_light`), for a ray along $\hat d$ met from
outside, with $L_{\text{in}}$ the light of the share that goes in and
$W$ the foam's:

$$
L = (1 - f)\big((1-\phi) L_{\text{in}} + \phi W\big) + f\,L_{\text{sky}}(\hat r),
\qquad f = F(\max(-\hat d\cdot\mathbf n, 0))\,(1 - \phi),
$$

$\hat r$ the mirror direction of $\hat d$ about $\mathbf n$, raised
to $r_y = 0.02$ (`WAVE_GRAZE`) and normalised where it would dive
under the water (the horizon), $L_{\text{sky}}$ the clouded sky. No
further ray. For a hit, $L_{\text{in}}$ is the hit's lit colour
(`translucent_light_at` times its albedo, plus its emission) and $W =
C_{\text{foam}}$ times the same unit light.

**Still water a crossing ray went through** (`liquid_entry`,
`view_through`). The trace notes, at the first liquid a crossing ray
enters from the air at $t_e > 0.25\,v_\ell$ (`LIQUID_ENTRY_MIN`
voxels of its level: nearer is the liquid the ray starts in; a run
that carries on from a pane is not an entry), the material, the level
and the optical depth and path so far, $(\tau_b, d_b)$; the whole
ray's are $(\tau, d)$. With $L_{\text{beyond}}$ the light leaving
what the ray met at $t_{\text{end}}$ (the sky on a miss):

- no entry: $L = e^{-\tau} L_{\text{beyond}}$;
- $t_e \ge t_{\text{end}}$ (moving water stands before it): $L =
  e^{-\tau_b} L_{\text{beyond}}$;
- else, with $\tau_w = \tau - \tau_b$, $d_w = d - d_b$ the water's
  share:

$$
L_{\text{in}} = e^{-\tau_w} L_{\text{beyond}} + C_{\text{body}} E_{\text{amb}}\,(1 - e^{-\sigma_s d_w}),
\qquad L = e^{-\tau_b}\,L_{\text{view}}(L_{\text{in}}, W),
$$

  $L_{\text{view}}$ the formula above, $E_{\text{amb}} =
  E_{\text{sky}}(\hat y) + E_{\text{sun}}\,v\,[\text{sun up}]$ (§15's
  scattered light; $v$ the share of the sun that reached what lies
  beyond, 1 on a miss), $W = C_{\text{foam}}\,(E_{\text{sky}}(\mathbf
  n) + E_{\text{sun}} v \max(\mathbf n\cdot\hat s, 0))$ times
  `wave_foam_light`. The face entered is the voxel boundary the entry
  point lies nearest: a top entered from above takes the waves'
  $\mathbf n$ and $\phi$ at the point, any other face its own normal
  and no foam. The ray is not bent at the surface.

**A fall's own tint, the sun on a bed under moving water.** On a
pixel of a fall's piece the primary pass gives the lighting the
voxels $n$ of the piece the view runs through (the albedo alpha's
trough steps): the transmitted ray's water is $\tau \mathrel{+}=
\sigma_t\,n v_0$ and no more, whatever lies behind. On a moving
surface pixel (not a piece) the bed hit's sun term is scaled by
$e^{-\sigma_t\,\max(y_s - y_b, 0) / \max(s_y, 0.1)}$, $y_s$ the surface
pixel's height, $y_b$ the bed hit's, $s_y$ the sun's: the shadow ray
crossed that water as air.

## 16. Buoyancy, drag and flow

Each object carries a $4\times4\times4$ lattice of cells (centroid
$\mathbf p_k$, volume $V_k$ of their solid voxels). Per physics step,
with $\chi_k$ the submerged fraction sampled at 4 heights through the
cell (partial voxels cut at their level):

$$
V_{\text{sub}} = \sum_k \chi_k V_k, \quad
\mathbf F_b = \rho_w g V_{\text{sub}}\hat{\mathbf y}, \quad
\boldsymbol\tau_b = \Big(\sum_k \chi_k V_k \mathbf r_k\Big)\times \rho_w g\,\hat{\mathbf y},
$$

$$
\mathbf u = \frac{\sum_k \chi_k V_k\, \mathbf u(\mathbf q_k)}{V_{\text{sub}}}, \quad
\mathbf F_d = -\tfrac12 \rho_w C_d V_{\text{sub}}^{2/3} \lvert\mathbf v - \mathbf u\rvert (\mathbf v - \mathbf u), \quad
\boldsymbol\tau_d = -k_\omega V_{\text{sub}}\boldsymbol\omega,
$$

$C_d = 1$, $k_\omega = 500$ N·m·s/m³. **Probes**: when the box's sides touch
liquid (five probes at its bottom) a cell with $\chi_k < 1$ also samples
the four points across the box's side faces at its height and takes the
largest $\chi$; $\mathbf q_k$ is the point that gave it.

**On the sea's waves** (`Waves` in `object/buoyancy.rs`).
Where the sea is not flat and the column under the object's centre
$\mathbf c$ is open still water (`SeaPlace::at`, §39a, looked for within
the sea's reach, the box's half height and 4 voxels), a sample point
$\mathbf q$ is wet when $16 q_y < S(\mathbf q)$, the drawn surface
(§39a, level 0 voxels), and its voxel, lowered to the column's top
voxel at rest where it stands in a crest, holds liquid; the part-full
cut is not applied there. An object whose world box is at most 2 m
across ($\max(e_x, e_z) \le 1$ m) reads the surface once, as the plane
$S(\mathbf q) = S(\mathbf c) + 16\,\mathbf s(\mathbf c) \cdot
(\mathbf q - \mathbf c)_{xz}$ with the waves' velocity at $\mathbf c$
($\mathbf s$ the slope; the shortest wave the simulation evaluates is
2 m long); a wider one reads $S$ and the velocity at every point.
The drag's reference velocity takes the waves' orbital velocity
$\mathbf w$ (§39) with it,

$$
\mathbf u = \frac{\sum_k \chi_k V_k \big(\mathbf u_f(\mathbf q_k) + P\,\mathbf w(\mathbf q_k)\big)}{V_{\text{sub}}},\qquad P = \operatorname{diag}(p, 1, p),
$$

$\mathbf u_f$ the flow below and $p$ the sea's `push` (1: the real
thing; 0: bodies ride up and down and are not carried). The dry
early-out's margin is $4 + \lceil R\rceil$ voxels, $R$ the sea's reach.
A flat sea gives the same bits as no sea.

**Heave damping** (all water): $\mathbf F_h = -c_h\,\rho_w
V_{\text{sub}}\,(v_y - u_y)\,\hat{\mathbf y}$, $c_h = 3$ s$^{-1}$
(`WATER_HEAVE_DAMPING`): the waves a bobbing body makes carry its
motion off, and its own bob, a few radians a second, is damped to about
a third of critical. The quadratic drag alone is weak at a float's
speeds (test `a_float_rides_the_swells_and_is_carried_by_them`). What is left is the hydrostatic rule under
an accelerating surface: the buoyancy takes the water under the float
as at rest, so it rides a little high on the crests.

**Flow** $\mathbf u_f(\mathbf q)$ is the world's `FlowSampler`. The water
core's `CoreFlow` (§28) returns the velocity of the wet span or the
stream voxel holding $\mathbf q$ (or the voxel under it); else the
river flow of the column:
the first flow code at or above $\mathbf q$ through liquid (at most 24
voxels), decoded as $(\cos 2\pi a/256, \sin 2\pi a/256)\cdot 0.02\,s$ m/s
for angle byte $a$ and speed byte $s$. A sleeping object wakes at a
support check (every 30 steps) when $\lvert\mathbf u\rvert > 0.25$ m/s at
its centre.

**The flow codes** of a chunk column are built once by the generator's
`river_flows`: a column at $\mathbf p$ inside a river's channel takes
the flow of its nearest segment $s^* = \arg\min_s (d(\mathbf p, s), s)$
when $d(\mathbf p, s^*) < w$ (the channel's half width). Each $8 \times
8$ block of columns scans only the segments whose box grown by $w + 1$
m meets the block's box of column centres (
`River::channel_segments`). A segment left out is more than $w + 1$
from every column of the block, so it is never $s^*$ of a column in
the channel nor tied with it, and a column outside every channel finds
no segment within $w$ either way: the codes are the full scan's, in the
same order (test `river_flows_find_what_a_full_scan_finds`).

**Floating.** At rest $\rho_w V_{\text{sub}} = M$: wood (600 kg/m³)
floats 60 % submerged, stone sinks. A log on a 0.4 m/s river reaches
about 0.3 m/s within 3 s (test `a_log_drifts_down_a_river`).

## 17. Objects and blasts

**Objects.** Water does not move an object's boundary: the columns and
bodies take no notice of an object's box.
An object meets the water through the forces of §16 (buoyancy against
the world's voxels, the moving water the flow sampler knows and the
sea's drawn surface; drag against the flow and the waves' orbital
velocity) and, when it strikes the water, through an impulse (§25,
accounting for the sea's waves).

**Blasts.** A destruction event of force $F_q$ (Q10 force units, $u =
F_q/1024$) at voxel $\mathbf o$ is an impulse on the columns (§25,
`objects::blast_impulse`): reach $r = \operatorname{clamp}(0.16\,u\,
R_{\text{cm}}, 4, 128)$ voxels ($R_{\text{cm}}$ = `blast_reach_cm`, 100),
radius $\max(\lfloor r/2 \rfloor, 1)$, the fill of its disk's water, and
speed $\min(10\,u\,S_{\text{cm}}, 15{,}000)$ mm/s ($S_{\text{cm}}$ =
`blast_speed_cm_s`, 250). An explosive of force 4: $r$ = 64 voxels (4
m), 10 m/s.

## 18. Constants

| Name | Value | Where |
|---|---|---|
| `FILL` | 1024 per voxel | `config.rs` |
| `blast_reach_cm`, `blast_speed_cm_s` | 100, 250 per force unit | `[water]` |
| `object_wake_mm_s` | 500 | `[water]` |
| `porous` | per material, fill units a clock step | `materials.toml` |
| `HEIGHT_PAGE_WORDS`, `HEIGHT_FIX`, `SLOPE_FIX` | 19, 32 steps a voxel, 32 steps of 1 | core `water/heights.rs` |
| `FALL_PAGE_WORDS`, `FALL_SEGMENTS`, `FALL_SEGMENT_WORDS` | 21, 4, 5 | core `water/falls.rs` |
| `FALL_FIX`, `FALL_RADIUS_FIX`, `FALL_THICK_FIX`, `FALL_TIME_FIX` | 16, 8, 4 steps a voxel, 512 steps a second | core `water/falls.rs` |
| `SAGITTA`, `PIECE`, `MARGIN` | 0.25, 8, 0.25 voxels | sim `water/core/sheets.rs` |
| `FALL_CHAIN`, `FALL_LAP`, `FALL_EPS`, `FALL_LANE` | 12 pages, 0.05 voxel, $10^{-3}$, 2 voxels | `water_falls.wgsl` |
| `MOVING_MAX_CHUNKS`, `MOVING_MAX_TABLES`, `MOVING_MAX_HEIGHTS`, `MOVING_MAX_FALLS` | $2^{16}$, $2^{12}$, $2^{17}$, $2^{16}$ | core `water.rs` |
| `MAX_RIPPLES` | 64 | sim and render |
| `FLOW_WAKE_M_S` | 0.25 | core `object/physics.rs` |
| `WATER_HEAVE_DAMPING`, `WAVE_PLANE_M` | 3 per second, 1 m (half width) | core `object/buoyancy.rs` |
| `LEFT_TICKS` | 10 ticks | sim `water/objects.rs` |
| `MAX_SEA_HEIGHT_M`, `SEA_HOLD_STEPS` | 4 m, 6 clock steps | core `sea/settings.rs`, `sea/field.rs` |
| `UNDER_REACH`, `WAVE_DEPTH` | 128 voxels (how far under the waves their surface is looked for) | core `sea/place.rs`, entity `walker.rs` |

## 19. Cost

Water core and rendering costs are summarised in [water.md](water.md#cost).
Per frame the renderer uploads moving-water pages only when the snapshot
advances (`MovingWater::generation`) and the water uniform (1,744 B) only when it
changes.

## 20. Tests

| Test | Where | Checks |
|---|---|---|
| `mass_is_conserved_exactly_in_a_closed_box` | `tests/water.rs` | the ledger |
| `threads_do_not_change_the_water` | `tests/water.rs` | 1 vs 8 threads in a world |
| `a_trench_dug_beside_a_pool_fills_and_settles` | `tests/water.rs` | wake, settle |
| `still_water_stays_asleep_and_a_disturbance_stays_local` | `tests/water.rs` | sleep |
| `a_lake_with_an_outlet_drains_to_its_lip_and_the_fall_stops` | `tests/water_lakes.rs` | a body's outlet feeds a fall until the lake is down to its lip |
| `a_breached_lake_drains_to_the_trench_floor_...` | `tests/water.rs` | a breached body drains through its outlet |
| `water_poured_on_sand_soaks_into_the_ground` | `tests/water.rs` | porous ground |
| `basins_survive_a_save` | `tests/water.rs` | the water record in a save |
| `a_log_drifts_down_a_river`, `moving_water_carries_a_log` | `tests/water_objects.rs` | drag relative to flow |
| `a_crate_dropped_into_a_pool_splashes` | `tests/water_objects.rs` | entries, moving boundaries |
| `objects_and_blasts_do_not_depend_on_threads` | `tests/water_objects.rs` | with objects |
| `floating_wood_drifts_with_the_current`, `wood_floats_and_stone_sinks` | core physics tests | `FlowSampler`, buoyancy |
| `flow_codes_decode_to_their_direction_and_speed` | core `flow.rs` | the flow layer |
| generator `lakes_are_contained`, outlets, golden "outlet" chunk | `lithium-gen` | generated water |
| GPU-vs-CPU trace tests | `lithium-render` (ignored, GPU) | moving water and the waves stay out of `trace.wgsl` (their walks run beside it), so the trace stays exact |
| `scenes_are_named_ordered_and_stay_in_their_bounds`, `a_shifted_scene_moves_everything` | `water/scenes/mod.rs` | the scene suite's shapes, events and checks stay inside each scene |
| `the_registry_holds_water_once` | `water/core/fluid.rs` | the water core's fluid registry refuses a second fluid on a material or name |
| `every_scene_runs_on_the_v2_core` | `tests/water_scenes.rs` | every scene on the water core: bodies take the still water in, mass exact, nothing moves |
| `a_lake_at_rest_stays_exact`, `mass_is_exact_through_a_dam_break_in_a_box`, `a_dam_break_front_runs_like_ritter`, `a_thin_wall_inside_the_cells_holds`, `a_one_voxel_ditch_holds`, `a_one_voxel_gap_flows`, `columns_do_not_depend_on_threads` | `water/core/column/tests.rs` | §23's tables, law, limiter and settle: rest exact, mass exact, Ritter's front within 25%, walls and ditches inside cells, a slot flows, threads change nothing |
| `a_lake_is_found_at_rest_with_its_level_and_volume`, `level_and_volume_are_exact_inverses`, `a_write_away_from_the_water_leaves_a_lake_asleep` | `water/core/body/tests.rs` | §22's level, its inverse and the voxels written; writes away from a body leave it asleep |
| `a_u_tube_is_one_body_with_one_level`, `unequal_arms_of_a_u_tube_come_to_one_level` | `water/core/body/tests.rs` | communicating vessels |
| `a_full_basin_spills_into_its_neighbour`, `two_basins_merge_at_their_sill_and_split_below_it` | `water/core/body/tests.rs` | spill, merge at a sill, split on drain |
| `a_siphon_runs_through_its_outlet_and_breaks_at_its_intake` | `water/core/body/tests.rs` | held water, an outlet under the level, the detach at the anchor |
| `a_puddle_bed_fills_and_dries`, `a_rising_level_fills_an_enclosed_pocket`, `water_at_the_frontier_is_a_sea` | `water/core/body/tests.rs` | puddle bodies, trapped air escapes, seas |
| `a_solid_placed_in_a_lake_displaces_its_water`, `a_solid_placed_in_a_full_basin_spills_what_it_displaces`, `a_solid_placed_in_a_sealed_chamber_rises_then_removes_only_what_has_no_room`, `water_a_command_digs_out_or_places_is_booked` | `water/core/body/tests.rs` | and: displacement, its spill, the sealed case; the journal's bookkeeping |
| `bodies_survive_a_save`, `bodies_do_not_depend_on_threads`, `a_block_dropped_into_a_pool_strikes_it` | `tests/water_bodies.rs` | save round trip; 1, 2, 4, 8 threads; an object entering water |
| `a_stamped_stone_raises_the_pool_on_the_v2_core`, `bodies_do_not_depend_on_threads` | `tests/water_scenes.rs` | a stamped object displaces; scenes on 1, 2, 4, 8 threads |
| `water_core_table`, `reference_table` (ignored, tables) | `tests/water_scenes.rs` | §21's table per scene; the reference scene suite |
| `a_tank_off_the_column_grid_holds_its_water`, `reference_scenes_do_not_depend_on_threads` (ignored, release) | `tests/water_scenes.rs` | an off-grid tank stays tight; 1 vs 3 threads give one hash and digest |

## 21. The water core: units and the scene harness

The water core keeps §1's
fill units: $F = 1024$ per voxel, integers everywhere. A water cell's
surface level $\eta$ is in fill units per sub-column, so one voxel of
height is $F$ and the volume under $\eta$ in a sub-column with floor $z$
is exactly

$$
V_k(\eta) = \max(0,\ \eta - z F),
$$

and a cell's $V(\eta) = \sum_k V_k(\eta)$ over its 16 sub-columns. Face
fluxes are fill units per water step, so a step's transfer is an integer
moved from one cell to the other. A flux law sees one face's old state
(`Face`: the two levels, the flow depth, the open width, and the last
fluxes of the face and its two neighbours on the axis, for the q-centring)
and returns the new flux before the outflow limiter (`WaterLaw`, §23).

**The scene harness** (`tests/water_scenes.rs`). A scene's world is a 7 x 5
x 7 chunk window (simulated: $x, z \in [-128, 192)$, $y \in [-64,
128)$), stone below $y = 0$ outside the scene's bounds. After a second
for the chunks to thaw, the events run at 20 ticks a second with the
water's step inline. The table's columns:

- **ms**: `tick_ms + substep_ms` of each tick from the first event on;
  mean, p99 (the sorted sample at $\lfloor 0.99 n \rfloor$) and max.
- **tiles, bodies, streams**: peaks over the run (awake tiles).
- **rest**: world seconds from the scene's last disturbance to the first
  tick of a second in which nothing moved (no awake tile or stream);
  `-` still moving after `SCENE_MAX_S` (30 s); "never moved".
- **drift**: the mass $Q + L$ (§9, plus the water core's fill outside the
  world's voxels) at the end against its value after the last event
  that placed water, summed over those events; exact is 0.
- **checks**: a voxel holds water if it is still water or the core holds
  moving water there; a surface is a column's top water voxel, and an
  area's common surface is the one most of its wet columns share (a
  stray drop on a wall does not move it). `level`:
  the area holds water and its surfaces differ by at most `tol`; `dry`:
  no water in the area at any tick; `wet`: at least `min` water voxels at
  the end; `same level`: the two areas' common surfaces within `tol`;
  `surface`: the area's common surface at $y \pm$ `tol`; `arrives`: the
  first tick with water in the area within $[\text{earliest},
  \text{latest}]$. The pit under a fall takes its free-fall time
  $\sqrt{2h/g}$ (9 m: 1.35 s, 27 ticks) with the window $[0.9, 1.3]$
  fall times.

## 22. The water core: bodies

`water/core/body/`. $F = 1024$; layer $y$ spans the heights $[yF,
(y+1)F)$; a level $\ell$ is fill units above $y = 0$. A body is a
6-connected set $W$ of still water voxels with an exact volume $V$.

**Pool and held water.** The free surface is $S = \{c \in W :$ the
voxel above $c$ is air$\}$. From the top layer down,

$$
P_y = \mathrm{flood}_{W_y}\big(S_y \cup (P_{y+1} \cap W_y)\big),
$$

the 2D flood inside layer $y$'s water of its free surface and of the
water under the pool above (rows compared bit for bit). $P = \bigcup
P_y$ is the pool; $H = W \setminus P$ is held: water reached from the
surface only by going up again (a full tube over a crest, a flooded
passage above its entry). A held group $G$ (a component of $H$) has the
anchor $a_G = \max\{y(p) : p \in P$ beside $G\}$ and stays in the body
while layer $a_G$ is wet, $a_G F < \ell$ (the siphon
breaks when its intake surfaces).

**Region and hypsometry.** The immersion's seeds are the air over every
pool voxel and, when $\ell$ is inside the pool's top layer $y_t$ ($\ell
\bmod F \ne 0$), the air beside that layer. Up the layers,

$$
U_y = \mathrm{flood}_{A_y}\big(\mathrm{seeds}_y \cup (U_{y-1} \cap A_y)\big)
$$

over the air $A_y$ (open, not water). The walk stops at the first layer
$y_c$ that would **spill** (a voxel of $U_y$ over air not in $U_{y-1}$),
**touch** water not in $W$ (beside, over or under $U_y$: a sill to
merge at), is **sealed** (no seed, pool or air left), reaches the
**frontier** (a chunk not loaded, or more than $2^{22}$ voxels), or is
**explored** far enough (the region holds $V$ and the walk passed
$y_t + 1$). The region is $R_y = P_y \cup U_y$ for $y_{lo} \le y < y_c$
with counts $n_y = |R_y|$ (the hypsometry) and capacity $C = F \sum
n_y$. A rising level fills every voxel the walk reaches, pockets under
an overhang included: trapped air escapes.

**Level.** The held water is constant, so with $V_P = V - F|H|$ and
$N_{<y} = \sum_{y' < y} n_{y'}$,

$$
\ell = yF + \left\lfloor \frac{V_P - F N_{<y}}{n_y} \right\rfloor
\quad\text{for the } y \text{ with } F N_{<y} < V_P \le F N_{\le y},
$$

$\ell = y_{lo} F$ for $V_P \le 0$, and $\ell = y_c F$ with the excess
$E = V_P - C$ above the capacity. It is the exact inverse of $V(\ell) =
F N_{<\lfloor \ell/F \rfloor} + n_{\lfloor \ell/F \rfloor} (\ell \bmod
F)$: $V(\ell) \le V_P < V(\ell + 1)$; the remainder stays in $V$.

**Voxels and the balance.** A region voxel of layer $y$ is water while
$yF < \ell$ (a partial top layer is written whole), held voxels are
water, and only air↔water
changes are written, through the water's change source. A body's
balance $\beta = V - F\,|\text{voxels owned}|$ is in $(-F n_{top}, 0]$
at rest, plus $E$; `WaterCore::fill` is $\sum \beta$, so

$$
F \cdot |\text{water voxels}| + \sum_{\text{bodies}} \beta + \text{ledger} = \text{const}.
$$

**Display level** (`body/display.rs`). With $r = \ell \bmod F
\ne 0$, the region voxels of the partial top layer $\lfloor \ell/F
\rfloor$ the body owns show the level byte $q = \min(255, \max(1,
\lfloor 256 r / F \rfloor))$ (0 stands for a full voxel, so a level at
a layer's top shows none); seas show none. The byte is presentation:
the primary pass cuts the voxel at $q/256$ and buoyancy counts that
share submerged.

**The journal** (`BrickChange::water_before`, the voxels that held
water before each write). Per brick, each entry's result comes from
walking back from the world: $s \leftarrow$ the brick's water now; for
the entries in reverse, $\mathrm{now}_e = s \wedge \mathrm{changed}_e$,
$s \leftarrow (s \wedge \lnot\mathrm{changed}_e) \vee
(\mathrm{before}_e \wedge \mathrm{changed}_e)$. Then for each entry not
the water's own: water a command replaced with a solid is
**displaced** ($V$ kept, the level rises at the refresh; a sea's goes to
the ledger's `sea`); water otherwise gone is removed ($V \mathrel{-}= F$,
and a command's `commands` $\mathrel{+}= F$; a rule booked its own);
placed water is loose (a command's `commands` $\mathrel{-}= F$) until a
body's flood takes it in ($V \mathrel{+}= F$).

**A refresh** (bodies in id order, up to 8 rounds a tick): $W$ is the
component of the body's seed (its lowest pool voxel); other bodies'
water in $W$ merges (volumes add, the lowest id keeps); water it owned
outside $W$ splits off, each part taking $F$ per voxel under the layer
of $\ell$ and $\ell \bmod F$ per voxel of that layer (so both keep the
level); then the shape, the level and the writes; a held group whose
anchor dried splits off ($F$ per voxel). Over the cap: a contact merges
the two bodies (both seeds kept until the level joins them); a spill
places $E$ (§33); a sealed body removes $\min(E, D)$, $D$ the fill solids
displaced from it since its last refresh, into the ledger's `displaced`; the rest of $E$ waits at the cap.

**Outlets**: air beside or below $W$
outside $R$ with head $h = \ell - y_o F - F/2 > 0$ over the open voxel's
centre. The orifice flow through one face, $Q = C_d A \sqrt{2 g h}$
($C_d = 0.6$, the faces), in integers: $h_{\mu m} = \lfloor 10^6 h /
16F \rfloor$, $v_{\mu m} = \lfloor \sqrt{2 \cdot 9.81 \cdot 10^6\,
h_{\mu m}} \rfloor$, $Q = \lfloor 0.6 \cdot 16\, v_{\mu m} F / 10^6
\rfloor / \text{steps}$ fill units per step.

**Seas.** A flood that reaches a chunk not loaded or more than $2^{24}$
voxels makes a sea: level fixed at (its top $+ 1$)$F$, volume not kept,
its balance at that moment and the water displaced from it booked to
`sea`. A finite body's water cut off by an unloaded chunk stays with its chunk
(below). A write never re-floods a sea (the journal books it); loose
water whose flood reaches only seas joins the first of them.

**Stream-in and discovery.** The chunks of the level 0 window one in
from its faces (`state::window`, the whole window without a chunk base;
listed again when the window moves) take their water no body owns in as
loose once loaded; discovery floods loose water from
its first voxel in key order (brick, then bit), at most $2^{23}$ voxels
a tick.

**Still water per chunk** (`body/still.rs`). For a
body $B$ at level $\ell$ and a chunk $c$, $W_c = W \cap c$ holds
$s_c(\ell) = \mathrm{share}(\ell, W_c) = F\,|W_c \setminus T| + r\,|W_c
\cap T|$, $T$ the layer $\lfloor \ell/F \rfloor$, $r = \ell \bmod F$, and
$V = \sum_c s_c(\ell) + \rho + E$ with the remainder $\rho$ (under one
fill unit a top voxel) and the excess $E$. In reach the split is a
function of $\ell$, so only $V$ is kept. When $W_c$ stops following
$\ell$ (its chunk out of the world at a refresh, or the whole body out
of the level 0 window at a window step) the chunk keeps a **piece**
$(\sigma, \beta_c)$: $\sigma$ the lowest voxel of $W_c$ in $(y, z, x)$
order and $\beta_c = s_c(\ell) - F|W_c|$ (a body dissolving whole puts
$\rho + E$ on its first piece, a refresh's cut takes $\min(\sum s_c, V)$
from $V$). The still volume of chunk $c$ is $F$ times its still voxels
plus its pieces' $\beta$. A body that takes in water $J$ gains $F|J| +
\sum_{\sigma \in J} \beta$ (a sea books the sum to `sea`; streamed water
the columns take books it to `basins`, as does a piece whose seed a
write removes first). With $P$ the pieces, the conserved total is

$$
F\,|\text{water voxels, in and out of the world}| + \sum_{\text{bodies}} \beta
+ \sum_{P} \beta + \text{ledger} = \text{const},
$$

`WaterCore::fill` including $\sum_P \beta$. A sea lets go of its bricks
out of the window at most `LEAVE_BRICKS_PER_TICK` a tick (no piece: its
level is a layer's top, so $\beta = 0$), the chunks joining its frontier
(§36b), kept to those beside the window.

**Digest and save.** The digest mixes, in id order, each body's id,
$V$, $\ell$, sea flag and seeds, the next id and then the pieces by
chunk key (nothing when there are none; the voxels are the world's).
A save keeps each body's id, $\ell$, sea and bed flags and seeds,
every finite body's $V$ as its pieces (as a dissolve would write them)
merged with the pieces no body holds, and the number of pending journal
entries the settle before the save booked (the next tick skips them); a
load finds each body's voxels $J$ again from its seeds at once and gives
it $F|J|$ plus the pieces seeded in $J$ (a bed: at its open seed), so in
a full world $V$ and the state hash a load computes are the saved ones,
and in the app's emptied world each body finds nothing and goes while
its pieces wait for its chunks.

## 23. The water core: columns

`water/core/column/`. Everything below is integer or fixed point; divisions truncate
toward zero, so a mirrored world gives mirrored fluxes.

**Units.** A voxel is 1/16 m. Fill `F = 1024` per voxel. A level `η` is
fill units above `y = 0` (`F` per voxel of height, so 1/16384 m). A cell
is `Δx = 4` voxels (0.25 m) with 16 sub-columns, bit `sx + 4 sz`. A face
area is sub-rows (one voxel wide) times fill units of height. A flux `Q`
is fill units per substep through a face, positive toward +x or +z.

**Spans and tables.** Per layer `y` a span keeps its open mask `m_y`
(never empty) and `n_y = popcount(m_y)`. With `c_i = Σ_{j<i} n_j F` from
its floor `y_0`:

    V(η) = c_i + n_{y_0+i} (η - (y_0 + i) F),   i = ⌊(η - y_0 F) / F⌋
    η(V) = (y_0 + i) F + ⌊(V - c_i) / n_{y_0+i}⌋  with c_i < V <= c_{i+1}

(above the top: closed spans stand at their top, open-above spans
continue with the top layer's count). `V(η(V)) <= V < V(η(V)) + n`. A
face between span `a` and span `b` of the next cell has per layer
`f_y = popcount(boundary(m^a_y) ∧ boundary(m^b_y))` (0-4); under the
upper level `η_up = max(η_a, η_b)`:

    A = Σ_y f_y · clamp(η_up - y F, 0, F),   W = max{f_y : y F < η_up},
    h = A / W   (the face's flow depth).

Each face table keeps `S_k = Σ_{i<k} f_i` and `M_k = max_{i<k} f_i`
(`FaceTable`), so with `j = ⌊(η_up - y_lo F) / F⌋` layers wholly under
the level, `A = S_j F + f_j (η_up - (y_lo + j) F)` and
`W = max(M_j, f_j)` (the partial layer counted when it is under
`η_up`): one step, not one per layer.

Spans are built bottom up: the parts of each layer (4-connected in the
cell) join the spans below that they touch; parts one span below
touches are one span (they share its level); a part touching none
starts a span; a part touching several closes them (their parent is the
new span). So a wall inside a cell, standing on a floor, splits the
cell up to its top.

**The face update (`WaterLaw`), in order.** The solver runs it in Q16
with a carry per face (§26). With `k` substeps per step,
`S = 30` steps a second, `g = 9.81 m/s²` (15696/100 voxels·F per s² per
1024), unit discharges `q_i = Q_i · 2^16 / W_i` (0 for a closed face):

1. Dead-band: `|η_b - η_a| < ε` (`dead_band`, 1/64 voxel) gives 0 on a
   face at rest and drops the gravity term (4) on a moving one, which
   coasts (stopping moving faces too would leave a lake a stair of `ε`
   per cell).
2. q-centring (de Almeida 2012), θ = 0.8:
   `q̄ = θ q_0 + (1-θ)/2 (q_- + q_+)`, `M = q̄ W / 2^16`.
3. Upwind advection where the old speed `u = Q / A` (voxels per
   substep) or the upwind face's `u_up = Q_up / A_up` exceeds 0.5 m/s:
   `M -= (∂(u q)/∂x + v ∂q/∂z) W / Δx`. The along-face term is
   conservative: the momentum flux at each of the two
   cells' centres is its upwind face's `u q`, so with the flow toward
   `+x`, `∂(u q)/∂x = u q_0 - u_up q_-` (`u_up = 0` when the face behind
   runs the other way; toward `-x` mirrored with the face ahead); the
   cross term stays advective, by the sign of `v` (the mean cross-axis
   unit discharge of the four faces around it over `h`). The advective
   form `u ∂q/∂x` with the face's own speed carries no momentum into a
   face at rest, so a front entering dry cells would run on gravity
   alone and lag Ritter's solution.
4. Gravity: `M -= g A Δt² (η_b - η_a) / Δx`, in integers
   `15696 A Δη / (100 · 1024 · Δx · S² k²)`.
5. Manning, semi-implicit (Bates 2010), `n = 0.02`, depth floored at one
   voxel and capped at 64 m: `Q' = M / (1 + g n² |q| / h^{7/3})` (Δt
   cancels: `q` is per step). `h^{1/3}` is the integer cube root of
   `h · 2^16`, so `h^{7/3} = h² ⌊∛(h 2^16)⌋ / 2^38`, and
   `Q' = M D / (D + N)` with `N = 981 n_4² 2^20 |Q|`,
   `D = 10^10 W h² ⌊∛(h 2^16)⌋` (`n_4` is n per ten thousand).
6. Reversal damping where `Q'` runs up the surface slope:
   `Q' ← Q' / (1 + k_rev Δt)`, `k_rev = 3 s⁻¹`.
7. Equalisation cap (off by default):
   `|Q'| <= c_eq |Δη| S_a S_b / (S_a + S_b)` with `S` the wet surfaces.
8. Critical cap on slow faces: where neither the old nor the new
   speed exceeds the advection threshold, `|Q'| <= A √(g h)`, the root an
   integer square root in Q16; and on every overfall, the receiving
   side's level under the face's sill `y_s F` (its lowest open layer):
   flow over a brink is critical, fast or not.
9. Courant cap at the most substeps: with `k = 16`,
   `|Q'| <= α Δx A`, `α = cfl_per_mille / 1000` (0.7): no face moves
   water faster than that fraction of a cell a substep (84 m/s). Under
   16 the CFL count rises with the speed instead. Without it a face one
   voxel deep under a 16 m head (a closed span at the foot of a tall
   column) would run 72 voxels a substep (Courant 18) and pump water up
   into its span. It binds on films under a quarter voxel deep (the depth
   floor of a voxel leaves them too little friction) and on one-voxel
   notches under a deep head.

Body links: a side outlet face uses the same law with the body's level
on the low side, its own flux as the faces behind and ahead and no
surface bound, and passes nothing out of a body standing less than a
film over its sill; openings under a body pass `Q = Σ orifice(η_body - y F)`
per open face, `0.6 · (1/16 m)² √(2 g h)` (§22).

**The limiter and transfers.** From the new fluxes: per node the
outflow `O_i` and inflow `I_i`; per face from donor `d` to receiver `r`

    |Q''| = min(|Q'| · V_d / O_d if O_d > V_d,  |Q'| · R_r / I_r if r is closed and I_r > R_r)

(`R = capacity - V`, closed: no parent and not open above), then per
node `V_i += Σ_in Q'' - Σ_out Q''`, gathered from its faces. The new
fluxes are the limited ones. No node goes negative and the sum is
unchanged (each face's integer is added once and taken once).

**In-cell settle.** Children over capacity pass the excess to their
parent; a parent with water pours into its children with room, in
proportion to their room (the remainder to the first in order); a span
resting on a body keeps only `V(η_body)` and the rest joins the body.
A full child of a wet parent takes the parent's level and surface.

**Substeps.** Before each step the shallow-water CFL on the full
characteristic speed: `c = max(max_wet √(g (η - y_0 F)),
max_faces (|Q| k / A + √(g A / W)))` (voxels per step, Q16; a face down
counts `|Q| k / A` only), each face's `Q`, `A` and `W` its own at the
last substep (kept per face by key with its flux, and saved),
`k = ⌈1000 c / (700 · Δx)⌉`, 1-16. Still or slow water takes one
substep; only fast water pays for more. A flux is fill units per
substep, so when `k` changes every face's momentum `Q 2^16 + carry` is
scaled by `k_old / k` first (truncated toward zero); unscaled, a
count rising with the speed would raise the discharge with it.

**Window and tiles.** Each tile has its own window (below). Its
wet spans open below it grow their band
`[y₀, y₁)` down to `max(y₀ - s, y₁ - MAX_WINDOW)`, at least a brick,
with `s = ⌊(y₁ - y₀)/2⌋` in whole bricks (the
geometric step takes `O(log)` growths for any descent, for at most half
again the layers a build reads; a brick column whose bricks
`b₀' .. b₀` under the old band, the old floor brick `b₀ = ⌊y₀/8⌋ - 1`
included, are all closed keeps its cells, since spans start only at
open layers over a closed one); within a brick of its top it grows to
what the level needs; wet edge cells make the next tile cover
them (made if missing); a
tile dry for 60 steps with no body link goes. New water looks down 256
voxels for its floor first. **The window is bands.** It
is a sorted list of disjoint bands `[y₀, y₁)`, each at most
`MAX_WINDOW` = 1,024 layers, and every tile is built over each band
(lowest first, a cell's spans in band order, a span's parent index
offset by the spans of the bands under it). A range `[lo, hi)` to
cover joins the band under it while their hull fits in `MAX_WINDOW`,
else it starts a band over that band's top (`bands`, a pass over the
ranges sorted by `(lo, hi)`); a range already inside a band changes
nothing. One band that fits is the hull. Water taken in (woken or placed) is
covered per run of adjacent brick layers holding it (`cover_rows`; one
hull over water placed far apart would make bands of the empty layers
between); when everything fits
one band that is the hull's cover. A band grows from its own ends as
above, its top rounded up to whole bricks, but never past
`MAX_WINDOW` over its own bottom (the down step is dropped first, then
the top clamped), and no band ever shrinks. Spans of two bands share
no layer, so no face, neck or parent links them. Saved as the band list.

**Each tile its own window.** The bands above belong to a tile,
and a change rebuilds that tile only. What a tile covers, all through `cover(k, lo,
hi)`: the water taken in over it (per tile, per run of brick layers),
the floor under a voxel it must hold (`reach`), its own wet spans'
growth as above, and its neighbours' water: a wet span `s` in an edge
cell of the tile beside, in band `[y₀, y₁)` there, makes this tile
cover `[min(y₀, s.floor), t)` with `t = ⌊λ/F⌋ + 9` (its top `s.top()`
at most when closed above). Faces join only the layers both windows
reach, so the next tile must reach the water's layers; it takes the
band's bottom too because water beside may fall that deep into it Every stream in
flight makes the built tiles under the line from its lip to its open
landing cover `[landing.y - 1, max(lip.y, landing.y) + 2)` (so a hole's jet keeps its Torricelli speed when the lip's
tile ends over the drop it pours into). Saved per tile.

**Checks (column tests).** A lake at rest over a stepped floor with a
pillar: no flux, volumes unchanged for 10 s. Mass: the columns' fill
plus the ledger is the poured fill after every step. Ritter (1892), a
16-voxel (1 m) dam on a dry flat bed, front = the furthest cell holding
1/16 of `h0`, against where Ritter's depth `(2 c_0 - x/t)² / 9g` is
`h0/16`, `x = 1.25 c_0 t` : 32 voxels at 0.5 s
(Ritter 31.3) and 60 at 1 s (62.6), within 25 %. Depth at the dam near
Ritter's `4/9 h0` = 7.1.
A one-voxel wall inside the cells holds; a
one-voxel ditch at half depth stays exact; a one-voxel slot between two
basins brings them to one level within 0.2 voxel after 61 s; 1, 2, 4, 8
threads give the same digest.

## 24. The water core: hand-offs and settling

`column/snap.rs`, `column/wake.rs`, `body/wake.rs`,
`solve::{seam, after_step}`. The
settings are `FluidParams` fields.

**Quiet.** After each water step, per wet span
with anchor `η_a`:

    still = |η - η_a| <= film  ∧  ( rest_i  ∨  no face with |Q| k S 1000 > v_q 16 A )

(`film` 1/8 voxel; `rest_i` the reach rule's mark, §36: the face law
passes nothing out of its sides; `v_q` = 25 mm/s, `rest::QUIET_SPEED_MM_S`,
the face speed `|Q| k S / A` voxels a second against `v_q` mm/s, 16
voxels a metre). The clock `c` counts still steps (`c = 0`, `η_a = η`
when not still or dry). A span is quiet at `c >= Q = max(1, ⌊snap_quiet_ms ·
S / 1000⌋)` (15 at the defaults, `FluidParams::quiet_steps`). Every
consumer reads this one clock: the snap (below), the group bake (§27)
and the frozen boundary (§36).

**Groups and parts.** Union-find over the X/Z faces with open area under
the upper of their two levels, and child to parent: the wet groups;
the same over still-and-ready pairs: the quiet parts. A part snaps when
its whole group is ready or when it has `snap_min_spans` spans (64).

**The collar (hysteresis).** With `m = wake_head / 2`: a member with an
X/Z neighbour outside the part (wet, open face) standing at
`η_j > η_lake + m`, or whose parent or child is wet and outside, leaves
the part; the lake level is solved again over the rest, at most 4
rounds. A part left with fewer than `snap_min_spans` spans waits. What
a snap leaves beside moving water then stands within `m` of the new
body, and the wake needs `2m`.

**Lake level.** Over the members' exact tables, the largest `η` with

    Σ_i V_i(η) <= Σ_i fill_i

by bisection on `[min floor, max(top, η_i) + 2F]` (the
bucket-queue level is the same number: the tables are the per-layer
counts). The members' open voxels under `η` become world water; the new
body's volume is exactly `Σ fill_i` (its level, from its own shape, may
differ by the partial layer: the balance keeps the mass).

**Open top.** With `η = y_t F + p`, `0 < p`: if a member borders a dry
span through a face open at layer `y_t` and no member touches a body,
the top layer is a sheet still spreading: for `p < film` the members
lose `Σ fill_i - Σ V_i(y_t F)` (evaporated) and snap at `y_t F`;
otherwise the part waits (`settle` snaps it anyway).

**Wake triggers.** After a tick of `s` steps, with
`h_w = wake_head` (fill per sub-column):

    joined_i > h_w · n_i · s      (a span on a body, n_i its open sub-columns)
    η_span - η_body > h_w          (a side link, the span wet)
    η_body - η_span > h_d,  η_span - y_s F > 2 (η_body - η_span)
                                   (a side link, the span wet, the body
                                   owning no water under the link's lip)

and every command write in or beside a body's water; `h_d = wake_drop`
and `y_s` is the link's sill: a trough beside the body on
its own floor, deeper over the sill than twice its drop. Water leaving
over a sill (the body's water reaches under the lip), as critical flow
(depth over the sill twice the drop) or as a sheet spreading from the
body does not wake it. The body's water
in the tiles within `wake_tiles` of each place (one body's places
together) leaves the world for the columns; its fill is the woken
voxels' fill at the body's level (`F` each, the top layer `η mod F`)
plus their share, by voxel count, of the body's booked balance; the
body keeps the rest. Seas never wake. A tick takes the candidate
(body, tile) pairs in order of `(p, d², id, tile)`, `p` false for the
tiles holding a place (a changed brick beside the body) and `d²` the
squared distance from the tile's centre to the nearest anchor, and
wakes a place's tile always and another pair while the voxels woken so
far `W` satisfy `W = 0` or `W + n ≤ WAKE_PER_TICK` (`n` the body's
voxels in the tile, held water aside); the rest wait as exact tiles for
the next tick, so a wake's work a tick is at most `WAKE_PER_TICK` plus
the places' tiles' voxels. The places' tiles go whole: a dug
hole split between columns and body has empty column room under the
body's level beside its water, which the body's refresh takes for a
spill, pouring every voxel over it into the hole.

**A spill into a closed hole** (`body/patch.rs`
`spill_room`). For a spill point `p` at layer `y`, let `R` be `F` times
the open voxels 6-connected to the voxel under `p`, all under layer `y`
(a flood stopped at `E/F + 1` voxels or the bodies' cap, then `R` is
unbounded). A body's spill takes `min(E, R)` and keeps `E − min(E, R)`
over its cap, refreshed again next tick; a body spills into a hole at
most once a tick (the core fills it between ticks). A bounded refresh
whose spill stop lies under the level the body stands at, `yF < λ_B`,
with `R < V − C_{<y}` (the water over the rim, `C_{<y}` the stored
region's fill under `y`), gives the hole `R` and leaves the body as it
stood (its window found again next tick), so a lake does not clear its
water over the rim for a tick while the hole fills.

**Seam.** Per side link with both levels over the face's bottom `y_l F`,
once a step, in link order:

    t = clamp((min(V_s(η_b), cap_s) - V_s) · seam / 1000, -V_s, V_b)

added to the span, taken from the body (`seam_per_mille` 125).

**Films.** No column water evaporates (thin sheets gather into voxels at the snap). A side outlet
passes nothing out of a body whose level is less than `film` over the
face's sill, nor a column face over a drop out of a slow donor less
than `film` over it (§36).

**Relevel.** A body whose volume alone changed takes `η(V)` from its
shape without a re-flood when `⌊η/F⌋` and `η mod F = 0` are unchanged
and nothing else is pending (no join, bed, displacement or excess); the
outlets' heads follow (`η - (y_o + 1/2) F`), the outlet set waits for the
next refresh.

**Checks (hand-off tests).** A gate opened in a box: one body, volume exact,
rest 12 s. A dig beside a long lake wakes only the water near it (the
far end stays a body). A ball dropped into a thin-walled tank stays in
it. A settle snaps moving water into bodies. A film on a wide floor
evaporates. The hand-offs give the same digest on 1, 2, 4, 8 threads.

## 25. The water core: fall streams and impulses

Water in the air is a
fall stream, an analytic arc with a delay line (no particle is
simulated); an impact is an impulse on the columns. Units:
Q16 fixed point (`Q = 2^16`): positions in voxels, velocities in voxels
per water step, times in water steps (`S = 30` a second); fill units
`F = 1024` per voxel of height per sub-column.

**Gravity.** `g = 981 · 16 · Q / (100 · S²)` (9.81 m/s² at 16 voxels a
metre; 11,424 at 30 steps a second).

**The lip test** (`solve::falls_over`, pass 3c of every substep). A
limited transfer `q` from donor `d` to receiver `r` across a face with
sill `s` (fill units) falls when

    drop = s - η_r > fall_min_drop          (4 voxels: a cell edge)
    drop > max(0, min(η_d, top) - s)        (deeper than the water over it)

with `top` the face's open top; a body's floor opening needs only the
first. The receiver does not get it: `fallen` sums it per link over the
step, and after the step it pours into the stream of its lip.

**The exit.** An X or Z face pours from the middle open voxel of the
receiving span's sill row on the face, at `(x + 1/2, s + 1/2, z + 1/2)`
on its plane, with the speed `u = |q| · Q / A` (the step's flux over the
open area, voxels a step), at most `MAX_EXIT = 8 Q` (15 m/s). A hole
under head (the donor over the opening's top, the far side under its
sill) and a body's side outlet whose level stands over the opening's
top are jets: both run by the orifice law row by row and leave at

    u = √(2 g H),   H = η_d - (y_lo F + h_open F / 2)    (Q16, by isqrt)

over the opening's middle. Floor openings and a parent span's water
falling into a lower child of its cell (a ledge into a cave) leave
straight down.

**The arc** (`fall/arc.rs`). `p(t) = p_0 + v t - (0, g t² / 2, 0)`,
walked in time steps short enough that no axis moves a voxel
(`dt = Q² / max(|v_x|, |v_z|, |v_y(t)| + g)`), each step's voxel change
taken x, then z, then y. It ends at the first solid (`Hit::Open`: the
last open voxel, whose column span takes the water), the first still
water voxel (`Hit::Water`: its body), or nowhere (unloaded, or more
than 600 steps or 8,192 voxels: the water waits in its delay line).
The trace keeps its fall time and the bricks it passed; a write to one
of them (the journal's, or the core's own) makes it stale, and so does
an exit velocity that moved the landing a voxel (`|Δv| · delay >= Q`).

**The delay line.** A pour at step `n` lands at
`max(n + d, last due)`, with `d = max(1, round(t_fall))`. When the
landing span's water stands at `η > y_hit F`, the fall is shortened to
the surface:

    t = (v_y + √(v_y² + 2 g h)) / g,   h = y_0 - η Q / F

An entry keeps that shortened flight `d_s` (0 for the whole arc), and
its water is placed `along(due) = clamp(f − (due − now), 0, f) Q` along
the arc with `f = min(d_s, D)` (or `D`, the arc's delay, without one).
Entries landing at the same step merge, so the ring holds one entry
per step at most. A retrace clamps every entry to the new fall time
(`due = min(due, now + d)`): water already in the air meets what now
blocks its path. The fill in the rings is counted in the core's fill,
so the ledger balances with water in flight.

**The landing.** Into the span holding an open landing voxel (its tile
made first), and its horizontal momentum on that span's face ahead
along the faster axis:

    Δq = min(fill · |u| / (Q · cv · k), fill / k) · sign(u)

per substep (`cv` voxels a cell, `k` substeps); into a body node of the
flat form; or into `into_bodies` for a body outside it (added after the
steps; a sea's to the ledger). A landing into a finite body faster than
the wake head per sub-row (`fill > wake_head · width`) wakes its tile.
Its speed, for the splash, is

    |v|² = v_x² + v_z² + v_y,0² + 2 g · drop    (drop to the top of the landing voxel)

**Impulses** (`column/kick.rs`). An impulse at `a` with radius `r`,
fill `f` and speed `w` (mm/s): the spans holding layer `a_y` (or the
first under it within a cell) in the cells whose middle is within `r`
of `a` in x and z give `take = min(f, Σ V_i)`, each `take · V_i / ΣV`
(the remainder in key order), and the ring out to `2r` gets it in equal
parts (the remainder to the first in key order): the volume moved is
exact. Every X or Z face between two such spans takes the outward flux

    q = w · 16 Q / (1000 S) · A(η) / (Q k)      (away from a's plane)

so the wave runs from there under the column solver. The body water at
`a` (or under it) wakes first. A blast (`objects::blast_impulse`) is
the blast's shape in integers: reach `force · reach_cm · 16 / (1024
· 100)` voxels in 4-128, `r` half of it, `f = (2r + 1)² · 64 F` (its
disk's water, at most what it holds), `w = force · speed_cm_s · 10 /
1024` mm/s at most 15 m/s. An object entering water (its box holding
water now and none for the last `LEFT_TICKS` = 10 ticks, half a
second, faster than `object_wake_mm_s`): `a` the box's centre column
at the highest wet layer in it, `r = max(⌊max(Δx, Δz) / 2⌋, 3)` (3: a
cell's middle is within it from any of its voxels), `f` the box's wet
voxels times `F`, `w` its downward speed. Under the sea's waves
(`sea::waves_over` at its position, within half the box's
height) the box is lowered by `ℓ = round(S - y_r)` voxels, the drawn
surface `S` over the rest level `y_r` (§39a), so a float a crest lifts clear of the
voxels at rest is still in the water; with `u` the surface's velocity
the speed tested is `min(|v - u|, |v|)` (a wave washing over a still
thing is no entry, nor is a float a wave sets down) and `w` the
downward speed of `v - u`. Each object in the water keeps its ticks
out (0 while its box holds water); one out for `LEFT_TICKS` has left.

**Splashes** (for the sound, presentation only): an impulse that moved
`take > 0` and a landing that woke a tile (one per tile and tick), with
energy `E = ½ m |v|²`, `m = fill / F / 4096 · 1000` kg.

**Saves.** A stream
keeps its lip key, exit point and velocity, width, idle steps and ring
(due, fill, shortened flight) by absolute water step
(`first_step(t) = ⌈t · steps_per_tick / (120 / S)⌉`); its arc is traced
again at the next tick. The objects in the water are kept by serial,
each with its ticks out (a `u8`).

**Checks (stream tests).** A tank on a tower opened over a pit 5 m down:
first water 22 ticks after the edit (`√(2h/g)` is 20.2), water in flight
before. Water placed 2.5 m up lands 16 ticks after (14.3). A slab placed
under a running fall moves every landing onto it. A jet from a holed
tank lands at x 33 (the orifice speed says 34), none at the wall's foot
first. An impulse on a pool: mass exact, the middle lower than the ring
the tick after, one body again. A block dropped into a pool wakes it,
splashes, and settles to one body with the mass exact every step. A
core restored from a record with water in flight goes on alike. The
streams and an impulse give one digest on 1, 2, 4 and 8 threads.

## 26. The water core: flooded passages and pressure

Water pressure (without air pressure) in submerged passages. Units as §23.

**The face update in Q16.** §23's steps 2-8 run in Q16
fill units per substep to the end and `FluxLaw::flux` returns `Q₁₆`.
The solver keeps per face the whole flux and its carry,

    Q = trunc(Q₁₆ / 2¹⁶),   c = Q₁₆ - Q · 2¹⁶   (|c| < 2¹⁶, the sign of Q₁₆),

and the next substep's own momentum (step 2's `q_0`) is
`(Q · 2¹⁶ + c) / W`. The limiter and the transfers use `Q` (whole fill
units: the mass stays exact); a face the limiter cuts keeps no carry, a
face the snap clears loses it, and a relink adds the old faces'
`Q · 2¹⁶ + c` onto the new one. Why: gravity's push, step 4,

    15696 A Δη / (100 · 1024 · Δx · S² · k²) < 1  ⟺  A Δη < 23,486 k²,

is under one fill unit wherever the face holds under about a quarter
voxel of water, so truncated each substep it would be nothing and a thin
sheet would stand at slopes of tens of fill units a cell. With the carry
it builds up flow over substeps
(test `a_thin_sheet_builds_up_flow_below_a_fill_unit`). The carry is
momentum below a fill unit, never water: a save (which settles the
columns into bodies first) drops it and
loses nothing. Also: a face passes nothing out of a side whose
level `η_d` stands under the face's sill, `η_d < s` (`solve::held`).

**Joins (`column/snap.rs` `joining`).** A span `s` closed above
(no parent, not open above), wet, with a side or floor link from body
`B` whose level `η_B > top(s) · F` is pressed at `P(s) = max η_B`. Then
through x/z faces with open area under `max(η_i, η_o)`, a full span `o`
(`V_o >= capacity_o`) is pressed at `P(o) = P(i)` when

    top(o) · F < P(i)   and   P(o) < P(i),

pushed again whenever its `P` rises (a fixed point: `P` only grows,
over a finite set). Every pressed span snaps into its body whatever it
is doing; the body takes its fill. A full span over the pressing level
never joins: that is a tube over a crest, held or draining.

**Held water.** From §22, a held group `h` with anchor `a` (the
highest pool layer touching it) stays held while `a · F < η` and it has
not surfaced:

    surfaced(h, η_r) ⟺ ∃ v ∈ h, d ∈ {±x, ±z, -y}:  v_y · F >= η_r  and  v + d is air

(air: open, holding neither still nor column water; the floor of `v`
as the anchor rule measures a dry layer). The reference `η_r` is the
body's level `η`, or for a body with no free surface (no pool; its
level is its top by convention)

    η_r = max { (w_y + 1) · F : w ∉ body, w beside h (6 neighbours), w still or column water }

or `-∞` when it touches no water (any air opening breaks it). A
surfaced group is cleared at the next wake (`Bodies::wake_held`): each
voxel takes `F` from the body's volume (held water stands full; all of
it when nothing else is left) into the span now holding it (§24's
`take_in`). A group whose anchor dried leaves as a body of its own,
which the same rule then drains, unless it meets the body's other water
(6 neighbours outside it): then it stays held. The broken
set is found again from the state at the end of every tick, settle and
restore.

**The pressurised mouth (`solve::submerged`).** A body's side link
whose higher side stands over the opening's top `y_t · F` (and is not a
free jet, §25) is capped, row by row of its face table `c_r` from
`y_lo`:

    |Q| <= Σ_r c_r · orifice(η_hi - max(η_lo, (y_lo + r) F + F/2))

with `orifice` the §22 flow per substep, `0.6 · (1/16 m)² · √(2 g h)`.
It caps the face law instead of replacing it: a side link's face table
ends at the body's outlet rows, under its level, so "over the top" holds
for ordinary outlets too, and as a cap it leaves free-surface outlets
alone.

**Checks (pressure tests, `water/core/pressure.rs`, mass every tick).** A
basin (24 x 24, 28 deep) opened through a gated tunnel (8 x 6, under a
20-voxel ceiling) to a shaft (16 x 16): one level within a voxel at the
shared volume's y -15.4 (16,128 voxels over 832 a layer above the
ceiling), the tunnel full, rest 5.3 s. A lake (32 x 24) and a sealed
cave (32 x 24, ceiling y -8) joined by a 4 x 4 hole between their
floors: the cave's top within a voxel of the lake's at y -18.1, rest
18.5 s (the two-tank orifice estimate `t = 2√Δh₀ / (C_d a √(2g) (1/A₁ +
1/A₂))` gives about 23 s). A primed siphon over a crest 12 voxels over
the tank's surface: the tank ends with its top voxel in 11-13 (its
intake's top layer is 11), the pit holds the rest, the tube is dry and
no body holds water, rest 9.7 s. Each on 1, 2, 4 and 8 threads: one
digest, world hash and ledger.

## 27. The water core: lips, rivers and still bakes

Fill units `F = 1024` a voxel; a tick is 6 clock
steps (3 at 60 Hz, 1.5 water steps).

**No sources.** There are no springs, sinks or placed sources. Water
enters the world only by terrain generation and commands, so
`voxels·F + core fill + ledger` is constant every tick with no source
term. A generated river is still water at the level of the sea or lake
it joins, part of that body.

**Groups.** Every `P = bake_ms · 30 / 1000` water steps (150 at 5 s)
the nodes are the wet tiles, the streams with water in flight or
pouring (and their lip's tile), the tiles they land on, and the bodies
the columns link or the streams land in or leave (a spill point's
stream). Edges: wet tiles side by side, a stream to its lip and landing
tiles, a stream or tile to its bodies. A body `B` is *busy*, not a
node, when it is a sea, already in a bake, or

    V_B(now) - V_B(last check) > F

and a group touching a busy body is busy. Groups are the union-find
components (the smaller root wins, nodes in key order).

**Still.** A group with no streams, no busy
body and at least one tile freezes when every wet span `i` of its
tiles is quiet,

    c_i >= Q   (the quiet clock, §24, which reads the reach rule)

and no face of its tiles or body links carries flux or fractional carry.
The checks keep only each touched body's volume at the last check, for
the busy test. Resting-sheet freezing (§36) also freezes each
tile the last step found at rest, alone, every
`rest_freeze_ms · 30 / 1000` water steps (§36). A frozen tile keeps its
water out of the solver and its bodies keep `V_b`; nothing feeds a
bake, so it moves no water and the mass is exact.

**Thaw.** A bake thaws where it was when a write lands in or beside its
tiles or in its bodies' bricks, an impulse strikes it, a stream lands in
it, wet columns or active water stand beside or above it, a body's
opening with head over it lies in it, its bodies' volume changes (evaporation
included) or its water soaked away.

**Saves.** The frozen tiles'
state per span `(V, quiet steps, quiet level, fed)` and per face
`(Q, c)`, in order, over each tile's window; their body
links' `(Q, c)`; per bake its id, the step it froze at, its tiles and
its bodies with their frozen volumes. A load builds each tile again from
the world over its window (a tile whose span or face count no longer
matches thaws its bake). A settle keeps only the frozen tiles and
restarts the checks (`P`'s count, the last groups), as a load starts
them, so the saved and the loaded run check alike.

**Checks (bake tests).** A lake (32 x 48) standing 4 layers
over a 4 x 8 notch drains by the weir law to 0.12 voxel over the notch's
floor in about 75 s; the fall stops (`tests/water_lakes.rs`). The
siphon saved at ticks 10, 20, 78 and 79 replays alike for 60 ticks.

## 28. The water core: consumers

Fill units `F = 1024` a
voxel; `s` water steps a second (30) of `k` substeps each; a tick is
`n = 6` clock steps.

**Velocity.** A wet span's velocity along axis `a` is its faces'
flux over their open area at the last substep, summed in integers over
the faces on that axis (body links left out):

    u_a = (Σ_f Q_f / Σ_f A_f) · k · s / 16   m/s

`Q_f` in fill units a substep, `A_f` in sub-rows times fill units (the
open area under the higher of the face's two levels), so `Q/A` is
voxels a substep. The speed is then capped at a Froude number of 3 for
the span's depth `d` (fill over its floor, at least a voxel):

    |u| ≤ 3 sqrt(g d)

(a film one fill unit deep has almost no open area, so
`Q/A` can read hundreds of m/s; a steep shallow flow runs at a Froude
number of 2 to 3.) A stream voxel's velocity is its
arc's there. The
sampler at a point: the span or stream voxel holding it, else the one
under it (a floating point just over the surface), else the river
layer. Floats here never feed back into the water.

A body's `V_b` change (such as a game's `add_fill`) thaws its bake.

**Soaking.** A span over porous ground has the soak rate

    σ = Σ_{open sub-columns of its floor layer} ρ(material under it)

(`ρ` the material's porous rate, fill a clock step). Each tick an awake
span loses

    t = min(σ n, V),   V -= t,   soaked += t

for the soaking spans only: those whose group
(wet spans joined by any link between two of them, and parent to
child) holds no pool. A group holds a pool when a member stands deeper
than the reach rule's `DEEP` over its floor, `η_i − y_i F > 4F`, rests
on a body, or opens on a body's water (a Side or Down link whose body
level is over the opening's floor). A pool's water is sealed as the
body it snaps into is; otherwise a lake woken into the columns would
feed its soaking shallows for ever. Frozen
tiles apply the same rule over their stored links. While a soaking
span's water stands under `F` over its floor its quiet clock stays 0
(it soaks away instead of snapping); bodies do not soak.

**Sound.** Per level 0 brick, over the wet spans' layers `y` (open
sub-columns `m_y`, the layer's share `min(1, (η - y F) / F)`) and the
stream voxels (one voxel each):

    flow  = Σ (|u_x| + |u_z|) / U · w,      w = m_y · share
    foam  = Σ 255 w   over water with |u|² > u_foam²

with `U` = `FLOW_UNIT_M_S`, the sound's flow unit, summed per brick
in key order. §23 has the CFL count and flux rescaling.

**The reference dam break.** The box's inside `[-96, 96) x [0,
64) x [-16, 16)` voxels in a 4-voxel stone shell open at the top, the
reservoir `x < -72`, `y < 32` (24,576 voxels, 25,165,824 fill), the dam
`-72 ≤ x < -68`. After 20 ticks (the reservoir a body) an edit command
removes the dam; the core digest 600 ticks later is
`0x3dd8a3d07ff2cdec` (`CORE_DAM_BREAK_600` in `water/reference/v2.rs`),
the same on 1 and 3 threads, with the water exact.

## 29. The water core: drawing columns and streams

Sources: `core/present.rs`, `core/heights.rs`, `core/flow/arcs.rs`,
`core/sheets.rs`, `water_moving.wgsl`, `water_falls.wgsl` and
`lithium_core::water::walk`; see water.md "Drawing columns and
streams". Presentation only: it reads the published flow snapshot and
writes nothing back. Levels and heights are in fill units, `F = FILL` =
1024 a voxel, from `y = 0`; a cell is `Δ = 4` voxels.

**The surface** (`heights/surface.rs`). For a wet span of level `η₀`:

1. Its sides. `η±x`, `η±z` are the levels of the spans it shares an open
   face with (`Adjacent::sides`; the nearest level when several share
   it). A side without one is `min(η₀, 2η₀ − η∓)` (`η₀` when the opposite
   side has none either): a front thins toward its dry side, water at
   rest against a wall stays level.
2. Its estimate at corner `(sx, sz)`, with `η_x`, `η_z` the sides at the
   corner and `η_d = clamp(η_x + η_z − η₀, min, max)` of the three (the
   plane through them): `e = ⌊(η₀ + η_x + η_z + η_d) / 4⌋`.
3. Its rise over two cells, `r = (η₊x − η₋x, η₊z − η₋z)`.
4. A corner's height is `⌊Σ e_i / n⌋` over the spans around it: the
   span, its connected neighbours across the corner's two sides, and the
   diagonal one reached through either (`n` 1 to 4). Its slope is `Σ r_i
   / (2Δ F n)` and its foam the mean of theirs. Spans connected all the
   way round a corner sum the same set, so their patches meet there.
5. The height a tick before is the same span's last one, matched by
   (tile, cell, floor); a new span's is its floor; a span gone since the
   last build is drawn once with its last heights before and its floor
   now.
6. The lip (`heights/lips.rs`). For each sheet of the snapshot (not
   vertical) whose newest water has fallen under a voxel, `y_exit −
   y(t_start) ≤ 1` (a steady stream's is a water step out, `g / 2 sps²`
   ≈ 0.09 voxel at 30 steps a second), whose exit lies on a cell edge
   (`round(p_exit) ≡ 0 mod Δ` along the stream, within 0.01): every
   corner point of that edge under the sheet's drawn width gets the cap
   `c = round(F (y_exit − ½ + d(0)))`, the sill (the sheet's bottom,
   `sheets::offset`) plus its thickness at the exit; the lowest cap and
   every direction when several streams share a point. A span with a
   corner on a capped point and `f F ≤ c` takes `h = min(h, c)` there,
   and with the drop `δ = h_old − c > 0` its slope along each direction
   poured in `∓ round(32 δ / (Δ F))` (down along the stream, one cell's
   run; clamped to `i8`). Every cell sharing the point applies the same
   cap and drop, so step 4's agreement holds. The caps are a list in
   point order built once a snapshot, looked up by binary search.

**The page** (`lithium_core::water::HeightPage`, 19 words; `pages.rs`).
A brick holds 2 x 2 cells and 3 x 3 corners. Corner `k = cx + 3 cz`:
its height now and before as `i16` steps of 1/32 voxel from the brick's
lowest layer (`round(32 (h − 8 F b_y) / F)`, halves up), its slope as two
`i8` steps of 1/32, its foam in 6 bits (`⌊(63 φ + 127) / 255⌋`). Cell `q
= qx + 2 qz`: a bit, and its floor as `i8` voxels from the brick's lowest
layer. Two links: the brick's next page and its first fall page (word
17).
A span is on the pages of brick rows `⌊lo / 8F⌋` to `⌊hi / 8F⌋` (at most
the top 32), `hi` its highest corner now or before, `lo` the lowest of
its corners and its sides' levels (a side without a neighbour counts as
its floor), not under its floor. In a brick it takes the first page of
the chain whose cell `q` is free and whose already written corners equal
its own (height, slope and foam), else a new one.

**Between ticks.** With `β` the share of a tick gone since the snapshot
was first drawn (`clamp((t − t₀) / T, 0, 1)`, `T` = 0.05 s; 1 while the
clock holds still), a corner is drawn at `h = h_before + β (h_now −
h_before)`.

**The walk in a brick** (`moving_brick`; CPU twin `HeightPage::walk`,
`lithium_core::water::walk::surface`, checked against a marched ray in
core and in `lithium_render::water::moving_walk`, shared with picking).
The ray `a + b t` crosses the brick's cells in order (at most three; a
point on a cell's side counts in the cell the ray moves into). In a cell
with corners `h₀₀ h₁₀ h₀₁ h₁₁` and the ray's place across it `f ∈
[0,1]²`, `g(t) = y(t) − bilerp(h, f(t))` is a quadratic in `t` along the
ray. At the cell's entry: `g < −ε` (`ε` 0.02 voxel) and `y ≥` the cell's
floor is the water's **side**; `−ε ≤ g ≤ 0` is the surface there;
otherwise the surface is the first root of the quadratic through `g` at
the entry, the middle and the exit of the cell (still water's
`wave_first_root`). Under the floor is not this cell's water (ground, or
air under a ledge). A brick's chained pages are each walked and the
nearest hit taken; the brick's fall pieces are met up to that hit
(below), and the nearer wins.

**The sheet over bumps.** If the walk finds no water before the world's
hit at `t_w`, the point `p = a + b (t_w − 0.25 / |b|)` (a quarter voxel
in front of the ground) is looked up in its brick's pages and, if its
brick has none, the brick `3` voxels under it. In a wet cell with `p.y ≥`
its floor and `p.y − bilerp(h, f) ≤ d`, `d = min(0.5 + 2 |∇|, 3)` voxels
for the surface's slope `∇` there, the pixel is the water's at `p`, with
foam `φ (1 − (p.y − bilerp) / d)`.

**The walk from inside** (`moving_leave`, `moving_held`,
`water_leave`; CPU twins `HeightPage::leave`, `MovingWater::held` and
`MovingWater::leave`, `lithium_core::water::walk::inside`, checked
against a marched ray; water.md "From under water"). Where a ray that
starts in the moving water leaves it.

*In a page.* The cells are crossed as above. At a cell's entry the ray
is **held** when the cell is wet, `g ≤ ε` and `y ≥ floor − ε` (`ε`
0.02 voxel). Not held in the first cell: this page does not hold the
ray. Not held in a later cell: it left by a **side** at that entry.
Held: with `u = −g` (the depth under the patch, a quadratic in `t`
along the ray), the ray leaves by the **surface** at the first root in
the cell of the quadratic through `max(u, 10⁻⁴)` at the entry and `u`
at the middle and the exit (`wave_first_root`, the walk from above
with the sign turned); without a root it goes on to the next cell,
and past the last it is **within** to the brick's end.

*In a column* (`held`). The layout gives a span pages only in the
brick rows `max(row(lo), top − 31) … top` (above: `lo` the lowest of
its corners and its sides' levels, a side without a neighbour its
floor), so a point deep in a body lies in a brick without a page. For
a point `p` in cell `q` of its brick, the bricks `b₀, b₀ + 1, …` up
its column are looked through, at most `COLUMN` = 64 (32 m) and not
past the top of the water's box. In each, of its chained pages with
`q` wet and `bilerp(h, f) > y` (`y` the point's height from that
brick's base): one with `y ≥ floor` holds the point, `bilerp − y`
under its surface (a floor at the page's least, −128, stands for any
below it); otherwise the span stands on a floor over the point (the
ground, or air under a ledge) and the point is out. Past the box's top
it is out; past 64 bricks without a span it counts as in.

*Along the ray* (`leave`). The ray `a + b t` is followed brick by
brick from `t₀`, at most 128 bricks: `p = a + b t`, the voxel on axis
`i` is `⌊p_i⌋` for `b_i > 0` and `⌈p_i⌉ − 1` otherwise (a point on a
brick's face counts in the brick the ray moves into; by `⌊p⌋` alone a
ray in the face plane with `b_i < 0` exits its brick at once, steps on
by `10⁻³` voxel and is in the same brick again until the bricks run
out), `t_x` the brick's exit. A flag `ask` starts false when the
caller knows the ray is in the water at `t₀`.

1. A brick that is **full** (the brick above has a first page with all
   four cells wet and every floor `≤ −8`, a brick or more under it) is
   in the water whole: `ask ← true`, on to `t_x`.
2. Else its chained pages (the first 4) are tried in turn from `t_s =
   t`: the first that holds the ray there is walked. Surface: done,
   with the patch's normal. Side at `s`: `ask ← true`, `t_s ← s`, and
   the pages are tried again from there (water over and under a ledge
   in one brick; 4 times at most). Within: `ask ← true`, on to `t_x`.
3. No page holds the ray at `t_s`. If `ask` is set or the brick has a
   page, the column is asked at `a + b (t_s + 10⁻³/|b|)`: out means
   the ray was never in (`t_s = t₀`) or left by a side at `t_s`; in
   means `ask ← false`, on to `t_x`. A brick without a page is passed
   without asking while `ask` is false: the ray is in the water and
   cannot leave the body sideways without passing a brick of its
   edge, where the span has pages down to its floor, nor upward
   without passing a brick of its surface. `ask` is set again after
   every brick whose page or fullness spoke for the water, because
   the brick after it may lie under a ledge or past a lip, where the
   same pageless silence means out.

The walk ends at the water box's far side (a side there) or at the
caller's limit (within).

*With the world's still water* (`under_exit` in `primary.wgsl`). The
crossing trace gives the first two runs of translucent voxels the view
went through, `[s₀, e₀]`, `[s₁, e₁]`. From `t = 0`: a run with `s ≤ t
+ ½` voxel and `t < e` is gone through, `t ← e`; else `leave` from `t`
(0.05 voxel on after a run; only the first stretch takes the camera's
place in the water as known, later ones ask the column) gives the next
stretch, whose length joins the water path `w`. The view ends at
a surface exit, at a side (after a stretch of pages: the normal of the
nearest cell plane in x and z or brick plane in y; after a run: the
world's exit face, §15b, a top under the waves' normal), or at the
trace's hit; six stretches at most. The pixel's transmittance is the
trace's times `e^{−σ_t w}`.

**The normal** of a surface hit is `normalize(−∇_x, 1, −∇_z)` with `∇`
the corners' slopes, bilinear; of a side, the face of the cell (or
brick) the ray came in by.

**Foam** (`present.rs::span_foam`). Fast: `u_x² + u_z² ≥ u_f²`, `u_f =
foam_threshold / 100` m/s, the span's velocity from its faces' fluxes.
Steep: spans `a` and `b` of neighbouring cells with `|η_a − η_b| ≥
FOAM_DROP = 2F` (a slope of a half over the cell) that share an open
face: some layer `y` in `[max(f_a, f_b), min(top_a, top_b, ⌊max(η_a,
η_b) / F⌋ + 1))` where `a`'s far sub-columns meet `b`'s near ones. Then
`φ = ⌊(96 + 159 r) d⌋` (at least 1), `r = clamp(|u| / u_f − 1, 0, 1)`
when fast and 1 when steep, `d = clamp(h / F, 0, 1)` the depth `h = η −
f F` in voxels; otherwise 0.

**A stream's arc** (`core/flow/arcs.rs`, `ArcFlow`, written with the
snapshot). Per stream with water in flight: its exit point `x₀`
(voxels), exit velocity `v₀` (voxels a second), gravity `g` (voxels a
second²), width `w`, the stretch `[t_s, t_e]` of seconds from the exit
its water is on (the newest delay-line entry's `along` to the oldest's,
`t_e` not past the landing; a pour shortened to a column's surface by
its own flight), the thickness `d_s`, `d_e` at the two ends
(§34's `thick` of the entry poured there) and a 7-bit hash of its key.
A stream with no horizontal velocity is vertical: width and both
thicknesses `n = ⌈√w⌉`, its square's side. The arc is

    x(t) = x₀ + v₀ t − (0, g t² / 2, 0),    v(t) = v₀ − (0, g t, 0)

and a sheet's thickness at `t` goes by its flux `q = d |v|`, linear in
the share `σ = clamp((t − t_s) / (t_e − t_s), 0, 1)` of the stretch:

    d(t) = clamp((q_s + (q_e − q_s) σ) / |v(t)|, 1, MAX_SHEET)

(`MAX_SHEET` = 12): it thins as it speeds up.

**The cut** (`sheets::cut`). The parabola strays from the chord over
`[a, a + h]` by `g (t − a)(a + h − t) / 2`, most at the middle: the
sagitta `g h² / 8`. A piece is at most `h = √(8 S / g)` seconds (`S` =
`SAGITTA` = 0.25 voxel) and its chord at most `P` = `PIECE` = 8 voxels:
`h ≤ P / max(|v(a)|, |v(a + h)|)` (the speed is convex in `t`, largest at
an end). A stretch under a voxel of travel, `(t_e − t_s) p < 1` with
`p = max(|v(t_e)|, √(g / 2))` (about the time to cover a voxel there,
from rest `g h² / 2 = 1`), is drawn from `t_s' = max(t_e − 1/p, 0)` to
`max(t_e, t_s' + 1/p)`: a voxel long, back toward the exit.

**Where a piece sits** (`sheets::offset`). Its ends are `x(t) + o`, so
the pieces cover the voxels `stream_falls` gives the stream, with
`c(a) = ⌊a⌋ + ½ (w mod 2) − a`: a sheet along x `o = (0, −½, c(x₀_z))`,
along z `o = (c(x₀_x), −½, 0)` (the face of the voxel the arc is in;
the sheet stacks outward from it), a vertical stream `o = (c(x₀_x), 0,
c(x₀_z))`.

**Its bricks** (`sheets::reach`). At each end `i`, with `â_i =
normalize(−v_z, 0, v_x)` across the flow and `n_i = (â_i × v̂_i) d_i`
out to the outer face, the corners `p_i ± r â_i` and `p_i ± r â_i + n_i`
(`r = w / 2`; a vertical stream's end `p_i ± (r, 0, r)`); the box of the
corners grown by `M` = `MARGIN` = 0.25 voxel (the page's rounding and
the ends' lap). The piece goes on bricks `⌊lo / 8⌋` to `⌈hi / 8⌉ − 1`.
The pieces are sorted by brick, then by arc index and piece index, so
the pages are the same whatever the parallel groups.

**The fall page** (`lithium_core::water::FallPage`, 21 words). Four
segments of five words: the end points `p0`, `p1` as six `i16` in
1/16 voxel from the brick's low corner; the half width `r` (6 bits,
1/8 voxel, at least 1: 0 is no segment), the thickness at each end
(6 bits each, 1/4 voxel), foam (6 bits), the stream's hash (7) and
whether it is round (1); the water's flight times `τ₀`, `τ₁` at the two
ends (`u16`, 1/512 s). Word 20 is the brick's next page + 1.

**The piece** (`fall_segment`; CPU twin `FallSegment::meet`,
`lithium_core::water::walk::fall`, checked against a marched ray in
`lithium_render::water::falls_walk`).
With `L = |p1 − p0|`, `u = (p1 − p0) / L` the chord, `e₁ =
normalize(−u_z, 0, u_x)` across and level (`x̂` for a vertical chord),
`e₂ = e₁ × u` outward (the side the arc bends away from), `Δt = τ₁ −
τ₀` and `γ` = `fall_gravity`: the chord is the arc's mean velocity over
the piece, `|v_mid| ≈ L / Δt`, and gravity turns it by `±γ Δt / 2` at
the ends, so the arc's directions there are

    d₀ = normalize(u + (0, κ, 0)),   d₁ = normalize(u − (0, κ, 0)),   κ = γ Δt² / (2 L)

(`u` itself where the sum is next to nothing or turns back). A sheet's
piece is the slab of points `x` with, for `y = x − p0`:

- inner face, the chord: `e₂ · y ≥ 0`;
- outer face, the plane holding `e₁` through `E₀ = (e₁ × d₀) δ₀` and
  `E₁ = L u + (e₁ × d₁) δ₁` (each end's thickness `δ` out from its point,
  square to the arc there): `m · (y − E₀) ≤ 0`, `m = normalize(e₁ ×
  (E₁ − E₀))`;
- sides: `|e₁ · y| ≤ r`;
- ends, square to the arc: `d₀ · y ≥ −λ`, `d₁ · (y − L u) ≤ λ` (`λ` =
  `FALL_LAP` = 0.05 voxel: consecutive pieces share an end plane and
  lap, so the rounding of their shared end leaves no crack).

A round piece (a vertical stream) is `(e₁ · y)² + (e₂ · y)² ≤ r²` within
the same ends. Both are convex: on the ray `a + b t` each plane gives an
entering or leaving `t`, the round side the two roots of a quadratic;
`t_n` is the last entering, `t_f` the first leaving, and the piece is
met at `t_n` when `t_n ≤ t_f` and `t₀ − ε ≤ t_n ≤ t₁` for the ray's
stretch `[t₀, t₁]` in the brick (`ε` = `FALL_EPS` = 10⁻³; a ray that
came into the piece before the brick met it in the brick before). The
nearest piece of the brick's first `FALL_CHAIN` = 12 pages wins.

**The normal.** At `s = clamp(u · y / L, 0, 1)` the arc's own normal is
`n(s) = e₁ × normalize(u + (0, κ (1 − 2s), 0))`: the outer face takes
`n(s)`, the inner `−n(s)`, so the pieces of a sheet shade as one curve.
The sides take `∓e₁`, the ends `−d₀` and `d₁`, a round side its radial
direction.

**Streaks** (`fall_foam`). With the clock `T` (`wave_time`), the
water's flight time at the point `τ = mix(τ₀, τ₁, s)` and lane `ℓ =
⌊(e₁ · y) / 2⌋` across the stream: `h = hash(stream, ℓ)`, the pattern's
coordinate `P = τ − T + 97 U(h)` (a pour's time, so a band rides with
its water), band `k = ⌊P / (S_f (0.75 + 0.5 U(pcg(h))))⌋` with `S_f` =
`fall_streak_s` (0.35 s), `ρ = U(hash(stream, ℓ, k))`; foam `min(φ,
W)`, `W` = 1 for `ρ ≥ 0.33`, `c` for `ρ < 0.22`, else `(1 + c) / 2`, `c`
= `fall_clear` (0.3). Streaks off: `φ`. `U` is a uniform 0..1 from a
hash; a stream's pieces foam `φ` = 1 (255 on the page), or 0 for a
liquid without a foam threshold.

**Layout** (`water/present.rs::fill_grid_within`). The height pages
(brick key order, a brick's in chain order) and the fall pages are
merged by brick key: a grid cell per chunk of their box names a table of
512 bricks, a table entry the brick's first height page, each page the
next, the first also the brick's first fall page, each fall page the
next (a brick with only a fall gets an empty height page). Limits: 2¹⁶
chunks, 2¹² tables, 2¹⁷ height pages, 2¹⁶ fall pages; over one, only the
bricks in the level 0 window's chunks, then what fits in key order (a
brick's fall chain cut short where the fall pages run out).

## 30. The water core: presentation events, GPU drops, edges, rings and waves

Presentation only: nothing below is hashed, saved or read by the simulation.

**Events** (`core/events.rs`), from the state a tick leaves, with `Q =
2^16`, `F = 1024` fill units a voxel and `s` water steps a second:

- Arc of a stream with delay line `(due_i, fill_i)`, delay `D` steps and
  traced fall time `T` (Q16 steps): `along(due) = clamp(f - (due - now),
  0, f) Q`, `f` the entry's own flight (`D`, or less for a pour shortened
  to the columns' water, §25); the water spans `start = along(due_last) / (Q s)` to `end =
  min(along(due_first), max(T, Q)) / (Q s)` water seconds after the exit;
  its flux is `(Σ fill_i / n) / F · s` voxels a water second; velocities
  are `v_Q · s / (16 Q)` m/s.
- Landing when the oldest water lands this step or the next (`due_first
  <= now + 1`) and the arc has a hit: at `p(T) = from + v T - g T² / 2`
  (Q16, `g` in Q16 voxels per step²), on the struck water's top or the
  open voxel's floor, arriving at `(v_x, v_y - g T, v_z)`.
- Impact per splash: `amount = fill / F` voxels, speed straight up; ring
  strength `clamp(amount · speed² / 16, 0.25, 1)`.
- Fast: a wet span with `|u|² >= u_foam²` or a drop of `FOAM_DROP` (2
  voxels) to a face-sharing neighbour; past 1,024 every `ceil(n /
  1024)`-th in key order.
- Dry-cell ring: per tile, the cells wet in the last snapshot
  and in none now, at their mean centre and highest level, strength
  `clamp(n / 16, 0.3, 1)`. At most 16 rings a tick.

**Spawn shares** (`passes/spray/water/spawn.rs`) for a frame of `Δ` water
seconds (world `dt` times `time_scale`, at most 0.1): an arc of width `w`
throws `r_arc · w · (end - start) · sqrt(clamp(flux / w / φ, 0, 1)) · Δ`
(`r_arc` 120, `φ` 4 voxels a second per voxel of width); a landing
`r_land · w · clamp(|v| / 10, 0.1, 1.5) · Δ` (`r_land` 120); a fast
surface `r_fast · |u| · Δ` (3); an impact `min(6 · amount, 2048)` once.
The fraction rounds up when a hash of the frame and the event is under
it. Past 8,192 a frame every group is scaled by `8192 / total` (at least
one each).

**Drops** (`water_spray.wgsl`), in voxels from the presentation anchor
and voxels a water second, gravity `G = 9.81 · 16`, drag `k` (0.6):
`v.y -= G Δ; v /= 1 + k Δ; p' = p + v Δ`. If `p'`'s voxel is liquid the
drop is gone; if solid, a floor (the cell below along y is solid) or the
third wall ends it, else each blocked axis keeps `p` and reflects its
speed by `-0.15`, and `v.y = max(v.y, ρ |v_xz|)` (`ρ` 0.8, the run-up).
A drop lives `0.12-0.42` s on an arc, 1.2 s off a fast surface, 3 s
otherwise. Spawns: an arc's drop at `t ~ U(start, end)` on the parabola,
across the sheet by `U(-w/2, w/2)` perpendicular to the horizontal
velocity (a vertical stream: its square), thrown off by `8-24` voxels a
second in a random direction; a landing's within `sqrt(U) w / 2 + 0.5`
of it, up `(0.4-1) · s · 48` and out `(8-32) · s` (`s =
clamp(|v| / 10, 0.1, 1.5)`) plus a quarter of the horizontal velocity;
an impact's on a ring of radius `w (0.6-1)`, rising at `min(|v| (0.15-0.4),
72)` and out at 0.3-0.7 of that; a fast surface's over its cell, with
`(0.7-1.2) u` plus up `(0.3-1) · 24 · clamp(|u| / 4, 0.2, 1)`. Drawn at
`floor(p) + 0.5` (snapped) as a cube of edge `size` (1 voxel); not past
96 m or off screen by more than 20 %.

**Edges**: the smooth surface's (§29).

**White rings** (`water_white`). For ring `(c, t₀, σ)` and look `(v, w,
L, W)`: at age `τ = t - t₀ ∈ [0, L]`, a top face of a level 0 water voxel
whose centre `x` satisfies `| |x - c| - v τ | <= w / 2` gets foam `max(f,
clamp(σ W (1 - τ / L), 0, 1))` (defaults `v` 6 voxels/s, `w` 1, `L` 1.6
s, `W` 0.85).


## 31. The water core: scheduling and budgets

**The tick, rotated.** With `P` a tick's preparation (the
journal, wakes, intake, rebuilds, the flat form, loads, kicks), `S` the
step (`steps` water steps) and `C` its completion (body fill, deferred
pours, landings, snaps, bakes), tick `t` runs `C(S_{t-1}) P_t` and
`S_t` runs after the state hash, on the pool or at the start of tick
`t+1`. The water operations run in the order `P_t S_t C_t P_{t+1}`. The
bodies' book walks the journal plus the core's own writes of `C`. A
pour whose arc must be traced is kept with the step it was poured at
and traced at `C`: due `now_pour + d(arc)`.

**Classes.** With `c(·)` the CFL count (`⌈1000 c / (α Δx)⌉`,
at most 16), a tile's need is `max(c(√(g h)) over its wet spans,
c(|u| + √(g h)) over its faces)`; the step's `K` is the largest. For
`K ≥ 4` a tile takes `k_t = K / 2^j`, `j` the largest with `2^j | K` and
`K / 2^j ≥ need`; a face `k_f = max(k_a, k_b)`, a span `max(k_t, k_f
of its faces)`. Substep `s ∈ [0, K)` runs the faces with `K / k_f | s`,
i.e. `k_f ≥ K >> min(tz(s), tz(K))` (`s = 0`: all). A face's flux `q`
is per its own substep: at the step's start `m ← m K_old / k_f`, at its
end `m ← m k_f / K` (Q16 momentum `m = 2^16 q + carry`, truncated
toward zero); the law reads a neighbour's flux as `q_n k_n / k_f`.
A tile sleeps (`k_t = 0`) when every face touching it has `q = carry =
0` and `|η_a − η_b| < dead-band`, or `max(η) < sill`, or
`max(η) ≤ sill` (a body link: `max(η) ≤ sill`; a body over a span:
`η_body ≤ floor`): the law gives 0 there.

**Budget.** `W = Σ_spans k_span` over a tick's steps, per step
`W / steps`. At a look (each water step), if `W / steps >
B`: the wet groups (union-find over faces open under the higher level
and stacked spans) sorted by `max over anchors of −d²` of their nearest
tile (`d²` horizontal, tile centre to anchor chunk centre), farthest
first, ties by lowest span; snapped while the remaining work `> B / 2`.
A wake of tile `k` waits while `W / steps > B / 2` and `d²(k) >
(16 · budget_near_m)²`.

**Full stepping past the budget.** A step whose running work still
exceeds `B` after holding distant groups runs whole at the nominal rate
`S`, letting frame rate absorb peak load rather than slowing water time.

## 33. The water core: bounded refreshes, seas and the frontier

**The window.** Let `C` be the brick columns a body's water or
open voxels changed in since its last refresh, `W = C ⊕ 1` (one column
of margin) over the body's brick rows plus one each way, and `R` the
ring, the columns of `W` not in `C`. A refresh re-finds inside `W`:
the water's parts (3D floods that stop at other bodies' water), the
pool (layer floods from the top), held groups, and the region (air over
the pool, air over the region, the partial top layer's side air), all
from seeds inside `W`. Every path from outside `W` into `C` crosses
`R`, and `R` is unchanged, so if the pool and region rows found on `R`
equal the stored ones, the stored rows outside `W` still hold and the
rows inside `W` are the full refresh's rows. Otherwise, or when more
than one water part reaches outside `W` (a split of the body itself),
or `|W| > |body| / 2`, the refresh runs in full. The cap: a spill or
contact found in `W` under the stored cap, else the stored cap if the
new counts still fit under it, else explored again from it over all
columns. The level `λ = f⁻¹(V)` from the spliced counts; writes in `W`
and, outside it, only the layers between the old and the new level.

**Seas and the frontier.** A sea has `λ` fixed and `V` not kept;
what it gives or takes is booked `sea`. A body is a sea when its flood
stops at `2^24` voxels or when it is a sea and reaches the frontier. A
finite body that reaches the frontier stays finite: its region's
floods read unloaded voxels as walls, the water it owned past the cut
stays owned while it is water, and an excess at a frontier cap waits
(`relevel` keeps it). The share of a departed chunk's water,
`share(λ, cells)`, leaves with it to `sea` and comes back by intake.

**Where the frontier lies for the water.** With `L` the loaded
level 0 chunks and `I` the window's chunks one in from its faces (the
whole window without a chunk base), the columns read a chunk of `L` as
open and every other as a wall, and the bodies read `L ∩ I`. Column
water in a chunk outside `L ∩ I` is drained at the end of the tick to
the park: per chunk `k` the entry voxel `v_0` (the first drained span's
floor, key order), the fill `f` and the most drained in one tick `r`
(`Ledger::parked` books it), and once `k ∈ L ∩ I` again `min(f, r)` is
poured back at `v_0` each tick; the ledger balance holds with it.

**Spill budget, sill rule, water over the cap.** A layer's air
flood stops at a spill once it covers `max(4 V / FILL, 4096)` voxels.
At the cap layer `y_c`: a spill there is the cap even where other
water touches the layer. Its point: the flood visits brick
columns in FIFO order from the seeds `S_y` (the air over the region's
layer `y − 1`, key order); the first visit whose new voxels `m` meet
the spill mask `a_{y−1} ∧ ¬R_{y−1}` gives the point, its lowest bit
(z, then x). A stopped flood's visits are a prefix of a full one's, so
the budget never moves it; a bounded refresh that finds a spill under
its stored cap floods layer `y` whole from `S_y` (stored rows outside
the window, its own inside) up to that first visit. At a contact with excess `E`, bodies `B_i`
touching the layer: if some `λ_i < y_c FILL`, `E` goes to it (`add_fill`;
a sea books it); else the body and every `B_i` merge (the lowest id
keeps) and are found again from all their seeds. Pool voxels with
`y ≥ y_c`, held ones excepted, are cleared with the excess or when no
excess waits.

**Share of a split.** Splitting cells `S` off a body of volume
`V` at level `λ`: `share(λ, S) = (|S| − n_top) FILL + n_top (λ mod
FILL)`, `n_top` the voxels of `S` in layer `⌊λ / FILL⌋` when `λ` is
inside it. A body with `λ = 0` (not levelled yet) uses `λ' =
fill(owned, V)`: walking the layers of its own voxels up from the
lowest, `n_y` voxels each, the first layer with `V_left < n_y FILL`
gives `λ' = y FILL + ⌊V_left / n_y⌋`. The share is at most `max(V, 0)`.

**The snap's crossing rule.** For a face with table `t` from
layer `y_lo`, sill `y_s` (its lowest open layer), and side levels `η_a,
η_b`, `hi = max`, `lo = min`: the spans join in the snap's groups and
the peel's collar test when `A(t, hi) > 0` and (`A(t, lo) > 0` or `hi −
y_s FILL ≥ film`), `A(t, η)` the face's open area under `η`. Under a
film over its sill water does not run over (the outlets' film rule).

**Islands of the window.** Split `W` into islands
`W_1 … W_m`, the components of its columns joined through their sides.
Water in `W_a` meets water in `W_b` only through columns outside `W`,
so a path between the outside and `W_a`'s interior crosses `R ∩ W_a`.
Per island at most one water part may reach outside (the island's
main part); with one per island every outside piece of the body that
touched the island's unchanged ring still meets that island's one
main part, so the body is joined exactly as it was through the
island. Two parts of one island reaching outside fall back to the full
refresh. The fallback size is `|cols(W)| > |cols(body)| / 2` in brick
columns. A small body `b` meeting one large body
`L` and small bodies `s_i` merges the `s_i` first (their floods stop
at `L`'s water), then `L` takes `b` in; water `b` owns that its own
flood misses joins too when each of its components meets `L`'s owned
water (the full merge floods it from `L`).

**A spill's spread.** A spill of fill `E` at voxel `a`
whose span `s` cannot hold it under `τ` (`E > V_s(τ) − v_s`, with `τ =
(a_y + 8) FILL` when `s` stands at `a`, `τ = λ_s + 8 FILL` when `E` would
fall to `s`) is spread breadth first from `s`: each span `u` reached
takes `min(V_u(τ) − v_u, E_left)`, and its neighbours across faces open
under `τ` (`A(face, τ) > 0`) join the queue in the order +x, −x, +z, −z
and span index. When the walk ends with fill left and tiles missing at
its edge, those tiles are made and built (at most 4 rounds); what is
still left goes to `s`. Mass is exact: every unit lands in a span.

**The lift.** When the walk ends with `E_left > 0` and
nothing missing at its edge (everything reached is full to `τ`), `τ`
rises by `8 FILL` and the walk starts again with its own 4 rounds, at
most 8 lifts. If
the last walk ended with nothing missing at its edge, the rest `R` goes
to the spans `S` that walk reached, to the one level
`λ = max { l ∈ [τ, τ + R] : Σ_{s ∈ S} max(0, V_s(l) − v_s) ≤ R }`
(a binary search over integer levels; `V_s` the span's volume to a
level, `v_s` its fill), each span filled to `λ` in walk order; what is
left (less than one level unit's room) goes to `s`. The fill is kept
exactly; one thread, walk order: the same on every thread count.
The rounds and lifts walk the same graph again, so a
span's sides (per direction the cell beside it and, per span there, the
first layer `y_f` of the face they share) are found once per spread and
kept until a build makes their tile or a tile beside it again; a face
is open under `τ` exactly when `y_f FILL < τ` (`A(face, τ) > 0` holds
iff the face's first layer, which has an open face, lies under `τ`). `λ`'s search
gallops up from `τ` by `FILL, 2 FILL, 4 FILL, …` before it bisects; the
room `Σ max(0, V_s(l) − v_s)` does not fall as `l` rises, so the level
found is the same. Each span takes its whole room at `λ` (their sum is
at most `R`), so the order they are filled in changes nothing.

**The wave cap.** Linearise one face's update (§23)
about rest: per substep `q' = d q − κ Δη`, `η'_a = η_a − q'/S_a`, with
`κ = g A Δt² / Δx` (fill units a substep per fill unit of level
difference) and `d` the q-centring's factor on the mode (`θ + (1 − θ)
cos ξ` along the face's axis). For a mode of stiffness `λ` (an
eigenvalue of `S⁻¹ L`, `L` the faces' `κ`-weighted graph Laplacian) the
two-by-two step has trace `1 + d − λ` and determinant `d`, so it damps
the mode only while `λ ≤ 2 (1 + d)`. The checkerboard (`ξ = π`) has
`d = 2θ − 1`, so the bound is `λ ≤ 4 θ`; on a regular grid its
stiffness is `λ = 8 C²` (`C = √(g h) Δt / Δx`), so the step is stable to
`C = √(θ/2)` = 0.632 at θ = 0.8, while the CFL rule (§23) runs a
substep up to `C = 0.7`. A cell cut by a wall off the grid has a
smaller `S` for its faces: a one-voxel strip beside full cells raises
`λ_max` 16 %, a 1 x 1 corner 33 % (numerically, 12-cell basins). The
cap bounds each span's row of the symmetric matrix `S^{-1/2} L S^{-1/2}`
(Gershgorin, an upper bound of every `λ`):

    λ_i = Σ_f κ_f (1/S_i + 1/√(S_i S_j))      (a body's side: 1/S_j = 0)
    keep_f = min(1, L/λ_a, L/λ_b)

and the face's gravity term is multiplied by `keep_f` (Q16, once a
water step from the levels and surfaces at its start, `κ` at each
face's own class substep). Every row is then at most `L`, so every mode
is damped; where `λ_i ≤ L` the face is unchanged. A regular cell's row
is exactly `8 C²`, so the cap acts on regular water only where
`8 C² > L` (below).

**The cap's bound.** The characteristic polynomial of the
two-by-two step is `z² − (1 + d − λ) z + d`. For `λ` between
`(1 − √d)²` and `(1 + √d)²` its roots are complex with `|z| = √d`: the
mode decays at the full rate the centring gives it. Past `(1 + √d)²`
the roots are real and one moves out from `−√d` to `−1`, which it
reaches at `λ = 2 (1 + d)`: there the mode neither grows nor decays.
For the checkerboard (`d = 2θ − 1` = 0.6 at θ = 0.8) the two bounds are
`(1 + √0.6)²` = 3.149 and `4θ` = 3.2. Capping the rows at `4θ` would put
every capped row on the neutral line, and a capped checkerboard would
keep its amplitude. The cap bounds the rows by

    L = (1 + √(2θ − 1))² · cap / 1000,      cap = wave_cap_per_mille (940)

(integer: `√d` per mille by `isqrt`, `d` clamped at 0 under θ = 1/2), so
a capped mode decays by `√d` = 0.775 a substep. The 6 % margin covers the
stiffness being taken once a water step: `κ ∝ A`, the face's area under
the upper level, and over a step's substeps a crest raises `A` by its
height over the depth, up to 1/16 of the depth for the waves the cap
acts on. Regular water is capped from `8 C² > L`, `C > 0.59` (about
2 m deep at one substep), and those waves slow by at most `√(L/λ)`.

**A skin voxel.** A rule's write turning body `B`'s
water voxel `v` solid is local when `v ∈ R` (the region), `v + ŷ` is
air, `v` is no seed, no held group holds `v` or a face neighbour, the
body's face neighbours `N(v)` of `v` are one component of `B`'s water
in the block `|u − v|_∞ ≤ 4` without `v` (or `N(v)` is empty), `v + ŷ ∈
R` only with a side neighbour in `R`, and no other body is indexed in
the bricks of `v` and its face neighbours. Then `V ← V − FILL`, `v`
leaves the owned set, `R` and its layer count, outlets with cell `v`
go, and the level is `level_of(V − H)` at the settle (a relevel). The
voxels of one write are judged in order. Mass is exact: the rule's
reaction booked `FILL` for `v`.

**A relevel across a boundary.** With `wet(λ) = ⌈λ /
FILL⌉`, a new level `λ'` in another layer than `λ` is a relevel when
`λ mod FILL = 0`, `λ' < λ`, `wet(λ') = wet(λ)`, and no air beside the
pool's rows of layer `wet(λ') − 1` is outside `R` (a partial top
layer's region takes it in); the body is marked patched (a save
refreshes it in full). Otherwise the body is refreshed.

**Kept parts and the fill level at a sill.** A merge
at a sill `y_c` sets `p = max(p, y_c FILL)`; while `λ ≤ p` every seed is
flooded and a bounded refresh keeps its window's parts that reach
nothing outside, while `p - FILL < λ ≤ p` (the level inside the
sill's layer or at it); `p` clears at a full refresh with `λ` out of
that band, or a save's settle, and a body with `λ ≤ p - FILL` and `p` set
is refreshed in full (once: that refresh clears `p`). A body `A`
over its cap at a sill whose only body there is `L` with `λ_L = y_c
FILL`, `L` bounded-refreshable and `|A| + |L| ≤` the cap, joins `L`:
`V_L ← V_L + V_A`, its voxels and seeds join, its columns are `L`'s
changed columns. The sill rule's "stands under the sill" reads `λ' =
fill(owned, V)` for a body with `λ = 0`.

**Ledges in a cell.** §23's span builder joins a
layer's part `m` to the one span `s` below it that it touches. It
starts a new span `p` at layer `y` instead, with `s` its child (closed
above at `y`), when `m` holds a sub-column standing on solid ground
(`m & ¬open_{y−1} & ¬body_{y−1} ≠ 0`) and `y − floor_s > 64` (or `s` is
open below the window), while the cell has fewer than 200 spans. The
in-cell settle (§23) then moves `p`'s water into `s` while `s` has room,
as a vertical stream when `floor_p − λ_s > fall_min_drop`, so it lands
one fall time `√(2 h / g)` later; a full `s` passes its excess up to `p`.

**A sea stops a layer's flood; a sill nobody holds keeps the excess.**
The layer flood of the spill search stops past its budget at the first
voxel of `S_y = spill_y ∪ (sea_{y−1} ↑)`, the spill voxels and the
voxels over a sea's own water (`Bodies::sea_row`). A body over its cap
at a sill whose contact set `C` has `owners(C) = ∅` and
`C ∩ loose = ∅` keeps `excess` both at the refresh (`at_sill` returns it
as it is) and at a relevel (as for `Cap::Sealed`). The sea's stop can
give a body that meets the sea through a layer its sill there instead of
a spill farther along the layer.

**A large take-in merges instead.** Body `b` (water
`w`) meeting exactly one large patchable body `L` is taken in by `L`
(§33) only when `L`'s window after it, the columns `cols(changed_L ∪ w ∪
changed_b)` grown by one, holds at most half of `cols(bricks_L ∪ w)`;
otherwise `b`'s refresh merges `L` as any merge does: `w ∪ owned_L`, the
flood continued from the halo of `owned_L` only. Both give the body a
full refresh of the same water would: the water set is `L`'s and `b`'s
and what touches them either way, volumes add exactly, the shape is
found once from the merged set. The booking of a write `(k, c)` (brick
`k`, changed voxels `c`) touches body `B` when `c ∩ D(owned_B ∪
region_B) ≠ ∅`, `D` the 6-neighbourhood dilation over `k` and its six
neighbour bricks; it wakes `B` at the first such voxel in bit order when
that voxel is in `D(owned_B)` (a command).

**A level drop inside a patch.** A patch of body
`b` that moves `λ` down from `λ_0` writes clears `C` (the region's
water in the layers no longer wet). Let `W` be `b`'s water after the
writes, `N = W ∩ halo(C)`, `c_lo` the lowest layer of `C`. `W ∪ C` was
one part, so every part of `W` meets `C` and holds a voxel of `N`;
hence `W` is one part when the flood of `W` restricted to the layers
`[min_y N, max_y N]` from one voxel of `N` reaches all of `N` (a
sufficient test, exact where it answers yes). With every held group's
anchor under `c_lo`, no held voxel touched `C`, so the pool and the
anchors are unchanged under `c_lo` and the pool from `y0 - 1` up is
`W` minus the held cells, `y0 = min(c_lo, ⌊λ/F⌋)` (the second only
when `λ` is inside its layer). `analyse`'s immersion over layer `y`
reads only the region's air of `y - 1`, the seeds of `y`, the pool of
`y`, the world at `y - 1 .. y + 1` and the body's water there; under
`y0` none changed, so its rows there are the stored ones and the
immersion continued from `y0` (`prev = rows(y0 - 1) ∖ pool(y0 - 1)`,
`cum = Σ_{y<y0} counts`, top = the pool's top + 1) is the full
refresh's. When its rows for `y0 ≤ y < ⌈λ/F⌉` (the wet layers) are the
stored ones, `level_of` gives `λ` again with no excess and the full
refresh writes nothing: its body is the patch's with the climbed
layers, cap, contacts and top. Otherwise the body is refreshed in full.

**First sight in turns.** A tick's first-sight work
`S` starts at 0 with budget `B = SIGHT_PER_TICK` (2^22). Bodies waiting
for their first refresh are released in the order found while `S < B`,
each adding its voxels `n`. The scan looks at the `max(1, ⌊(B/4 −
S)/128⌋)` loaded unscanned chunks nearest the anchors (by `distance2`,
ties by key; at most `SCAN_PER_TICK`, below) and adds 128 a chunk
taken in.
With `U` the streamed water in no body (loose, not placed), discovery
is unchanged when `S + 2U ≤ B`. Otherwise placed water is found first
in key order, then, while `S < B/2`, the streamed brick nearest the
anchors (brick centre to anchor chunk centre, squared, ties by key)
seeds the next flood; its `n` voxels add to `S`, and a new body is
refreshed now if `S + n ≤ B` (adding `n`) or waits. Every quantity is an
integer count of the state, so the spread is the same on every thread
count and replay; a save's settle (`settling`) ignores `B`. The first
item of a tick runs whatever it costs, so a tick does at most `B` plus
one body's work. A body found in an earlier tick keeps check
(its water still all of one component: every voxel still water no body
owns, none in its halo) while no write removed any of its water.

**A flood past the budget.** A discovery flood that
finds `n` voxels holding streamed water (any voxel not placed) makes a
body that waits for the next tick's release when `S + n > B`, whichever
way its seed was picked. Not while settling.

**A large first refresh in steps.** A refresh of a body
with no shape yet (`cap = None`: a sea found again, a body discovery
found) holding `n ≥ STEP_MIN_BRICKS` (4,096) bricks, not settling and not
joined, restored or a bed, runs a step a tick: (1) its flood `w` and `halo(w)`, the body left as it
was; (2) `w` checked again (that every voxel is still water no other
body owns, none in `halo(w)`; past the cap only the first part), then the owners, merges,
loose water, orphans and splits as in one tick, a sea's refresh ending
there; a finite body is kept with `owned = w`, no region, no outlets;
(3) `shape::analyse` from that body as it then is (its volume included);
(4) the writes, held split, excess, outlets and index. A step resumes
only if the body is what the last step left (a sea still, the same
`changed` columns, its water within `w` and, from step 2, exactly `w`,
the chunks of `w`, `halo(w)` and the region in reach), and from step 3
no command or rule wrote in or beside `w`, the region or the held water
(the journal's masks dilated as `touch` does). Otherwise step 1 runs
again (at most `STEP_RESTARTS` = 2 times, then the refresh runs whole).
One body steps at a time; a large first refresh that finds a step run
this tick, or another body stepping, waits a tick. Every test is an
integer count or mask of the state, so the steps are the same on every
thread count and replay; a save's settle runs everything whole. With
nothing changing between the steps the body and its writes are those
of the refresh at the first step's tick: each step computes what the
one-tick refresh computes from the same water (tests in
`body/steps_tests.rs`).

**First sight streamed in.** The waiting chunks `W` (of the
window's inner chunks, not taken in) are kept in key order and in the
order `O` of `(distance2, key)` (distance to the nearest anchor), made
again only when the window's chunks are listed again or the anchors
move (a chunk taken in again goes to its place by a binary search).
A window step moves the lists by the chunks that left and entered (one
slab; the lists are made whole only for a first window or one that
does not overlap the last), and the chunks a tick takes in leave `O` by
their positions in it (test `moved_lists_equal_whole_lists`).
`O` is a stable LSD radix sort of `W` by `distance2`, a byte at a time
over the bytes in which the distances differ: `W` is in key order, so
ties stay in key order and `O` is exactly the `(distance2, key)` sort
(test `nearest_first_is_the_sorted_order`). Per anchor `a`,
`distance2(c) = Σ g(c_i − a_i)` over the axes, `g(d) = max(64|d| − 32,
0)²`: the anchor chunk's centre to chunk `c`'s box, in voxels. A tick
tests the front of `O` for loaded chunks, at most `SCAN_LOOK_PER_TICK`
of them, until it has `R = clamp(⌊(B/4 − S)/128⌋, 1, SCAN_PER_TICK)`
(all of them while settling), and takes them in in that order while the
water bricks taken stay under `T = TAKE_IN_PER_TICK`; past `T` a chunk
with water waits and one without is taken. A discovery flood reads a
brick of a loaded chunk in `W` as empty and notes whether it held water
(`pending`), and reads held water `H` as empty too (`met`). A flood with
`pending` or `met` and no owner moves its voxels from the loose water
to `H` and adds the chunks of `W` it met to `M`. After each discovery
`M` keeps only chunks still in `W` and loaded; when it is empty, `H`
less the voxels a body owns goes back to the loose water. Each voxel of
a sea streaming in is so flooded twice (once held, once let go) rather
than once a tick. Every set is a count of the state, so the order is
the same on every thread count and replay.

**Fill in runs.** A woken set of `N` voxels in voxel order
(brick key, row `z`, layer `y`, `x`) gives voxel `i` the fill
`e(y) + p + [i < r] − c_i`, with `e(y)` its layer's fill (`F`, or the
level's part in the top layer), `p, r = ⌊−s/N⌋, −s mod N` when the
voxels held less than the body (`s < 0`), and `c_i` the cut of `s > 0`
taken off the last voxels first (`c_i = min(s − Σ_{j>i} c_j, e(y_i))`).
The voxels of one cell row and layer have consecutive `i`, so when one
span holds them all it takes `k (e(y) + p) + clamp(r − i_0, 0, k)` for
the `k` voxels from `i_0` (outside the cut's tail); else each voxel goes
alone. Sums of integers: the spans' volumes are those of a voxel at a
time (test `water_taken_in_by_runs_is_what_a_voxel_at_a_time_takes`).

**A flat roof's drain.** A tank of floor area
`A` whose floor runs level into a channel of width `w` ending at a lip
drains as critical flow at the brink: `A dh/dt = -w √g (2h/3)^{3/2}`, so
`h^{-1/2} = h_0^{-1/2} + k t / 2` with `k = (w/A) √g (2/3)^{3/2}`. With
the dead band each face of the sheet holds a head difference just under
it (`|Δη| < dead_band`: gravity off, the face coasts), a stair of about
`dead_band` a cell that stores `n_cells · dead_band` of slope.

**Sheets settle into voxels.** With `d = settle_depth`
(`F/4`), a leaf span `i` off any body, not open below, not soaking, with
`η_i - y_floor F ≤ d` is a *settling sheet* after a water step when no
stream landed in it from a lip whose donor was not still, no parent
dropped water into it, and every face carrying water into it comes from
a body or from a span still at the step before (`quiet_j > 0`). A
settling sheet does not pour off a lip (the solver's pass 3c) and the
snap does not join it across one (`sheet_held_at_lip`). Its stillness
is the one quiet test of §24: the reach rule rests such a
sheet where no lower ground lies in reach.
Water given to a span from outside the columns (a spill: 
`add_at`) restarts the quiet clock of a sheet no deeper than `F/4`, so
a fed sheet never settles: a stream down a slope is fed hop by hop.
No film evaporates (`d > 0`).

At the snap a group not touching a body whose lake level `η` stands
inside layer `y_t` with `η - y_t F ≤ d` and fill `V` over
`V_below = Σ_i V_i(y_t F)` (every open voxel under `y_t`) writes those
voxels and `⌈(V - V_below)/F⌉` voxels of layer `y_t`, chosen by the key
(air over it first, not at a member pouring over a lip, highest member
level `η_i` first, node order, sub-column): the deepest spots of the
sheet, away from its lips. Only air voxels with air over them are
taken; with too few of them (plants, a closed pocket) the group writes every voxel
under `y_t` and every free spot of it, and the new body holds the rest
as excess, which leaves at its spill point; with no voxel at all it
joins the nearest body with room, and one holding less than a voxel
with neither evaporates (the only loss left). A spill
point over a body's water that no column can take gives its fill to
that body. The new body holds exactly `V` (its last
voxel partial, written whole). A group beside a body too thin for a
fill unit a sub-column (`V > 0`, no voxel under `η`) adds `V` to the
body it touches.

A *puddle* is a body whose water is all in one free layer `y` with its
level in that layer (`yF < L ≤ (y+1)F`) and no held water. Its region is
its own voxels (the air beside them is not the level's), its immersion
stops once the layer holds its volume, and none of its side openings
pass anything, onto ground or over a drop (otherwise a body of `N`
voxels holding `N/50` of a voxel each, at a terrace's lip, would feed
the terrace below). A puddle at rest is `⌈V/F⌉` voxels: the water it
shows is its water.

**Small groups join.** A gathering group with `V < F/2`
(a fringe left at a few fill units a sub-column where its sheet ran
thin) would show a whole voxel for under half of one. It joins instead:
the nearest gathering group `j` of the same pass with `y_t(j) ≤ y_t`,
`y_t − y_t(j) ≤ 8`, within 64 voxels across (the Chebyshev distance
between their nearest cells; ties by group order), whose fill becomes
`V_j + Σ V`; else the nearest body owning water at layer `y_t` or
`y_t − 1` within 64 voxels with room for it in its voxels
(`V_B + V ≤ n_B F`; a full puddle given more would spill and the spill
gather again); else it gathers alone. A group beside a body (not alone)
with `V < F/2` and nothing under its top layer joins that body the same
way. If `j` cannot gather (too few open spots), the groups joining it
gather alone. Mass is exact: every unit lands in one body.

The body search visits at most 4,096 voxels in `(distance, layer
difference, z, x)` order. Coordinates make these keys unique, so the
order has no ties. The search reads the bricks nearest first instead of
sorting every voxel in the square. Bricks wait in a heap by the least
distance any of their voxels can stand at, `min_c max(g_x, g_z)`, with
`g_x = max(0, c_x − 8b_x − 7, 8b_x − c_x − 3)` per cell origin `c`
(likewise `g_z`). They join the heap ring by ring around the group's
bricks: ring `q` stands at least `8(q − 1) + 1` voxels off. A voxel is
visited once no unread brick, and no ring not yet joined, can hold a
nearer one. That is the full sort's order, and its 4,096-voxel cap.

**Fed fringes, sheets on and beside bodies, lips.** A group
beside body `B` does not join it when one of `B`'s side outlets (`cell.y
= open.y`) with `λ_B − open.y F ≤ d` opens into a member's voxel: `B`'s
sheet-thin top layer feeds that fringe, so joining it would give `B` back the
water its outlet pours out again, for ever. Such a group writes its
voxels under `η`. A span on a body's water may be a settling sheet too
(the "off any body" condition does not apply), and a group touching a body
with `V ≥ F/2` and `η − y_t F ≤ d` gathers as a lone one does instead of
writing every voxel of `y_t`. An X or Z face that falls over a lip
(`falls_over`) carries nothing while its donor is a settling sheet open to the sky
(`thin` from the step before): a sheet no deeper than `d` that nothing
outside feeds gathers on the ledge top instead of pouring off it hop by
hop (under a ceiling it drains). A fed sheet pours.
The snap reads the same rule: a link `l` that falls
over a lip from a settling sheet open to the sky onto another settling
sheet (`solve::sheet_held_at_lip`) joins no snap group and no peel
collar, though the higher side may stand a film over its sill
(`crosses`), so a lake level over sheets on several terraces does not
wait for a spread that cannot come. A sheet over a lake below (not
settling) still joins the lake.

**Water too thin for a voxel goes to a body with room.** A snapping group with `V > 0` and no voxel under its level
(`η ≤ y_t F` over every member) goes to body `B` with no voxel written
only when `V_B + V ≤ n_B F`: first the body it touches, else the
nearest body with room (`near_body` above), else it evaporates (booked).
A brim-full puddle would spill it back at once, onto the film's own
span.

**What a body takes from the columns on it.** The
in-cell settle moves the water of a span `s` resting on body `B` over
`λ_B` into `B`. It moves

    x = min(V_s − V_s(λ_B), C_B − V_B)

with `C_B` the fill `B`'s region holds up to its cap plus its held
water (`Body::capacity`), when `s` is open above and `B`'s excess would
wait for good at its contact (`Bodies::excess_waits`: a `Cap::Contact`
whose contact water no body owns and none waits to be found).
Otherwise (a closed span, such as a siphon's down leg, included)
`x = V_s − V_s(λ_B)`: a spill point, a sill that merges and a refresh
all place the excess. A
brim-full pool (`V_B = C_B`) takes nothing; the sheet over it keeps
its water and gathers. A gathered voxel `v` with water under it is
taken (as one under an overhang): there it would join `B`, and `B`'s
top layer, now partial at `y_t`, would stand over every open voxel of
`y_t` it floods.

**A span on its body's water.** A span `s` resting on body
`B`'s water stands at `B`'s level: after each substep what rises over
`λ_B` joins `B`. A side face between `s` and `B` then has `Δη ≈ 0`, the
gravity term is nothing and the face's momentum only coasts; friction
on a sheet that deep barely slows it, so a flux started by a wave would run
`B → s → B` for ever. Such a face carries nothing while `|η_B − η_s| ≤
dead_band`; outside the band the face law runs.

**The seam's outgoing-wave face.** A body holds one
level `λ_B`: against it the face law is a fixed-level (Dirichlet)
border, which reflects a wave inverted. For a span `s` beside `B` (not
resting on it) with `|λ_B − η_s| < h_s / 4` (`h_s` its depth) the side
face runs the linear radiation condition instead: an outgoing wave has
`u = c η' / h`, so the face passes `Q = c (λ_B − η_s) w` per unit time,
`c = √(g h_s)` (`law::wave_speed`, voxels a substep), `w` the face's wet
width, capped by the submerged orifice when the head is over the
face's top. It has no momentum, so nothing coasts through it, and it
passes whole fill units only (`law::seam_wave`): a part under a
unit moves no water and is not kept as carry, so the group bake, which
waits for momentum to stop, can freeze the lake. It is explicit, so it
moves at most `|V_s(λ_B) − V_s(η_s)|` in a substep
(`V_s` the span's volume table): on a span of one
sub-column row at a wall `c w Δt / A_s > 1`, an unbounded step would
overshoot `λ_B` every substep. A span on
`B` whose floor layer holds `λ_B` (the body's partial top layer)
keeps none of its water (all of it joins `B`) and its level is
`max(η_s, λ_B)`. The wake's join count `J_s` (wake when `J_s >
wake_head · n_s · steps`) takes only `give − (V_s(λ_B) − keep)`, the
water over `λ_B`: the part under `λ_B` is `B`'s
own top layer.

**A placement that joins its body.** Let `P` be the
fill of the placed water connected (face adjacency, placed voxels only,
at most the cells cap) to the places a command's placement touched body
`B`, `V` its volume and `H` its held fill, `L(f)` the level of fill `f`
in its region (`Shape::level_of`, exact). `B` takes `P` without waking
when `L(V − H + P) − L(V − H) < F` (one voxel) and the region holds it
(no excess): the placed voxels are cleared and `V ← V + c F`, `c` the
voxels cleared, so the mass is exact. The bound is the head a level
shows as it is: the level moves inside its layer or into the next. The
splash speed is `√(2 g h)` with `h` half the placement's height over the
place (mm/s, integer square root).

**A level redraw.** When `B`'s level moves from `λ`
to `λ'` and `⌈λ/F⌉ ≠ ⌈λ'/F⌉`, the refresh writes the region voxels of
the layers between (wet while `yF < λ'`). These writes carry the source
`WaterLevel`: for each journal entry `e` the touch's disturbed mask is
`D(e) = 0` for a level redraw and `dilate₂₆(changed(e))` otherwise;
waking and the neighbour mask are unchanged. So a rise of `δ < F` that
crosses a boundary redraws `n_y` voxels (the layer's region) for `δ n_y`
of fill without exposing them to disturbed-only rules; a reaction that
then turns one of them solid still takes a full voxel `F` from `B` (the
mass stays exact: the ledger books `F`).

**The frontier landing.** An arc that walks into a voxel
not loaded for the simulation, or past `MAX_STEPS`/`MAX_VOXELS`, has no
hit. It runs down as down a wall from its last open voxel `c`: the
first water or solid (or unloaded) voxel under it ends it, at `Hit::Water`
or `Hit::Open(c)`, after `t + t_f(y_0 − c_y, v_y)`, `t_f` the fall time
from the arc's height and vertical speed there.

**A shut lip.** An arc whose start voxel `c_0 =
⌊p_0⌋` is solid (a plant, a block) lands at once, `Hit::Open(c_b)` at
`t = 0`, with `c_b = ⌊p_0 − sgn(v)⌋` the voxel behind the lip (the
donor's side: the exit point lies on the lip voxel's face toward the
donor), when `c_b ≠ c_0` and `c_b` is open: the donor's span takes the
water back. A vertical stream (`v = 0`) or a shut `c_b` waits,
as does an unloaded `c_0`.

## 34. The water core: falls off lips and ledges

Falls off lips and ledges
([water.md](water.md#falls-off-lips-and-ledges)). Units as §25: Q16 positions
in voxels, velocities in voxels a water step, `S = 30` steps a second,
`F = 1024` fill units a voxel of height per sub-column,
`g = 11,424` (Q16 voxels a step², 9.81 m/s² at 16 voxels a metre).

**The head bound (`column/fall.rs::torricelli`, `lips`).** Along
a streamline from the donor's free surface (pressure atmospheric, speed
about 0) to the jet leaving the sill (pressure atmospheric again),
Bernoulli gives

    p_0/ρ + g y_0 + v_0²/2 = p_1/ρ + g y_1 + v_1²/2
    ⇒ v_1² = 2 g (y_0 - y_1) + v_0²  ≤  2 g h + v_0²

with `h` the donor's level over the sill. The approach speed head
`v_0²/2` is left out (a fast river's lip may read a little low), so no
water leaves a lip faster than `√(2 g h)`. In the code's units the
head is the donor's level `η_d` (fill units) over the sill layer `s`,
taken to Q16 voxels:

    h_Q = max(η_d - s F, 0) · Q / F
    u_max = isqrt(2 g h_Q)                    (Q16 voxels a step)

since `√(2 (g Q)(h Q)) = Q √(2 g h)`. One metre of head (`h` = 16
voxels): `√(2 · 0.1744 · 16)` = 2.36 voxels a step = 4.43 m/s, which is
`√(2 · 9.81 · 1)`. Every lip's speed is then

    u = min(u_lip, u_max, MAX_EXIT)

with `u_lip` the step's flux over the open area (`|q| Q / A`), a jet's
orifice speed `√(2 g H)` over the opening's middle, a body outlet's or a
floor opening's. A jet through an X or Z face leaves from the middle of
the sub-rows open on both sides of the face, `m = shift(row_d) ∧ row_r ∧
side` (the donor's sill row with its far sub-columns moved onto the
receiver's near ones, against the receiver's row on that side), falling back to the
receiver's near-side row, then its whole row. The throw over a drop
`y` from a jet at `√(2 g h)` is `x = v √(2 y / g) = 2 √(h y)`:
`a_jet_throws_as_far_as_its_head_drives_it` (1-voxel hole, 4-voxel
wall, `y` = 3 m) throws 51 / 75 / 100 voxels for `h` = 1 / 2 / 3.5 m
against 55 / 78 / 104.

**The brink (`column/fall.rs::brink`).** A parent span `p` whose
water drops into a child of its cell with top layer `t` (the in-cell
ledge, `geom::LEDGE_DROP` = 64 layers) pours along its flow: with
`f_x = Σ q_X`, `f_z = Σ q_Z` over its X and Z links this step, the axis
is z if `|f_z| > |f_x|`, else x, the sign that sum's. On each of the
child's 4 rows across that axis the brink is the first open sub-column
of its top mask along the flow; `w` is the number of such rows and the
exit is the middle one (`⌊w/2⌋`-th), at `y = t + 1/2` on the voxel's
face toward the flow. With `d` the fill dropped this step, the
discharge per unit width is `q = d / (F w)` voxels² a step, and the
water leaves at the critical speed of a free overfall: critical flow
has `Fr = v / √(g h_c) = 1` and `q = v h_c`, so `h_c = (q²/g)^{1/3}` and

    v_c = √(g h_c) = (g q)^{1/3}
    u = min( icbrt(g d Q² / (F w)),  MAX_EXIT )     (Q16, `critical`)

since `∛((g Q) q Q²) = Q ∛(g q)`; `icbrt` is a binary search on
`i128`, so it is the same everywhere. The head bound holds by
itself: a stream at critical flow carries the energy head `1.5 h_c`
and leaves with the speed head `h_c / 2` of it. The parent's level is
not used: it drains through the child's top as it fills, so
`η_p - t F` reads 0, and a speed bounded by `√(2 g h)` would be 0.
For `d` ≈ 72,000 a step over `w = 4`, `q` ≈ 17.6 voxels² a step and
`u` ≈ 1.45 voxels a step (2.7 m/s). With `f_x = f_z = 0` there is no
brink and the water drops straight down from the child's top. Check
(`water_runs_off_a_ledge_forward_on_and_off_the_grid`): ledges at x 0
and x -2 over 60 voxels leave at 1.4 m/s and land 18-20 voxels out (a
face lip); the ledge at x -2 over 68 (the brink) leaves from x -2 at
1.2-1.6 m/s and lands 18-23 out.

**The drawn sheet (`core/flow.rs::publish_flow`).** The arc is
sampled every half voxel of travel (§29). A sample at time `t` on a
stream of width `w`, exit velocity `(v_x, v_y, v_z)`, holds the water of
the delay-line entry poured `t` steps before it lands
(`due = now + delay - t`, the last entry due no later); its fill `f`
is one step's pour. Continuity: that volume `f / F` voxels passes the
sample in one step, spread over `w` voxels across and `|v(t)|` voxels
along, so the sheet is

    thick = f Q / (F · w · |v(t)|),   |v(t)| = √(v_h² + (v_y - g t)²),
    v_h = |v_x| + |v_z|

voxels deep (Q16 speeds), drawn `d = clamp(round(thick), 1, MAX_SHEET)`
voxels (`MAX_SHEET` = 12), plus one where `due mod SHEET_BAND = 0`
(`SHEET_BAND` = 5). The voxels are `⌊c + k n⌋`, `k = 0..d-1`, from the
arc's point `c` along the unit normal in the flow's vertical plane

    n = (ĥ · (g t - v_y) + ŷ · v_h) / |v(t)|

(`ĥ` the flow's horizontal sign), up at the lip and outward as the arc
steepens: the sheet's top continues the surface and it thins as
`|v(t)|` grows. A band belongs to one delay-line entry, so it moves
down the arc with its water: one every 5 steps (1/6 s at 30 a second),
`5 |v(t)|` voxels apart along the arc (3.7 voxels at the lip at
1.4 m/s, about 24 after a 4 m fall). Presentation only: the state
never sees it. These voxels are what swimming,
buoyancy and `is_moving` read; the renderer draws the arc's pieces
instead (§29), their thickness by the same continuity, `d(t)` there
taken between the two ends of the stretch by flux.

**Spray ties (`spray_water.wgsl::water_resolve`).** A pixel whose
nearest depth two drops share (within the resolve's `1e-5` relative
tolerance) takes the index `WATER_DROP_BASE + slot + 1` by `atomicMax`,
the slot read from bits 16-31 of the draw list's last word: the
highest ring slot wins, whatever order the list was written in.

### Covered necks and tunnels

Covered necks and tunnels
([water.md](water.md#covered-necks-and-tunnels)). Units as §34.

**Which parts of a cell are one span (`geom::layer_parts`).** A
span holds one level because its water is connected under that level
with no constriction: the level is shared at once, with no law in
between. Two parts of a cell joined only through a *covered neck* are
not: water passes the neck at the rate its head drives it through, so
their levels differ. A component `C` of layer `y` is a covered neck when
it lies under two or more parts `P_1..P_m` of layer `y + 1`: any path in
`C` between voxels under different parts runs through voxels closed
above (were two voxels of `C` under different parts 4-adjacent and both
open above, the parts would be one component of `y + 1`). The parts
of every layer are built top down: the top layer's are its components;
a lower component under one part above stays whole, one under `m`
splits into `m` sides, side `j` its voxels under `P_j` plus the covered
voxels nearest it (a breadth-first grow, sides in order, so a tie goes
to the first). A side lies under one part only, so the layer below
splits the same way, down to the floor: the neck is everything under
the constriction (a hole's own layers; the whole gap under a baffle,
down to the floor). The bottom-up join of `geom::spans` is unchanged;
it groups these parts instead of the raw components, so two sides of a
neck are one span only where a span below joins them (it never does:
that span's layer would have split too). At most `MAX_NECKS` = 16
splits a cell (a span index is a `u8`).

A layer with the same open mask as the layer over it, whose parts are
that layer's components unsplit, has the same parts: each of its
components lies under exactly the same component above, so none
splits (shared, not computed again). In the bottom-up join, a
layer whose parts are the growing spans' last masks, one each in order,
continues every span: each part touches only its own span, which it
lies inside, so it is no ledge. Every layer over it with the same parts
does the same, so the run is appended at once.

**The neck's faces (`geom::neck`).** Between spans `a` and `b` of one
cell, per layer, the open voxel faces `c_y` = the x and z adjacencies of
their masks (`(m_a ≪ 1) ∧ ¬SX0 ∧ m_b`, its mirror, and the two z ones,
counted). The link takes the axis and sign most of them face, `b` on
the plus side (`tile::links`, after the cell's X and Z faces; key order
kept).

**The neck's law (`solve::substep`, a neck link).** The sides are less
than a cell apart and the neck is a contraction, so the face law (its
inertia `κ = g A Δt²/Δx` over a cell's spacing) does not describe it;
the orifice does, row by row as a body's opening (§26):

    q = Σ_r c_r · C_d a √(2 g h_r) · Δt,   h_r = η_hi - max(η_lo, y_r + ½)

(`submerged`: a free jet where the far side stands under the row's
middle, submerged over it), `η_hi` the donor's head (below). A transfer
`q` lowers the donor by `q/S_d` and raises the receiver by `q/S_r`
(`S` the wet sub-columns), so the levels meet at

    q* = (η_hi - η_lo) S_d S_r / (S_d + S_r);

the law takes at most `q*/2` a substep, so a wide neck between two
small sides approaches the common level geometrically instead of
crossing it. No flux is carried between substeps (no momentum: the
law is a function of the levels), the donor keeps its holding depth
over the sill (as a body outlet does), the limiter (pass 2) counts the
neck in both sides' io, and the faces-per-side sums (`agg`), the wave
cap's stiffness, the impact kick, the faces beside a face and the
presentation's flow speed leave it out. A neck whose receiver stands
under its sill by more than `fall_min_drop` falls as an X or Z lip
(`falls_over`), from the receiver's voxels beside the donor's inside
the cell (`lips`).

Check (`a_hole_in_a_thin_wall_drains_at_the_orifice_rate`): a 1-voxel
hole at the foot of a 1-voxel wall off the grid under `h` = 15.5 voxels
(0.97 m) passes `0.6 · (1/256 m²) · √(2 · 9.81 · 0.97) · 4096` = 41.9
voxels a second; measured 41.6. The jet lands 54 voxels out against `2 √(h y)` = 54.8.

**A tunnel's head (`solve::head`).** A closed span (no parent,
not open above) whose top layer is wet is a pipe: its level is capped
at its ceiling, but the pressure in it is the hydrostatic head of the
water pressing into it, `p/ρg = η_f - y`, `η_f` the highest level among
its X, Z and body-side neighbours that stands over the top of the face
between them (that face is under water). So a hole it feeds runs as a
jet under `η_f`, at `√(2 g (η_f - y_mid))`, not under its ceiling. The
head is read through up to `PRESS_HOPS` = 4 such spans (a wall two to
four cells thick), never back toward the receiver, and only where a jet
can run (a hole, the receiver under the sill), so a flooded cave's
faces pay nothing. Elsewhere `head = level`, bit for bit. Check
(`a_hole_through_a_wall_a_cell_thick_jets_at_its_head`): a wall
exactly one cell thick on the grid throws 56 / 78 voxels for 1 / 2 m
of head against 54.8 / 78.2.

**Coarse levels.** A neck lies inside a level-0 cell, so it is an
inner face of every coarse cell over it: `cell::join` still joins its
sides into one coarse span, but `cell::narrow` never joins through a
neck, so a block whose coarse span would level water on both sides of
one is refused (`Block::narrow`), and the neck stays at level 0.

**Snaps across a neck.** A snap group's union across an
X or Z link `l` with levels `η_a`, `η_b` is, for a face, §24's
`crosses`; for a neck it is `A_l(min(η_a, η_b)) > 0`, the open area of
the hole under the lower level: both sides' water reaches the hole.
Otherwise the two sides are separate lakes, each solved for its own
lake level, as the orifice law (held under the sill) keeps them.

## 35. Surface solidification

A rule's write that turns the top water voxel of a still body solid is
handled locally in `body/skin.rs`, without a full re-discovery of the
body (§33, "A skin voxel").

## 36. The water core: rest on gentle ground

Water one voxel deep with no lower voxel within `rest_reach` (default 5)
voxels comes to rest, and the search distance grows proportionally with
depth. Per water step, from the levels at the step's start:

- **Lower ground** beside span `i` (floor `y_i`, level `η_i`): an X or Z
  neighbour `j` across a face open under `η_i` with `y_j < y_i` and
  `η_j < η_i`; a body node linked to it whose level is under `y_i F`; an
  opening under it.
- **Distance** `d_i`, voxels: 0 at every span (wet or dry) with lower
  ground beside it, then across the faces between spans of one floor
  that are open at that floor, a cell's width `4 · 2^L` a hop (the
  coarser side's level), nearest first by buckets, out to `k · DEEP`
  voxels (`k` = `rest_reach`, `DEEP` = 4).
- **Rest**: `0 < h_i ≤ DEEP F` (`h_i = η_i - y_i F`), `d_i F > k h_i`
  (or no lower ground found), and no X/Z face of `i` faster than 250
  mm/s at the last substep (`|Q| K S 1000 > 250 · 16 A`). A face's new
  flux is set to 0 when it would carry water out of a span at rest.

Integers and the flat form's order only: the field is a pure function of
the levels and the geometry, the same on every thread count. The snap
reads the rule again from the end-of-tick levels.

### Preserving the rest form

An ordinary tick defers a snap iff the group is isolated from bodies,
open only through rested members, every member passes, and none has
advected feed or actual positive intake (a body spill or a fall landing). This includes unfed films
at or below `settle_depth`. Forced settle before a save retains
its existing path. The quiet-clock still bake (§27) then freezes its
tiles without reallocating fill or changing heads.

Separate X/Z snap groups when `|eta_a - eta_b| > film` and either
endpoint passes. Checking only the higher endpoint joins a resting
lower terrace to a nonrested upper fringe; the combined group can wait
forever on an open top instead of letting the fringe gather. This changes
only snap connectivity, not the face law or permitted inflow.

Positive actual intake records receiving coordinates, canonicalized by
`(z,y,x)` and included in the digest while pending. They survive zero-step
ticks and the stepped ticks between snap looks; the first look after a
completed step consumes them (a `feed_stepped` flag, hashed with them);
settle and restore leave none.
Matching uses the fine parts of each coarse span and its exact open bit
and height. A reused cell-sorted array limits each lookup to receipts in
that cell, avoiding a span-by-receipt cross product. Queued positive fall
landings contribute the same geometric test.


For a still candidate, require no busy bodies or active streams
and `flux = carry = 0` on all tile faces, incoming faces owned by adjacent
tiles, and member-body links, except that a column face's carry is
inert when its donor's fill is exactly zero (the donor is `a` for a
positive carry, `b` for a negative one: the solver moves nothing out of
an empty span, so the face stands still whatever the other end holds).
Its carry is preserved,
not erased, while asleep and after thaw. Whole flux and member-body
momentum still prevent sleep. Only then do identical per-member
volumes prove an unchanged resting state. A balanced circulating flux has
zero divergence but cannot satisfy this momentum test.

Frozen-boundary invalidation uses the stored tile faces, including a face
owned by the frozen tile and absent from the solver's flat form. It needs
positive active volume and nonzero face area below the higher head. The
active quiet clock must be at most the greater of the configured quiet
interval and one tick's water-step count. Positive external additions
beside frozen tiles reset that clock; a direct body spill thaws its target
bake before insertion. Quiet neighbors across dry gaps remain asleep. A
non-water write to brick `B` thaws the bakes of every tile meeting
`[8B - r, 8B + 7 + r]` in x and z, `r = max(8, rest_reach · DEEP)`
voxels: the rest field's farthest look, so lower ground made by an
edit never leaves a sheet resting on a distance it no longer has.

### Resting sheets leaving the solver by water, not by tiles

After each water step the wet spans are joined into groups by every link
between two wet spans. A group `G` qualifies when every member `i` has
`rest_i`, is a level-0 span, not fed by a body and not resting on
one; every link touching `G` has `q = c = 0` and is not a body link; and
some member has an X/Z face to a dry span with open area under its
level `η_i` (a sheet at rest; a closed basin snaps into one body
instead), or some member soaks (on porous ground,
in a group with no pool): its quiet clock is reset at every soak
(`soak.rs`), so that basin never snaps and soaks away in the solver.
That is deferral without the quiet clock. A tile all of whose
wet spans lie in qualifying groups is a candidate. Every
`rest_freeze_ms` of water time each candidate that is not frozen, not
waiting for a build, free of stream lips and landings, without a body
link carrying water (`q ≠ 0` or `c ≠ 0`) or a body outlet that pours
into it (below), without stored face momentum freezes as its own still bake (no
streams or bodies), whatever the tiles beside it do.

**Pouring outlets.** Body `b` at level `η_b` pours through an
outlet whose open voxel lies in layer `y_o` when
`η_b - y_o F ≥ film`: the side link's law returns 0
while the body stands under the film it keeps over the sill
(`solve.rs`, `Kind::Side`), so an outlet under that depth moves no
water, and a body link on a dry span of a resting tile does not keep
it in the solver.

Exactness: a rested span gives nothing through a side face, and
with zero flux and carry about the group nothing arrives, so the solver
would move none of its water; only soak changes it. A frozen tile soaks
on its stored spans with the solver's rule, `ΔV = min(s · n_clock, V)`,
so freezing changes no water's path, only its cost.

A still bake thaws when (a) a non-water write within the rest reach
leaves a voxel open (a command always counts; a rule writing ground over
ground, every changed voxel solid after the write, does not), (b) the
last step found a face from an active span `a` to a frozen span `f` with
`V_a > 0`, `η_a > η_f + δ` (the dead-band), open area under `η_a`, and
not `rest_a` (resting water gives nothing), (c) a body's outlet that
pours (above) opens into its tile, or (d) its tiles hold no
water. The rest
field runs over the solver's spans only, so `rest_a` cannot see lower
ground beyond a frozen tile (a known limit; no scene shows it). Group bakes keep the quiet-clock boundary rule above.

Thaw is driven by the tick's journal only (`thaw_changed`); the upkeep
after the step thaws on the core's own writes, not again on the rules'.
The solver's flat form is a function of the tiles' span
shapes, their faces, the body links' span keys and each body-resting
span's body; a tile build that changes none of these (its spans equal
by `same`, every span on a body's water on the same body id) keeps the
form, since the step loads each span's water, flux and clocks anew.

**The free surface.** Span `s` with layer masks `m_y` (from its floor
`y_0`) holds water at level `η` with highest wet layer
`y_t = ⌈η / F⌉ - 1`. It has a free surface when `η > y_0 F` and
`m_{y_t} ∧ m_{y_t+1} ≠ 0`, or `y_t` is its top layer and it is open
above. A group snaps only when some member has one at the group's lake
level and some member at its own level; otherwise its body would have no
pool (water with air over it), all of it held with its intake surfaced,
and the wake would give it back. The rested groups' open test of
becomes: a dry face open under the level, a soaking member under a
voxel deep, or no member with a free surface at its level.

### The last film over a lip

An X or Z face whose receiving side `r` stands under its sill `σ`
(`η_r < σ`, an overfall) passes nothing while the donor stands less
than a film over the sill and the face has slowed under the rest speed:
`η_d - σ < film` and `|Q| K S 1000 ≤ 250 · 16 A` give `Q = 0`. It is the
body outlet's film rule (`Kind::Side`) on a column face. The class
planner counts such a face at rest (with zero flux and carry), and a body
link whose body stands under the film over its sill too, so neither keeps
a tile stepping. Mass: the film stays where it is.

A weir's outflow is `Q ∝ h^{3/2}` in the head `h = η_d - σ`, so a
pool spilling over a lip drains as `dh/dt ∝ -h^{3/2}`, which reaches no
`h` in finite time once the face law's dead-band no longer applies (the
head difference across an overfall is the drop, not `h`). The film rule
ends the drain at `film`.

## 36b. A sea's frontier

Let `U` be the unloaded chunks a sea's last full refresh's flood read
(the reads that set the frontier). After that, between full refreshes,
its water only grows, by floods of joining water, each reading chunks
`U_j`; edits and bookings refresh it in full. Keep
`F = (U ∪ ⋃ U_j) \ {loaded chunks}`. A chunk in `F` is unloaded and
touched by water connected to the sea's seed (the connecting voxels did
not change), so a full flood from the seed reaches it and finds the
frontier again: the sea stays a sea, and the flood is skipped while
`F ≠ ∅`. When `F = ∅` the full refresh decides afresh (a chunk
unloaded since, not in `F`, only makes the test conservative).

## 37. Derived body-link and CFL caches

For body `b`, cache `(revision_b, dependency_tiles_b, unmapped_b)`.
Every outlet-list mutation increments the derived revision. Rebuild a
body's links iff its revision differs or a rebuilt/dropped tile intersects
its dependency set. Even unmapped outlets add their tiles. The preparatory
reach walk also runs for an unmapped outlet or a pending dependency tile.
Rebuilt links retain flux, Q16 carry and area by stable link key; outlet
order selects the median lip and direction. Empty-outlet
bodies keep no cache. Save restoration discards these derived tables.

Before layout construction, each pending tile captures its vertical band
bounds and the exact `(solid_mask, body_owned_mask)` of every brick read
by the full build, including each band's bottom support brick. Compare
these arrays per vertical brick column, preserving band and brick order.
Equal inputs reuse that column's four cells' immutable geometry tables;
different band bounds or absent keys rebuild in full. Body ownership may
change without a world write, so dirty notification bits are insufficient.
Reset reused spans' volume, level, quiet clock, anchor, fed and soak fields
to the full build's defaults, refresh all floor soak rates, then run the
unchanged span mapping and state transfer. Keys are bounded by resident
tiles, discarded on restore, and absent from hashes and saves. Test builds
compare every partially rebuilt cell with a fresh full build before
transferring state.

Flat-form construction skips faces owned by a frozen tile because that
tile contributes no span nodes. For body links ordered by
`(body_id, tile, cell, span, kind)`, keep the current body-node and
tile-base range until their keys change. These scalar values are local
to one build or relink and preserve link ranks and face order. Test
builds assert each reused lookup equals a binary search.

For fine-face parallel neighbors, `ByCell` already orders entries by
`(tile,cell,axis,link)` and stores each cell/axis range. Find the four
adjacent tile slot bases once per tile. A Z face queries cells `cx±1`
(with x tile wrapping); an X face queries `cz±1` (with z tile wrapping).
Missing tiles yield empty ranges. Scan the same original link order and
choose the first candidate satisfying `other.lo < hi && lo < other.hi`.
Necks remain excluded and coarse sizes keep their coordinate query.
This costs four tile searches per contributing tile instead of two per
fine face, using stack-local slot bases only. A cache oracle compares
both selected neighbor IDs with the coordinate lookup; negative tile
coordinates, touching intervals and coarse isolation have independent
full-link-scan tests.

The step's global CFL need is `max(1, span_need_i, face_need_e)`, computed
once a step from the same integer calculations the class planner uses.
`Classes::needs` retains these arrays for `plan_prepared`; no water or
geometry changes between the two. Test builds compare the global need
with the independent `solve::substeps` on every water step.
For fixed span geometry `g_i`, cache `(V_i, level_of(g_i, V_i), S_i)`.
`S_i` is `count_at(floor(level/F))`, falling back to the preceding layer
when that count is zero, exactly as the solver does. Reuse only
when the complete integer volume matches. For a changed volume, the last
raw height identifies layer `i`; if `cum[i] < V <= cum[i+1]`, evaluate
`(floor+i)*F + (V-cum[i])/((cum[i+1]-cum[i])/F)` directly, with the same
integer truncation as `level_of`. Otherwise use the inverse searched
outward from layer `i`: the partition point of `cum` at
`V` found by doubling steps from `i` and then halving, the same index a
binary search finds (`gallop`, tested against `partition_point` from
every start); after a new form the start is the span's last synced level
`g.level`. A tall span's table is hundreds of layers; a level that moved
a layer or two reads one or two cache lines of it, not nine.
Invalidate all entries when the flat layout is rebuilt or relinked.
Restore raw values only for selected
spans, then apply child-to-parent and body-top support afresh. Final
supported levels are never cached: a neighboring body's or parent's water
can change while this span's volume is unchanged. Body-node levels are
also recomputed each step. The cache is bounded by the current span array,
derived only, and absent from hashes and saves; test builds evaluate the
uncached calculation on every hit and miss.
When both endpoints of an X/Z face pass, either sign of its
candidate flux selects a rested donor, so `resting(face, law(face)) = 0`.
Skip that law while keeping its area and neighbor aggregation; test builds
evaluate the full expression and assert zero for every skipped face.
With zero flux and Q16 carry, the class planner also marks such a face
as asleep. Bodies, stacks and any other active incident face still wake the tile. Alternating static heads therefore
need no repeated solver passes merely because their difference exceeds the
dead band. Film, soak and quiet-clock processing retain the ordinary asleep
tile path.
A face whose higher side holds no water is asleep too: the limiter
passes nothing out of an empty donor. A dry span resting on a body's
partial top layer stands at the body's level, so its faces have an
open area and a head; without the rule its tile ran every step at rest.
The final body-top level adjustment visits the form's sparse
supported spans in node order; tests compare this list to the dense owner
table, including after body-only relinks.

For snapshot accumulation, rejecting zero-flux and neck faces before
endpoint lookup contributes the same zero. A same-tile endpoint
uses `base[tile * 65 + cell] + span` directly; cross-tile endpoints retain
the sorted-key search. Face traversal, integer flux and area accumulation and
floating conversion order are fixed. The test oracle compares
geometry, level and both velocity bit patterns for every published span.

Retained frontier ownership can contain disconnected components.
Flood only the retained masks, removing visited masks after each component,
and save its lowest coordinate as an anchor. Traversal is bounded by the
retained voxel count, with stable coordinate ordering. Preserve these
anchors when a frontier or unloaded gap prevents a complete region proof;
the existing seed array suffices to reconstruct the same water on load.

## 38. Stray water dries

Units: $F = 1024$ fill units a voxel; the clock runs $C = 120$ steps a
second, the water $S$ steps a second (30); $T$ = `dry_ms`.

- **A body's clock.** A stray body (finite, at most `stray_voxels` voxels,
  $\ell - y_{lo} F \le$ `stray_depth`$\cdot F$, no held water or outlet)
  with $E$ water-voxel faces open to air (top and four sides each) adds
  $E \cdot c$ a tick of $c$ clock steps; a voxel goes for each
  $K = 5 T C / 1000$ it holds (4500 at 7.5 s), at most the budget's share.
  A starved body keeps under one $K$ ($a \leftarrow \min(a - nK, K - 1)$),
  so it never bursts later. A lone voxel ($E = 5$) lasts exactly
  $K / 5$ clock steps $= T$; a flat $n \times n$ sheet a voxel deep starts
  at $E = n^2 + 4n$, $(n^2 + 4n) / (5T)$ voxels a second.
- **The order.** Key $(\text{seed}, \neg\text{open top}, -\text{open faces},
  h(v), v)$ with $h$ a fixed integer hash of the place; seeds go last so
  the refresh still finds the water from them.
- **Columns.** A span with $n$ open floor sub-columns over sealed ground
  dries over water steps $[s_0, s_1)$
  $$d = \left\lfloor \frac{nF s_1}{D} \right\rfloor -
        \left\lfloor \frac{nF s_0}{D} \right\rfloor,\quad D = 5 T S / 1000$$
  (1125 at 7.5 s): exact over any run of steps, no state. Its soak is the
  porous rate times the clock steps. Both are cut to the span's
  water and the budget $B$ (`dry_budget`$\cdot F$ a tick, shared by every
  span, awake then frozen, from span $s_0 \bmod N$), soak first.
- **One budget.** The columns run first (at the step's completion); the
  bodies take $\max(0, \texttt{dry\_budget} - \lceil d_{cols} / F \rceil)$
  voxels the same tick.
- **Mass.** A dried body voxel books $F$ to `evaporated` or, over porous
  ground, to `soaked`; the intake books the body's
  $-F$. Columns book $d$ to `evaporated` at `finish` and the soak to
  `soaked`. The core tests check voxels$\cdot F$ + fill + ledger every tick.

## 39. The sea

`lithium_core::sea`: open water's wind waves as a function the
simulation can call. It is the world's sea: `World::sea` (`SeaSettings`, the pack's `wind.toml [sea]`,
a world setting saves keep by name beside the wind and the `SetSea`
command changes). It is the sea §14's ocean draws: the
renderer builds its spectrum from the same `SeaParams` (taken at the
frame's hold), seed, tiles, bands and period. Buoyancy (§16), the
water's entry test (§25), the swimmer
([characters-math §1](characters-math.md#1-the-walker)), the sound,
the pick and the camera in a trough read it where they meet still
water (§39a), through `World::waves`: the `Sea` brought to the step by
`World::prepare_waves` before the session's entities and physics
(derived, never saved or hashed).

- **Drawn and simulated agree** (`crates/lithium-render/tests/gpu_ocean.rs`).
  The GPU's transforms of cascades 1 and 2, read as the simulation reads
  its grid through every second texel (the ones the 256 and 128 grids
  share), are compared with `Sea::sample`'s height at many points of
  several seas and times, and agree to a millimetre at the shared
  texels. Between texels the sampler's straight line through 256 texels
  and the simulation's curve through 128 differ by centimetres in a
  3.75 m storm.

- **The sum.** The surface over the rest level is
  $\eta(\mathbf{x}, t) = \sum_{\mathbf{k}} \left(a_{\mathbf{k}}
  e^{-i\omega t} + \overline{a_{-\mathbf{k}}} e^{+i\omega t}\right)
  e^{i \mathbf{k}\cdot\mathbf{x}}$ over three cascades: tiles of 160,
  1077 and 6733 columns a side (10, 67.3, 420.8 m; no simple ratios)
  carrying the wavelengths 0.25 to 2 m, 2 to 16 m and 16 m up,
  $\mathbf{k} = 2\pi (n, m) / L$ for integers $n, m$. The first cascade
  is drawn only; the simulation evaluates the other two.
- **Amplitudes.** $a_{\mathbf{k}} = g \sqrt{S(\mathbf{k})\, \Delta k^2 /
  4}$ with $g$ a complex Gaussian ($E|g|^2 = 2$) from a PCG hash of
  $(\text{cascade}, n, m)$ and the seed `SEA_SEED`, and
  $S(\mathbf{k}) = S(\omega) D(\theta)\, \frac{d\omega}{dk} / k$:
  JONSWAP $S(\omega) = \alpha g^2 \omega^{-5}
  e^{-1.25 (\omega_p/\omega)^4} \gamma^{r}$ around the wind as
  $D = \cos^{2s}(\theta/2)$, for a wind sea ($\gamma = 3.3$) and a
  swell ($\gamma = 7$) sharing the variance. Each part's peak
  wavelength is its significant height over its steepness and its
  $\alpha$ is set so its variance is $(H_s/4)^2$ (both integrals
  summed over 512 samples).
- **The clock.** $\omega = \sqrt{g k}$ rounded down to whole cycles per
  3,600 s, and the phase is taken as $(\text{cycles} \cdot
  \text{step}) \bmod 432{,}000$ in integers before any float: the sea
  repeats exactly at the hour and loses no precision in a long session.
- **Fields.** A hold is 6 clock steps (`SEA_HOLD_STEPS`, a tick). For
  the middle step of each hold asked for, the two cascades are
  transformed on 128² grids (radix-2, rows then columns) into the height,
  the height's rate $\partial_t \eta$ and the surface's horizontal
  velocity $\mathbf{u} = \sum \omega \hat{\mathbf{k}} (\ldots)$ (deep
  water: forward on a crest, back in a trough), two real fields to a
  transform. `Sea::sample(x, z)` reads them with Catmull-Rom weights
  over 4 x 4 texels (the slope is the cubic's own derivative) and
  carries the height to the step asked for by its rate.
- **How exact.** Against the plain sum of the modes in `f64`: equal on
  a texel; between texels a 1.5 m storm sea (0.37 m rms) is held to 6 mm
  rms in height and 2 cm/s in velocity (`sea/tests.rs`).
- **The wind.** `SeaSettings::params(wind, step)`: $H_s =
  \min(\texttt{height\_per\_ms} \cdot w^{\texttt{height\_power}},
  \texttt{height\_max\_m})$ in whole centimetres, $w$ the settings'
  speed times the storms' multiplier (the schedule or a `/weather`
  command; not the cycle's lulls, gusts or veer). The waves travel the
  way the settings' wind blows. The modes are computed again only when
  the centimetre changes.
- **The same on every machine.** Scalar `f32` (the phase and the
  transform's tables through `f64`), `libm` for every transcendental,
  a fixed order of operations, and `Sea::prepare` a pure function of
  the settings, the wind and the step whatever was prepared before. A
  test pins the bits of samples. The fields are derived: never saved,
  never hashed.
- **Displacement**. With `choppiness` $\lambda > 0$ each
  cascade also transforms $\mathbf D = i\hat{\mathbf k} h$ (the
  renderer's: crests lean in), a third field. `Sea::displaced(x, z,
  weights)` reads the weighted fields at $\mathbf x - \lambda \mathbf
  D(\mathbf x)$, one fixed-point step of $\mathbf x = \mathbf x_0 +
  \lambda \mathbf D(\mathbf x_0)$ as the wave map takes; `Sea::sample`
  stays the undisplaced read. `Sea::depth_fade(d)` $= e^{-k_p d}$, $k_p
  = \omega_p^2 / g$ of the longest part's peak: the share of the
  surface's motion left $d$ metres under it.

## 39a. The sea at a place

`lithium_core::sea::SeaPlace`, `Sea::surface` (`sea/place.rs`): the CPU
twin of the water columns' bake (`water_columns.wgsl` `bake`)
and the wave map's still surface (`wave_map.wgsl`
`column_top`) at level 0, so a body floats where the sea is drawn.

- **The column** (`SeaPlace::at(world, c, y0, reach)`). The water's top
  voxel $y_t$: up through liquid from $y_0$, or down through air to
  it, within `reach` voxels. None where anything but air stands over
  it up to the top of level 0's window (empty and uniform-air bricks
  passed whole): water under a roof stays flat, as it is drawn. The
  depth $d$: liquid voxels down from $y_t$, $1 \le d \le 255$. The rest
  level $y_r = y_t + 1 + \ell$, $\ell = (q - 256)/256$ for a part-full
  top voxel's level byte $q \ne 0$. The openness $o_1, o_2$ of the two
  evaluated cascades: of the 8 probes at height $y_t$ at $(\pm r, 0)$,
  $(0, \pm r)$ and $(\pm r', \pm r')$, $r$ = 96 and 384 voxels (6 m and
  24 m), $r'$ = 68 and 272 (the GPU's $r(\cos, \sin)$ rounded), the
  share $n$ that are liquid or outside the window, $o = \lfloor (3n +
  4)/8 \rfloor / 3$.
- **The surface** (`Sea::surface(place, x, z)`):

  $$
  a = \min\!\Big(\frac{d}{\max(16 d_f, 1)}, 1\Big),\quad
  \eta_0 = 16\,F_{\text{disp}}\big(\mathbf x;\ a\,o_1,\ a\,o_2\big),\quad
  \eta = \operatorname{clamp}\big(\max(\min(\eta_0, \kappa d),\ 1 - d),\ -R,\ R\big),
  $$

  $F_{\text{disp}}$ the displaced, weighted height (§39), $d_f$
  `shoal_depth_m`, $\kappa$ `shoal_ratio`, $R = 16 \min(H_s, 4)$ the
  sea's reach (`Sea::reach`); the surface stands at $S = y_r + \eta$,
  with the same sample's velocity and slope. As §14's $\eta$ at level 0 but
  for the cubic read of 128² grids against the GPU's bilinear one of
  256², and three things not twinned by decision: the wave pattern a
  river's flow scrolls, the ripple rings, and the last level's fade
  (a matter of where the camera is).
- **Over a point** (`sea::waves_over(world, p, reach)`, `Sea::over`):
  the column of $\mathbf p$'s voxel, looked for within $\lceil R\rceil$ +
  `reach` voxels, gives the surface over $\mathbf p$ and $y_t$; none
  while the sea is flat.
- **In a liquid** (`sea::in_liquid`): with waves over $\mathbf p$, no
  when $16 p_y \ge S$, else `flow::liquid_at` of its voxel lowered
  to $y_t$ (a point in a crest is in the column's top water); without,
  `liquid_at` of its own voxel (a flowing material, or moving water the
  flow sampler knows). The audio's under-water test uses it, and the
  walker's chest is the same test.
- **The pick** (`World::raycast_drawn`, `on_waves`): a level 0 hit on
  still water's top face by a ray going down ($d_y < -10^{-3}$) moves
  to $t \leftarrow \max(t - (p_y(t) - S/16)/d_y, 0)$, four times (a
  root of the ray against the surface under it); within a quarter
  voxel on a 0.5 m sea (`the_pick_meets_still_water_at_its_waves`). A
  crest standing in the ray's way before it reaches the water at rest
  is not met.
- **A point in a trough** (`Sea::trough_over(world, p)`): with $y =
  16 p_y$ and $y_r' = y_t + 1$, $o = (y_r' - y)/16$ metres when $S
  \le y < y_r'$, else 0: the water the world holds over a point in the
  air of a trough (§14 "In a trough"). The app asks the world's sea
  while the frame's step is in the world's hold under the same
  parameters, else its own `view_sea` prepared for the frame
  (offscreen wind offsets and flights).
- **Cost**: a column read walks the voxels up to the window's top a
  brick at a time where they are empty, and the water down a brick at
  a time where it is uniform; each buoyant object in open water reads
  one a step, a swimmer one, the entry test one an object a tick.

## Read next

- [water.md](water.md): the high-level page.
- [objects-physics-math.md](objects-physics-math.md): contacts and the
  integrator.
- [lighting-math.md](lighting-math.md): the shared lighting formulas.
