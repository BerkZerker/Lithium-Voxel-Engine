# Generation: maths

The noise library, the relief, strata, biome, flora, water, cave and tree
formulas of the default world, their constants and the tests that pin
them. The high-level page is [generation.md](generation.md).

Code in `crates/lithium-gen/src/`.

## Contents

1. [Notation and determinism](#1-notation-and-determinism)
2. [The noise library](#2-the-noise-library)
3. [Relief](#3-relief)
4. [Strata](#4-strata)
5. [Biomes](#5-biomes)
6. [Flora and the forest floor](#6-flora-and-the-forest-floor)
7. [Lakes, outlets and rivers](#7-lakes-outlets-and-rivers)
8. [Caves](#8-caves)
9. [Trees and leaves](#9-trees-and-leaves)
10. [Costs](#10-costs)
11. [Constants](#11-constants)
12. [Tests](#12-tests)
13. [Structures](#13-structures)

## 1. Notation and determinism

$(x, z)$ are world metres (y up); a level 0 voxel is $v_0 = 1/16$ m and
level $L$'s is $2^L v_0$. $S(e_0, e_1, t)$ is the Hermite smoothstep from 0
at $e_0$ to 1 at $e_1$. $h$ is a 32-bit integer hash (`lowbias32`,
`hash::hash_u32`); $u(h) \in [0, 1)$ its top 24 bits as a fraction.
Every stage seed is `feature_seed(seed, f)` for a feature number $f$.

**Determinism.** Every function below uses IEEE `+ - * /`,
`floor`, `abs`, `sqrt` and the crate's pure-Rust `sin`/`cos`/`atan2`
(`lithium-gen::math`); `clippy.toml` forbids the platform `f32` trig. A
voxel is decided by a test at its centre in world metres, so the same
voxel comes out of whichever chunk, level window or thread computes it;
caches (heights, trees, rivers) are pure functions of their keys (the
river and lake caches take a read lock for a lookup, so the
simulation's pool reads them concurrently). The
golden hashes ([§12](#12-tests)) pin the result on Linux x86-64 and
macOS aarch64.

## 2. The noise library

`math/noise.rs`. Gradient noise on the integer lattice: corner $(i, k)$
gets gradient $g_{ik}$, one of eight (2D: axes and diagonals) or sixteen
(3D: Perlin's twelve cube edges, four repeated), picked by
$h(\text{seed} \oplus 0\text{x}8DA6B343\,i \oplus 0\text{x}D8163841\,k)$.
With $f = p - \lfloor p \rfloor$ and the quintic fade
$\phi(t) = 6t^5 - 15t^4 + 10t^3$:

$$n(p) = \sqrt 2\;\mathrm{lerp}\Big(\mathrm{lerp}\big(g_{00}\cdot f,\ g_{10}\cdot(f - e_x), \phi(f_x)\big),\ \mathrm{lerp}\big(g_{01}\cdot(f - e_z),\ g_{11}\cdot(f - e_x - e_z), \phi(f_x)\big),\ \phi(f_z)\Big)$$

in about $[-1, 1]$, zero on lattice points, $C^2$. The 3D form scales by
0.97.

**Fractals.** Octave $i$ of a sum has its own seed $s_i = h(\text{seed}
\oplus 0\text{x}9E3779B9\,i)$ and a lattice offset $o_i$ from $s_i$'s bits
(otherwise every octave would vanish at the origin together). With
frequency $\lambda^i$ (lacunarity, 2) and amplitude $\gamma^i$ (gain, 0.5):

$$\mathrm{fbm}(p) = \frac{\sum_i \gamma^i\, n_{s_i}(\lambda^i p + o_i)}{\sum_i \gamma^i}$$

$$\mathrm{ridged}(p) = \frac{\sum_i \gamma^i\, v_i}{\sum_i \gamma^i},\quad v_i = (1 - \lvert n_{s_i}\rvert)^2\, w_i,\quad w_0 = 1,\ w_{i+1} = \mathrm{clamp}(2 v_i, 0, 1)$$

(Musgrave's ridged multifractal: each octave weighted by the one before,
so detail gathers on ridges and valleys stay smooth; in $[0, 1]$).

**Curl.** `curl2` returns $(\partial_z\psi,
-\partial_x\psi)$ of $\psi = \mathrm{fbm}$ by central differences of
$1/64$: divergence-free, so a meander does not pinch paths together.

**Worley points.** One feature point per cell, $c + \tfrac12 + j\,(u - \tfrac12)$
with jitter $j$ (`worley_point`, with the cell's hash as a stable id);
the landform regions search the nearest ones themselves (§3c).

**Profile splines** (`math/profile.rs`). Content gives
points $(x_i, y_i)$, $x$ increasing (at most 12). With secants
$d_i = (y_{i+1} - y_i)/(x_{i+1} - x_i)$ the tangents are $m_0 = d_0$,
$m_{n-1} = d_{n-2}$, $m_i = \tfrac12(d_{i-1} + d_i)$ where $d_{i-1} d_i > 0$
and 0 otherwise; on a flat segment both ends' tangents are 0, and where
$a^2 + b^2 > 9$ ($a = m_i/d_i$, $b = m_{i+1}/d_i$) both are scaled by
$3/\sqrt{a^2 + b^2}$ (Fritsch-Carlson). Between points the cubic Hermite
$P(x) = h_{00} y_i + h_{10} h m_i + h_{01} y_{i+1} + h_{11} h m_{i+1}$
($t = (x - x_i)/h$): it passes through every point and is monotone
between two of them, so it never overshoots; flat beyond the ends.

## 3. Relief

`terrain/relief/`, `Relief::sample_with`. The noise is sampled at $(x, z) + (O_x, O_z)$ (`origin_x_m`,
`origin_z_m`). Domain warp, $\lambda_w = 520$ m, $a_w = 70$ m:

$$(x', z') = (x, z) + a_w\,\big(\mathrm{fbm}^2_{w}(x/\lambda_w, z/\lambda_w),\ \mathrm{fbm}^2_{w'}(\cdot)\big)$$

(superscripts are octave counts). Continent $c = \mathrm{fbm}^3(x'/2400,
z'/2400)$, land $l = S(-0.32, 0.02, c)$, inland $i = S(0.05, 0.45, c)$:

$$h_0 = H_{\text{sea}} + (H_{\text{low}} - H_{\text{sea}})\,l + (H_{\text{up}} - H_{\text{low}})\,i + \eta(x, z).$$

The hills $\eta$: with a region layer (§3c) $\eta = S(0.84, 1, l)\,L(x, z)$
(none at the coastline, where the frame crosses the sea level at
$l \approx 0.84$), and the layer's levelling $\phi = S(0.84, 1, l)\,\Phi$
first moves the continent term $h_c$ (the first three terms of $h_0$) to
the region level, $h_c \leftarrow h_c + \phi\,(\max(\Lambda, H_{\text{low}}) - h_c)$;
the valley depth, the plateau rim and the terrace mask below are scaled
by $1 - \phi$ and the mountain mask by $1 - \phi\,(1 - S(0, 0.4, M))$
(its outer tail); without one (and in the frame the region sites
read) $\eta = 0$ (every pack supplies region landforms instead of a global relief swell).

**Sea cliffs:** with the `sea_cliffs` profile $K(e)$ of the
erosion (centimetres; default pack 26 m at $e \le -1$, 20 m at $-0.5$,
9 m at $-0.1$, none from 0.15) and, where $0.6 < l < 0.97$, the continent
re-sampled at a point moved by $120\,(\mathrm{fbm}^2(\mathbf x/70),
\mathrm{fbm}^2{}'(\mathbf x/70))$ metres, $l_2 = S(-0.32, 0.02, c_2)$:

$$h_0 \mathrel{+}= K(e)\,\big(1 + 0.25\,n(0.3\,\mathbf x/70)\big)\,S(0.83, 0.836, l_2),$$

a step just seaward of the frame's waterline ($l \approx 0.84$).
Both coast forms live in `relief/coast.rs`.

**Fjords** (`[stage.fjords]`): with $D(e)$ the `depth` profile
(metres under the sea at the mouth), $c_0 = -0.072$ the continent
field's value at the waterline ($l = 0.84$), $r$ the reach and $w$ the
half width (both per mille, in the continent and valley fields' units),
$c_h = c_0 + r$ and $s = 1 - S(c_0, c_h, c)$ (1 at the coast and
seaward, 0 at the head), the valley field $v$ and
$u = |v| / (w\,(0.45 + 0.55 s))$, the trough's weight is

$$\phi = \big(1 - S(0.55, 1, u)\big)\,S(0, 6, D)\,S(0, 0.3, s)\,S(c_0 - r/2, c_0, c)$$

for $c_0 - r/2 < c < c_h$ and $u < 1$ (0 elsewhere), its floor
$f = h_{\text{head}} - (h_{\text{head}} + D)\,(1 - (1 - s)^2)$, and after
every other relief form $h \leftarrow h + (\min(h, f) - h)\,\phi$. The
sea fills every column under its level, so the trough is drowned to
where its floor rises over 0; `ReliefSample::fjord` reports $\phi$.

**Detail** (`relief/detail.rs`, `[stage.detail]`), added in
`Fields::landform_height` after the landforms and the playa pull (times
$1 - \min(1, \text{level}\cdot\text{flat})$, so a playa's floor keeps
none, and times $1 - \text{calm}$: a volcano's crater, $1 - S(0.75, 1, u)$,
and its lava pools, the pool's depth weight, keep none either, so no
lava spills onto a bump). With $\mathbf g$ the gradient of the ground without detail
(central differences on an 8 m lattice of `Landforms::relief_height`,
the four nodes' gradients interpolated bilinearly, so it is continuous),
$s = S(0.12, 0.9, \lvert\mathbf g\rvert)$ the steepness, $M$ and $V$
the relief's mountain and valley masks, $e$ the erosion, $\beta$ the
biomes' `roughness_permille` blended by their landform shares and $E(e)$
the `erosion` profile (default pack $[(-1, 1.3), (0, 1), (1, 0.6)]$):

$$k = \beta\,E(e)\,S\big(0, 2.5, \lvert h - h_{\text{sea}}\rvert\big)\,\big(1 - 0.7\,V(1 - s)\big),\qquad
A = 2.5 + 4.5\,s + 3\,M \text{ m}.$$

The texture is $T = \sum_{i<7} \gamma^i\,\sigma_t(n_i)$ with
$n_i$ gradient noise at $2^i/40$ m$^{-1}$ on coordinates warped by
$9\,(n(\mathbf x/60), n'(\mathbf x/60))$ m, the gain
$\gamma = 0.62 + (0.34 - 0.62)\,s$, and each octave shaped by
$t = \mathrm{clamp}(-0.7 + 1.7\max(s, M) - 0.5e, -1, 1)$ between the
billow $b = 1.6(\lvert n\rvert - 0.24)$ ($t = -1$), $n$ ($t = 0$) and
the ridge $-b$ ($t = 1$) linearly. Gullies: in each 10 m cell with a
hashed chance of 180/256, a groove along the downhill unit vector
$\hat{\mathbf d}$ at the evaluated point, centred on the cell's
jittered point $\mathbf p$, with $a = (\mathbf x - \mathbf p)\cdot\hat{\mathbf d}/L$,
$c = (\mathbf x - \mathbf p)\cdot\hat{\mathbf d}^\perp/W$
($L$ 10-20 m, $W$ 1.5-3 m hashed), depth $G = w\,(1 - c^2)^2(1 - a^2)$
($w$ 0.5-1 hashed), the deepest of the 5 × 5 cells around. Outcrops: in
each 9 m cell with chance 0.3, a knob of radius $r$ 1.3-2.3 m and height
$o$ 0.5-1 (hashed), $O = \max o\,\big(1 - S(0.55, 1, d/r + 0.3T)\big)$
over the 3 × 3 cells around. The ground gains

$$k\,\big(A\,T - 1.6\,s\,G + 1.5\,(0.15 + 0.85\,s)\,O\big).$$

The bound `ReliefConfig::max_height_m` grows by
$2 \cdot 1.6\,(A_{\max} E_{\max})\sum\gamma^i + G + O$ (metres).

Valley weight $V = \big(1 - S(0, w_v, \lvert\mathrm{fbm}^2(x'/900, z'/900)\rvert)\big)\,l$.
Mountains: region mask $M = S(r_0, r_0 + 0.25, \mathrm{fbm}^2(x/1000, z/1000))\, S(-0.1, 0.25, c)\,(1 - 0.75 V)$
with $r_0 = 0.3 - 0.6\,p_m$ ($p_m$ the mountain share, 0.45), and

$$h_1 = h_0 + 1.6\,H_m\,M\,\rho^2,\qquad \rho = \mathrm{ridged}^{o_m}(x'/380, z'/380)$$

($o_m$ = `mountain_octaves`, 3 in the default pack; squaring steepens the flanks towards the crest). Valleys:
$h_2 = h_1 - \min(D_v V,\ \max(h_1 - H_{vf}, 0))$. Plateaus raise $h$
towards $H_{\text{up}} + H_p$ by a rim weight
$S(0.22, 0.27, \mathrm{fbm}^2(x/650, z/650))\, i\,(1 - M)(1 - V)$.
Terraces, in the band $b = \max(i, M)$ with mask
$t_m = S(0.05, 0.3, \mathrm{fbm}^2(x/450, z/450))\,b$ and step $\Delta$:

$$k = \lfloor h/\Delta\rfloor,\quad h_t = \big(k + S(0.42, 0.58, h/\Delta - k)\big)\Delta,\quad h_3 = h_2 + (h_t - h_2)\,t_m$$

(flat ledges, risers over the middle 16 % of each step).

**Crags** (`relief/cuts.rs`), applied with the mountains: with
the mask $w_c = S(c_0, c_0 + 0.12, \mathrm{fbm}^2(x/520, z/520))\,S(0.2, 0.6, M)$
($c_0 = 0.3 - 0.6\,p_c$, $p_c$ the crag share 0.45) and step $\Delta_c$
(30 m), the terrace formula with risers over the middle 8 %:
$h \leftarrow h + \big((k + S(0.46, 0.54, f))\Delta_c - h\big)\,w_c$.

**Canyons** after the terraces: region $\rho = S(r_0, r_0 + 0.15,
\mathrm{fbm}^2(x/1700, z/1700))\,b$ with $b = \max(i, M)$; field
$v = \lvert \mathrm{fbm}^2(x/1100, z/1100)\rvert / w$ ($w$ = 0.04);
for $v < 1$, $c = 1 - S(0.45, 1, v)$ stepped into four ledges,
$c_s = (\lfloor 4c\rfloor + S(0.35, 0.65, \mathrm{fract}(4c)))/4$, and
$h \leftarrow \max(h - D_c\,c_s\,\rho,\ \min(F_c, h))$ ($D_c$ 35 m,
floor $F_c$ 3 m).

**Chasms** last: the distance to the chasm field's zero line in metres,
$d = \lvert n\rvert / \lVert\nabla n\rVert + 0.25\,n_w(x/2.5, z/2.5)$
($n = \mathrm{fbm}^2(x/700, z/700)$, the gradient by forward differences
of 0.5 m, computed only where $\lvert n\rvert$ could be within reach); a
column with $d$ under the half width
$\tfrac12 W \rho\,(0.6 + 0.8\,u(x/90, z/90))$ ($W$ 5 m) drops by
$D_h\,S(0, 0.4, \rho)$ (40 m), never below its floor.

**Erosion and the fold.** With $\lambda_e$ =
`erosion_wavelength_m` (1.8 km) the erosion is
$e = \mathrm{clamp}(2.5\,\mathrm{fbm}^3(x/\lambda_e, z/\lambda_e), -1, 1)$
(three octaves spread about 0.2, so most land lies inside $[-1, 1]$; at
the noise origin like the rest of the relief). The mountains' term is
multiplied by $P_m(e)$ and the region layer's height $L$ by $P_h(e)$, the
profiles `erosion_mountains` and `erosion_hills` (per mille; default
pack: $P_m$ 1.25 at $e = -1$, 1.15 at -0.4, 0.95 at 0.1, 0.65 at 0.6,
0.45 at 1; $P_h$ 1.15, 1, 0.8 at 0.5, 0.5 at 1). The ridge fold is
$f = 2\,S(0, 4w_v, \lvert \mathrm{fbm}^2(x'/900, z'/900)\rvert) - 1$, the
valley field's own value: -1 where the valleys run, 1 between.

Finally $h = h_3 + (h_s - h_3)\,w_s$, where the optional spawn meadow
($R_s$ = `spawn_radius_m`, 0 by default) has
$w_s = 1 - S(R_s/2, R_s, \lvert(x, z)\rvert)$ and $h_s = H_s + 0.8\,n(x/60, z/60)$.
The highest ground the relief can make, $H_{\text{up}} + H_h + 1.6 H_m + H_p$,
bounds every search (`max_height_m`; the region layer adds up to its
largest amplitude).

### 3b. Formations and islands

`formations.rs`: a site per $\ell$ = 90 m cell at $(c + 0.15 + 0.7u)\ell$
picks a kind by $u < \sum_k c_k\kappa_k$ ($\kappa_k$ its region, as
the cave floors'); its ground $h$ is the relief at the centre, and the
rock starts 2 m under the lowest foot. With a surface noise
$\delta = 0.98\,n^{3D}(x/2.2, y/1.4, z/2.2)$ added to the signed
distance within 0.7 m of the surface: a spire of height $H$ and radius
$R$ has $r(y) = R(0.15 + 0.85q^{0.75})s_j$, $q = 1 - (y-h)/H$, $s_j \in
[0.9, 1]$ a hash per 3 m layer; a hoodoo column $r(u) = R(0.65 +
0.35(2u-1)^2) + 0.6R\max(0, 1-4u)$ under a cap disc of radius $1.7R$ and
height $0.9R$; an arch's rib follows the half ellipse $(u/a)^2 +
((y - y_f)/b)^2 = 1$ ($a$ half the span, $b$ from the foot to the
height), distance $(\rho - 1)\,|p|/\rho$, thickness $R(1 + 0.6(1 -
e_y))$ and depth $1.29R$ across.

`islands.rs`: a site per 320 m cell with chance 0.45, top
$y_t \in [130, 220]$ m over the sea, radius $R$; it is dropped if the
ground under its centre plus 50 m reaches its underside. The outline is
$q = d/(R(0.8 + 0.4v(1.7\hat{d})))$ ($v$ value noise of the direction),
the top $y_t + 1.6(v(\mathbf{x}/9) - 0.5) - 2.5q^2$, the underside
$1 + 0.9R(1-q)^{1.5}(0.6 + 0.8v(\mathbf{x}/4.5))$ below it. Blades
(3-8 voxels, the ramp by height) and flowers on 65 % and 4 % of the top's
columns at levels 0 and 1; trees on an 8 m grid (42 %) where $q < 0.7$,
grown as the species table grows them.

### 3c. Landform regions and the spawn

`terrain/regions/`. Regions: warp $(\tilde x, \tilde z) = (x, z) + 0.6a\,(g, g)(x/\lambda, z/\lambda)$
($g$ gradient noise, $a$ = 150 m, $\lambda$ = 900 m), Worley sites $s_j$ of cell $C$ = 700 m
(jitter 0.9) in the 3x3 cells around $(\tilde x, \tilde z)/C$, distances
$d_j$, $F_1 = \min d_j$, weights
$w_j = 1 - S(0, b, d_j - F_1)$ ($b$ = 150 m) normalised; region $j$'s
landform $k_j$ is drawn (hash of its cell) from the weights of the biome
the climate gives at $s_j$ over the frame height there, and its level
$\Lambda_j$ is the continent term $h_c$ at $s_j$ (both memoised per
thread). $\Lambda = \sum_j w_j \Lambda_j$, $\Phi = \sum_k W_k \phi_k$
($\phi_k$ = `flatten_permille`/1000) and
$L = \sum_k W_k L_k + \tfrac12 m\,(1 - \Phi)\,\sigma_{2.5}(\mathrm{fbm}^2(x/6, z/6))$
with $W_k = \sum_{j: k_j = k} w_j$, $m$ the micro height and
$\sigma_k(n) = kn/(1 + \lvert kn \rvert)$ (a rational soft clip: exact
IEEE operations). One shape warp for all landforms,
$\delta = 0.6\,g(p/\lambda_s) + 0.2\,g(3.7p/\lambda_s)$ per axis
($\lambda_s$ = `shape_warp_wavelength_m`, 260 m), $r = p + a_k\,\delta$;
amplitude $A = A_{\min} + (A_{\max} - A_{\min})\,S(-0.25, 0.25, g(p/4\lambda))$
(foothills: $S(0, 0.5, M_w)$, $M_w = S(r_0 - 0.3, r_0 + 0.1, \cdot)$ the
widened mountain mask), $u = r/\lambda$, and $\hat n = \mathrm{fbm}^o(u)/s_o$
the fBm over its spread $s_o = 0.30\sqrt{\sum a_i^2}/\sum a_i$ (gradient
noise's standard deviation is 0.30, measured):

| Kind | $L_k$ |
|---|---|
| plains, rolling | $\tfrac A2\,(1 + \sigma_{1.5}(\hat n))$: one spread is 60 % of the way to the crest, two 75 % |
| downs | $A \min(1.2, \rho/0.75)$, $\rho = \mathrm{ridged}^o(u + 0.35\,\delta\,\mathrm{ridged}^2(u))$, $\delta$ a hashed direction (the shear makes one scarp) |
| foothills | $A \min(1.2, \mathrm{ridged}^o(u)/0.75)$ |
| knolls | $A\,(\max_{\text{cells}} (1 - d^2)^2 g\,(1 + 0.15\,\mathrm{fbm}^3) + 0.12\,\tfrac12(1 + \sigma_{2.5}(\mathrm{fbm}^3(0.3u))))$, a dome in a share of the cells, $d$ the distance to its centre over its radius with the long axis 1.6x |
| mesas | $A$ times the mesa steps of §5b at $p/\lambda$ (no warp) |

The spawn (`terrain/spawn.rs`): start $= r(\cos\theta, \sin\theta)$ with
$\theta = 2\pi u_1$, $r = R\sqrt{u_2}$ ($R$ = `spawn_search_m`, $u_i$ from
the world seed's hash), then the first of 4,096 candidates on a square
spiral 16 m apart that passes the safe-landing tests of generation.md §3,
with ground $h < c$ for the caller's ceiling $c$ (the app: the cloud base
less the 2.5 m eye).

### 3d. The Scar's craters

`terrain/scars.rs`. Cell $C$ (2 km) at $(i, k)$ holds a crater when
$u(h) <$ the chance (0.6), $h = h(\text{seed}, i, k)$; radius
$R = R_0 + (R_1 - R_0)\,u_1$ (250-550 m); centre
$c = (i, k)\,C + m + (C - 2m)(u_2, u_3)$ with $m = R(1 + \omega)$, so the
disc and its wobble lie in the cell and a point asks one cell only. The
outline wobbles: $q = d / (R(1 + \omega\,(2v(1.7\hat d + 9) - 1)))$ ($v$
value noise of the direction $\hat d$, $\omega$ 0.08). The level
$\Lambda$ is the mean of the ground (without craters) at $c$ and at
$c + \tfrac R2 \hat\theta_j$ for eight directions $\theta_j$, memoised per
thread; a crater with $\Lambda <$ sea + 1 m is refused. With the
`flatten` profile $F$ and the `profile` $P$ (per mille of $R$):

$$h' = h + (\Lambda - h)\,F(q) + R\,P(q) + A_r\,\mathrm{ridged}^3(\mathbf x/\lambda_r)\,S(0.24, 0.32, q)(1 - S(0.36, 0.6, q))$$
$$h'' = h' + \max(s + 2 - h', 0)\,S(0.5, 0.9, F(q))$$

($A_r$ 3 m, $\lambda_r$ 40 m, $s$ the sea level). Default pack: $P$
through $(0, -36)$, $(50, -50)$, $(110, -60)$, $(200, -56)$, $(280, -30)$,
$(335, 26)$, $(400, 16)$, $(480, 5)$, $(620, 0)$; $F$ through $(0, 1000)$,
$(340, 1000)$, $(520, 750)$, $(800, 350)$, $(1000, 0)$. The **scar
influence** is $\sigma = \mathrm{clamp}(1 - q, 0, 1)$. Trees and shrubs
are scaled by $1 - S(0.12, 0.4, \sigma)$; lakes, river sources,
formations and the spawn are refused where $\sigma > 0.2$, and so are
the landforms' lava pools.

**Fallen trunks** (`scar_props.rs`). A props cell's chance gains
$p_b\,\beta(\sigma; b_0, b_1)$ thrown boulders and
$p_t\,\beta(\sigma; t_0, t_1)$ trunks, $\beta$ a band with soft edges over
a fifth of its width (boulders 0.3-0.72, trunks 0.03-0.47, peaks 0.16 and
0.45). A trunk at $p$ lies along the outward unit vector $\hat o$ turned
by $0.2j$ ($j \in [-1, 1]$ hashed; $\hat o + 0.2j\,\hat o^\perp$
normalised), half length 2-3.8 m, its root plate a disc across the axis at
$p - \tfrac L2 \hat d$, radius $2.6\,r\,(0.55 + 0.6\,v)$ (ragged by value
noise), 0.35 m thick, its centre $0.7$ of its radius over the ground there
($\text{Fields::height}$, so every chunk agrees).

### 3e. Tepuis

`terrain/tepuis.rs`. Cell $C$ (420 m) at $(i, k)$ holds a candidate when
$u(h) <$ the chance (0.3); radius $R = R_0 + (R_1 - R_0)u_1$ (50-110 m),
height $H = H_0 + (H_1 - H_0)u_4$ (60-130 m), centre as a crater's with
the margin $m = \rho - (R_1 - R)$, $\rho = R_1 + 3A_o + A_f + e_1$ the
largest reach ($e_1$ the wall profile's last $x$), so the whole tepui
lies in its cell. Its level $\Lambda$ is the mean ground (the landforms',
without tepuis or craters) at $c$ and $c + 0.8R\,\hat\theta_j$; the site
stands when $\Lambda >$ sea + 2 m, the climate's nearest biome at $c$
(ground $\Lambda$) is a host, and no crater candidate's disc
$r(1 + \omega)$ comes within $\rho$ of $c$. The signed distance outside
the outline is

$$e = |\mathbf x - c| - R + \frac{A_o}{\sigma_3}\,\mathrm{fbm}^3(\mathbf x/\lambda_o) + A_f\,n(\mathbf x/\lambda_f)$$

($A_o$ 18 m, $\lambda_o$ 90 m, $\sigma_3$ the three-octave spread,
$A_f$ 1.2 m, $\lambda_f$ 7 m). With the `wall` profile $W$ (per mille of
$H$ by $e$ in centimetres), $F = 1 - S(0, e_1, e)$ and the lip
$\ell = S(0.6, 0.95, W(e))$:

$$h' = \max\Big(h,\; h + (\Lambda - h)F + W(e)\big(H + \ell\,\tfrac{A_t}{\sigma_3}\mathrm{fbm}^3(\mathbf x/\lambda_t)\big)\Big)$$

($A_t$ 1.5 m, $\lambda_t$ 45 m). Default pack: $W$ through $(-600,
1000)$, $(-150, 990)$, $(120, 210)$, $(600, 140)$, $(1500, 70)$, $(3000,
15)$, $(4000, 0)$: the monotone cubic falls 78 % of $H$ over 2.7 m (a
slope over 20 for $H$ 80 m). The **top influence** is $\tau = 1 - S(2,
6, e)$.

## 4. Strata

`terrain/strata.rs`, `StrataParams::classify` with slope
$\sigma = \lVert\nabla h\rVert$ (central differences over ±0.5 m) and the
patch noise $q = n(x/11, z/11)$:

| Condition | Top | Below |
|---|---|---|
| $\sigma > 1.3$ (cliff) | rock band at the voxel's height | bands to 2.5 m, then rock |
| $h < h_{\text{sea}} + 1.2 + q/2$ | beach | beach, 1.5 m |
| $\sigma > 0.8$ | scree ($q > 0.25$) or subsoil | subsoil, 0.6 m |
| else | soil (replaced by the biome's ground) | subsoil, $0.8 + 0.4q$ m |

The five roles are the stage's material keys (default pack: rock `stone`,
beach `sand`, scree `gravel`, subsoil `dirt`, soil `grass`).

**Bands.** The band of a voxel at height $y$ is
$B\big[h(\lfloor (y + \delta)/T\rfloor \oplus \text{salt}) \bmod \lvert B\rvert\big]$
with the band list $B$ (stone, limestone, stone, sandstone, limestone,
sandstone), thickness $T = 1.1$ m and undulation
$\delta = 1.5\,n(x/45, z/45)$ m: hashed order, so the layering does not
repeat with an obvious period.

**Karst.** Where the cave region weight $\kappa > 0.3$ (§8), all rock
under the soil is limestone (starting from the soil boundary avoids
creating a thin shell of mixed stone-and-limestone bricks at the cave roof).

## 5. Biomes

`terrain/biomes.rs`, `BiomeTable::climate`, `mix`. Temperature,
moisture and weirdness, $\lambda_T = 600$ m, $\lambda_M =
500$ m, $\lambda_W = 450$ m (tuned so distinct biomes are reachable on foot):

$$T = 0.35 + 1.7\,\mathrm{fbm}^3(x/\lambda_T, z/\lambda_T) - \ell\,\max(h - h_\ell, 0),\qquad
M = 2\,\mathrm{fbm}^3(x/\lambda_M, z/\lambda_M) + m_s\big(1 - S(h_{\text{sea}}, h_{\text{sea}} + 2.5, h)\big),\qquad
W = 1.8\,\mathrm{fbm}^3(x/\lambda_W, z/\lambda_W)$$

(the bias 0.35 and the three spreads are `temperature_bias_permille` and
`spread_permille`)

with the lapse $\ell = 0.011$ per metre above $h_\ell = 30$ m (1.1 per mille
of the range per metre) and the shore wetness $m_s = 0.4$.

Within the
spawn radius $R$ (120 m), $(T, M)$ is pulled to the spawn biome's centre by
$1 - S(R/2, R, r)$.

Each biome $k$ has a centre $c_k$ in the $(T, M, W)$ space (the common
biomes at $W = 0$, mushroom and volcanic at 0.9, fairyland at -0.9) and
an erosion range $[e_0, e_1]$ (default $[-1, 1]$, the
whole field): its squared distance from the climate is
$\lVert (T, M, W) - c_k\rVert^2 + \max(e_0 - e,\ e - e_1,\ 0)^2$ with
$e$ the relief's erosion.
With $d_1 \le
d_2$ the distances to the two nearest centres $a$, $b$ and the band
$\beta$ (`blend_permille`, 0.12):

$$w_b = \tfrac12\,\big(1 - S(0, \beta, d_2 - d_1)\big) \in [0, \tfrac12].$$

Continuous parameters $P$ blend as $(1 - w_b)P_a + w_b P_b$; a categorical
choice takes $b$ when $u(h(\text{column})) < w_b$ (dithered per column).
With the default fields, $\beta$ spans about 32-64 m of ground.

**The scar biome** is left out of the climate's choice. With the
scar influence $\sigma$ and $k = S(\sigma_0, \sigma_1, \sigma)$
(`scar_blend_permille`, 0.12 and 0.25) the mix becomes $(a, \text{scar},
k)$ for $k < \tfrac12$ and $(\text{scar}, a, 1 - k)$ above ($a$ the
climate's nearest; continuous at $\tfrac12$); the landform shares are
scaled by $1 - k$ and the scar biome takes $k$ (it has no landform, and
the landforms and region sites read $\sigma = 0$: the craters are
measured on the ground they make). The tepuis' top biome is masked
the same way by $\tau$ (`blend_permille`, 0.3 and 0.7); where both masks
are up the stronger wins (a tepui never stands near a crater).

**Surface rules** (`surface_rules.rs`). Per column, the biome's
rules in order; rule $r$ holds when the slope, the height over the sea,
$\sigma$, $e$ and the fold (sampled on the column grid and interpolated
like the climate, the fold only when a rule tests it) lie in its
inclusive ranges, a gradient noise $n(\mathbf x/\lambda_r)$ seeded by the
world, the biome and the rule lies in its band (when $\lambda_r > 0$),
and, last because it scans the chunk's lakes and rivers, water lies
within its `near_water_cm` (`WaterGrid::near`). A crack test
holds within half the width $w$ of a Worley edge: with $d_1 \le d_2$ the
distances to the two nearest feature points of cells of size $c$
(jitter 0.9, the 3 x 3 cells around), $\tfrac12(d_2 - d_1)\,c < \tfrac w2$. The first that holds
sets the top voxel and the layer under it (un-banding a cliff column),
raises the layer's depth to its own, and scales the blade chance.

### 5b. Landforms

`terrain/landforms.rs`: `Fields::height` adds to the relief $h_r$ the
landforms of every biome near the climate point, $\sum_i s_i L_i$, each
evaluated with the climate at $h_r$. The shares are continuous
everywhere (`BiomeTable::shares`): $s_i = k_i / \sum_j k_j$,
$k_i = 1 - S(0, \beta, d_i - d_{\min})$ with $d_i$ the distance of biome
$i$'s centre from the climate point and $\beta$ the blend band. (The
materials' two-biome mix $(a, b, w_b)$ switches its second biome where
three biomes meet, so a height blended by it would step there; the
shares do not.)

- **Dunes** ($A$ 5 m, $\lambda$ 48 m): ridges $r = 1 - 2.2|n(u, z/\lambda
  \cdot 0.3)|$ with $u = x/\lambda + 0.6\,\mathrm{fbm}^2(\mathbf{x}/4\lambda)$, and a
  second set at 2.3x: $A(0.75\,\rho(r_1) + 0.3\,\rho(r_2))$,
  $\rho(r) = \mathrm{clamp}(r)^2(1 + s)$.
- **Mesas** ($A$ 14 m per step, two steps, $\lambda$ 160 m): $A\sum_i
  S(\ell + 0.09i, \ell + 0.09i + 0.012, \mathrm{fbm}^3(\mathbf{x}/\lambda))$,
  $\ell = 0.35 - 0.7s$: tablelands whose sides are sheer, so the
  biome's bands show.
- **Volcano** (cell 450 m, chance 0.75, radius $R$ 150 m, height 75 m):
  a cone in the cell if its centre's climate is the biome's,
  $A\,e\sqrt e\,(1 + 0.08\sin(7\theta + 2\cos 3\theta)(1 - e))$ with
  $e = (1 - q)/0.84$, $q = d/R$; inside $q < 0.16$ a crater, a flat floor
  at $0.74A$ (lava where $q/0.16 < 0.7$) under a rim rising to $A$.
  Lava pools: on the plains ($w > 0.45$, ground over the sea) where
  $n(\mathbf{x}/45) < -(0.35 - 0.7p)$ a 1.2 m hollow, lava on its floor.
- **Flats** (riverlands): the ground lowered by $0.9\,s\,\min(h_r - t,
  \rho)$ towards $t$ = 1.6 m over the sea ($\rho$ = `reach_cm`, 6 m: a
  bounded pull, so where the share changes with the height (the
  altitude lapse) a slope never turns over), then channels where
  $\min(|n_1(\mathbf{x}/150)|, |n_2(1.7\mathbf{x}/150)|) < 0.03 + 0.06s$,
  a bowl reaching 1.1 m under the sea, which the water stage fills,
  faded by $1 - S(\rho, 2\rho, h_r - t)$ on higher ground.
- **Playa** (salt flats): with the biome's share $s$, the land's
  smoothed level $L$ (the relief height $h_r$ at the corners of a 96 m
  lattice, memoised per thread, interpolated bilinearly) and its slope
  $g = |\nabla L|$,
  $$h = h_r - s\,\rho + A\,\mathrm{mesa}(\mathbf x/\lambda)\,S(0.8, 0.95, s)\,[s > 0.8] + s\,(1 - S(0.03, 0.08, g))\,\mathrm{clamp}(L - h_r, -6, 6)$$
  ($\rho$ = `reach_cm` 2.5 m the sink, $A$ 9 m, $\lambda$ 160 m, the mesa
  steps of share 0.06 and two steps; the clamp bounds the pull as the
  flats' is bounded). The other landforms' offsets are scaled by
  $1 - s$.
- **Crevasses:** with $n = \lvert n(0.3x/\lambda, z/\lambda)\rvert$
  ($\lambda$ 70 m), width $w = 0.03 + 0.06p$ ($p$ = `share_permille`,
  0.3) and the biome's share $s$, a crack
  $h \mathrel{-}= A\,S(0.6, 0.9, s)\,S(0, 0.25, 1 - n/w)$ where $n < w$
  ($A$ 14 m): sheer walls, a flat floor. With `flatten_permille` $f$
  and `reach_cm` $r$ (an ice field) the landforms report
  the fill $\phi = \sum_b s_b f_b$ and its height $r$ (weighted by
  $s_b f_b$), and `Fields::landform_height` adds
  $\min(1,\phi)\,\max(0, L + r - h)$ to the relief $h$ before the
  crack, $L$ the land's smoothed level (`Landforms::level`), keeping
  $1 - \min(1,\phi)\,S(0, 2, \max(0, L + r - h))$ of the detail.
- **Frozen lakes** (`water/ice.rs`): in a column whose surface $t$
  is a lake's level within its extent, a lake whose cell's biome has
  `lake_ice` $m$ and `lake_ice_cm` $d$ turns the water voxels with
  centre in $[t - \max(d, v), t)$ ($v$ the voxel size) into $m$.
- **Karst:** cell $C$ (90 m) holds a tower when $u(h) <$ 0.65;
  radius $R = R_m(0.45 + 0.55u_1)$ ($R_m$ 26 m), height
  $H = A(0.45 + 0.55u_4)$ ($A$ 70 m), centre as a volcano's with the
  margin $R(1 + 0.18) + 0.7$; it stands when the climate's nearest
  biome at its centre, at the smoothed level $L$ there, is the karst.
  With $w = 2v(1.3\hat d + 5) - 1$ and a 0.7 m flute
  $f = 0.7\,n(0.3\mathbf x)$, $q = (d + f)/(R(1 + 0.18w))$ and
  $$h = h_r + H\,(1 - q^4)^{3/8}\quad (q < 1),$$
  the power by three square roots (exact). The plain is pulled towards
  $L$ by $0.8s$ as a playa's floor is (`flatten_permille`).
- **Coastal column fields** (`biomes/coast_columns.rs`): the
  influence $k = S(\ell, \ell + 0.1, \mathrm{fbm}^2(\mathbf x/\lambda))\,
  B(h)\,S(0.6, 0.7, l)\,(1 - S(0.99, 0.999, l))$ with
  $\ell = 0.3 - 0.6p$ ($p$ = `share_permille`, $\lambda$ =
  `wavelength_m`), $B(h) = S(a - f, a, h)(1 - S(b, b + f, h))$ over the
  band $[a, b]$ (`band_cm`) and fade $f$, $h$ the relief under the
  landforms over the sea and $l$ its land share; the biome's share is
  $S(c_0, c_1, k)$ over `blend_permille` (the strongest of the masks
  wins). Callers holding the ground with the landforms skip $h$ and $l$
  where that ground is 12 m outside the band.
- **Columns:** the hexagon of side $a$ (`size` 20 dm: 2 m) holding
  $\mathbf x$ by cube rounding of its axial coordinates
  $q = (\tfrac{\sqrt3}{3}x - \tfrac13 z)/a$, $r = \tfrac23 z/a$, centre
  $\mathbf c$. With $g = S(0.7, 0.8, s)$ ($s$ the biome's share), the
  patch $P = S(\ell, \ell + 0.08, \mathrm{fbm}_2(\mathbf c/\lambda))$,
  $\ell = 0.25 - 0.5p$ ($\lambda$ 110 m, $p$ = `share_permille` 0.55) and
  $u$ the cell's hash in $[0, 1)$:
  $$h = h_r + g\,P\,A\,(0.35 + 0.65u)\quad (A\ 5\ \mathrm m),$$
  and the ground pulled towards $L$ by $g\,P\,f$ ($f$ = `flatten_permille`
  0.9). Every term but $g$ is the cell's, so a column's top is flat
  wherever the biome's share is over 0.8.

**Patch ground**: with $p = 0.8\,v(\mathbf{x}/7) + 0.2\,v(\mathbf{x}/1.5)$
(value noise) and $e = 0.9\,s_p$ ($s_p$ the patch share), a soil column
with $p < e$ takes the patch ground and no blades; otherwise its blade
density is scaled by $S(e, e + f, p)$, $f$ = `patch_fringe_permille`
(0.3, about 2 m of ground), so blades thin out over a fringe around each patch.

## 6. Flora and the forest floor

`terrain/flora.rs`, `blade_at`, per level 0 column with grass density
$g$ (biome `density_permille` times the stage's `grass_scale_permille`,
capped at 1, times a noise), local forest density $f$ (biome tree chance
times the forest patch noise) and patch noise $q$:

0. **Reed** (`reed_at`, checked first) if the column's reed density
   $p > 0$ (the biome's `reeds_permille`, thinning to 0 at
   `reed_shore_cm` over the sea) and $u(h_r) < p$: height between
   `reed_height`'s bounds, the head on top with probability
   `reed_head_permille` / 1000. Otherwise the grass below (`grass_at`).
1. **Bare floor:** if $\tfrac12 + \tfrac12 q < \beta_f\,f$ no blade and no
   understorey ($\beta_f$ = `bare_floor_permille`, forest 0.75, swamp 0.3).
   With $q$ spread about a centre of 0, a full forest is bare on roughly
   40-60 % of its floor, in patches of the noise's 11 m feature size.
2. **Blade** if $u(h_1) < g\,(1 - 0.35 f)$: height between the biome's
   bounds by the tall-grass noise, colour ramp by thirds of the height,
   a flower head instead of the tip with probability
   $p_f\,(0.5 + 1.5\,\mathrm{clamp}(q + 0.1, 0, 1))$.
3. Otherwise **understorey** (1-2 voxels) if
   $u(h_5) < p_u\,(0.4 + 0.6(\tfrac12 + \tfrac12 q))$.

Mushrooms: probability $0.004\,\mu f^2\,\mathrm{clamp}(2.5(q + 0.1), 0, 1)$
per column ($\mu$ the biome's mushroom density).

**Coarse colour (levels 2+, `place_coarse`).** A level $L$ turf
column $(g_x, g_z)$ samples up to $N = 4$ level 0 columns
$(2^L g_x + a_i, 2^L g_z + b_i)$, $a_i, b_i$ from successive hashes of
the column; the first whose `blade_at` is taller than 2 voxels (not a
clover sprig) gives the material of its top voxel (tip or head). If none
does, the column still takes one with probability $\min(1, \eta g)$,
$\eta$ = `coarse_hide_permille` / 1000 (default 6; the
blades of the neighbours hide its bare ground at a distance; `blade_at`
with $g = 1$, which keeps the bare-floor rule). The same material covers
the riser voxels of the column's turf down to its lowest 4-neighbour.
Visible coverage is then $1 - (1-p)^4$ plus the fallback, against
level 1's $1-(1-p)^4$ with standing blades that hide what is between
them. Level 1's standing blades cover more than their footprint from any
view but straight down, so a cover estimated from level 1's footprint
alone leaves level 2 darker than level 1 at the hand-over; the larger
$\eta$ makes up for it. The `--albedo-scan` ring comparison is the check.
Cost: up to five `blade_at` calls per turf column at levels 2+, and the
grass height and forest noises are sampled at every level.

**Extended blade LODs and bare-turf hiding.** With `blade_lods = 2`, level 2 column $(x, z)$ draws
level 1's blade on column $(2x + (i \bmod 2),\ 2z + \lfloor i/2 \rfloor)$,
$i = H(s, x, z) \bmod 4$, at height $\lceil h_1 / 2 \rceil$: the share of
columns with a blade is level 1's and the side area per unit of ground
$\approx$ level 1's (`level_2_blades_keep_level_1_cover`). With
$\beta$ = `coarse_bare_permille` / 1000, a turf column with $g = 0$ takes
the hide chance $\eta \beta \bar g_8$ ($\bar g_8$ its eight neighbours'
mean grass) in place of $\eta g$.

**Coarse reeds (levels 2-4, `place_coarse_reeds`).** A level 0
reed bed of density $p$ (reeds per column) and mean height $\bar H$
(level 0 voxels) has, per column of ground, the side area
$A_0 = p \cdot 1 \cdot \bar H$ (voxels wide times voxels tall): what a
view along the shore sees, and with it how much of the ground and the
water behind the bed a grazing ray reaches (transmittance about
$e^{-A s}$ over a path of $s$ columns). A level $L$ column is
$w = 2^L$ level 0 columns wide. It stands a stalk $w$ wide and
$n = \mathrm{clamp}(\mathrm{round}(H/w), 1, n_{\max})$ voxels tall
($H$ a level 0 reed height from the column's hash) with probability
$q_L = \min(1, p\,w)$, so per level 0 column of ground

$$A_L = \frac{q_L \cdot w \cdot n w}{w^2} = q_L\,n \approx p\,w \cdot \frac{\bar H}{w} = A_0$$

while $q_L < 1$ (test `coarse_reeds_keep_the_bed_cover`, within 10 % at
levels 2 and 3 for $p = 0.1$). Seen from straight above the stalks
cover $q_L$ of the ground against $p$ at level 0, $w$ times more; the
views that matter at 120 m and beyond are grazing ones. The any-rule
(a stalk wherever any of the $w^2$ columns has a reed) gives
$q = 1-(1-p)^{w^2}$: 0.81 at level 2 for $p = 0.1$, $A$ 1.8 times too
large, a wall at level 3; level 1 keeps it ($1-(1-p)^4 = 0.34$, a
saturated grazing view, within 1 % of level 0 at the 60 m hand-over).
$n_{\max} = \lfloor 1.65\,\mathrm{m} / v_L \rfloor$ (the flora's
`FLORA_MAX_HEIGHT_M` bound; 6, 3 and 1 voxels at levels 2-4); at level
5 and coarser $n_{\max} = 0$, no stalks stand and the reeds take part
in the turf colour above. Where stalks stand, the turf colour
samples `grass_at` (reeds excluded), so the bed is not counted twice
from above. The hash is `COARSE_REED_SALT` plus the level, independent
of level 0's: a level's stalks are not the level 0 reeds' positions, only
their density. Cost: one hash per shore column with $p > 0$ at levels
2-4; bricks only along reed shores.

## 7. Lakes, outlets and rivers

`terrain/water.rs`, `Lake::for_cell`. A 128 m cell holds a lake with the
hashed chance $\rho_\ell\,128^2/10^6$ (24 per km²), times the
`lakes_permille` of the biome at the cell's middle (`lake_biomes.rs`;
asked only when the hash is under the chance times the largest biome's,
so a pack whose biomes keep 1000 asks nothing), the radius scaled by its
`lake_radius_permille` (the default pack's moor: 2.5, so nearly every cell,
and 0.55: 4.4-9.9 m). Its centre is the
lowest of six hashed points in the middle 40 % of the cell. Radius $r$
in 8-18 m, depth in 1.5-4.5 m, a shore $r(\theta)\,(1 + a_2 P_2 + a_3 P_3)$
with two hashed lobes ($\lvert a\rvert \le 0.15$) and a 0.8 m wobble. The
level is the lowest ground on 16 directions at the shore ($k = 1$) and
the bank ($k = 1.6$), less 0.15 m, floored to a voxel:

$$\ell = v_0\Big\lfloor \big(\min_{\theta, k} h(c + k\,r(\theta)\,\hat\theta) - 0.15\big)/v_0\Big\rfloor.$$

Refused if $\ell < h_{\text{sea}} + 0.5$, if the rims rise more than
$\min(4, 0.4r)$ m over $\ell$, if the centre is over 3 m above $\ell$
(a hill top), or near a sinkhole.

**Cenote** (`water/cenote.rs`): a site of a biome with cenote
share $c$ is one when $u(\text{next}(h_0 \oplus s_c)) < c$. Radius $r$
in 7.5-15 m, drop $\delta$ in 4-7 m, depth $D$ in 3-5 m, lobes at 0.3 of
a lake's, reach $1.3\,r(1 + 0.6a) + 0.8$. With $\ell_0$ and $h_1$ the
lowest and highest ground on 16 directions at $k = 1$ and $1.3$ (plus the
wobble), $\ell = \max(v_0\lfloor(\ell_0 - \delta)/v_0\rfloor,
v_0\lceil h_{\text{sea}}/v_0\rceil)$; refused if $h_1 - \ell_0 > 6$ m,
$\ell_0 < h_{\text{sea}} + \delta_{\min}$ or near a sinkhole. Inside the
shore the ground is $\min(h, \ell - D(1 - t^6))$, $t = \rho/r(\theta)$
(a flat bed falling steeply under the walls), outside it is untouched:
every wall column stands at least $\ell_0 - \ell \ge \delta$ over the
water.

**Outlet** (every lake, `outlet_percent` 100): direction $\hat o$ of the
lowest bank sample; lip $\ell - 0.5$ m (rounded to a voxel); the channel
(2.5 m wide) runs from the bank outwards in 1 m steps from 2 m past the
lake's reach, up to 14 m further, and the outlet exists only if the
ground there drops below the lip by 0.25 m (`OUTLET_DROP`): the water
then has somewhere to fall.

**Rivers** (`rivers/`, flat channels running from an inland source to
the sea or a lake). A 320 m cell holds a river source with
chance $\rho_r\,320^2/10^6$ (8 per km², `cell_m`, `rivers_per_km2`): the
highest of eight hashed points in the middle 60 % of the cell, on ground
at least 3 m over the sea (`spring_height_cm`). The path descends in
5 m steps (at most 300 in the default pack, `step_cm`, `max_steps`): of
sixteen directions $d$ it takes the lowest score

$$\tfrac12\big(h(p + 5d) + h(p + 25d)\big) + 0.6\,(\nu(q/20) - \tfrac12) + T\,(1 - d\cdot d_{\text{prev}}) - B\,d\cdot\hat\beta$$

($T = 1$, $B = 0.8$; the second height looks five steps ahead so the
path heads for lower land instead of the nearest hollow; never back
onto its own path; $\hat\beta$ the direction of $\mathrm{curl}^2(p/120)$,
the meanders). It may climb out of a hollow up to the incision
$I$ (`max_incision_cm`, 10 m) over the lowest ground it has passed. It
ends at the first step whose ground lies 0.25 m under the sea level (sea
water: the sea, or a riverlands channel below it) or within a lake's
reach (only a lake whose level is at most 1 m over the ground there: a
lake met from above). A path that ends neither way is refused: every
river runs from A to B. It then runs on into what it met (three steps
into the sea; straight to the lake's centre), so the channel opens into
it.

**One level.** The river's water surface is the level $\ell$ of the
body it meets: the sea level floored to a voxel, or the lake's level.
Sampled every metre, the river keeps only the samples downstream of the
last one (walking up from the mouth) whose ground rises more than $I$
over $\ell$: the head, where the channel's rounded end closes it. A lake
river whose ground dips more than 1 m under $\ell$ anywhere would need a
dyke and is refused, as is one with fewer than 24 m on land or near a
sinkhole. With $f = \min(s/L_f, 1)$ at arc length $s$ from the head
($L_f = 400$ m, `flow_length_m`), the channel's width is
$w = w_h + (w_m - w_h) f$ (3 to 11 m), its middle depth
$D = D_h + (D_m - D_h) f$ (0.8 to 2.2 m), and at distance $d$ from the
path ($t = d / (w/2)$) the bed is

$$b = \ell - 2v_0 - (D - 2v_0)(1 - t^2),$$

so the bed meets the edge two voxels under the surface. The **bank**
($w/2 \le d < w/2 + 1$) stands at $\ell + 2v_0$: ground above it is
lowered to it, and under a lake river's level raised to it (a levee); a
sea river needs none (ground under the sea level holds sea water of the
same level). The **valley** beyond it, at distance $e$ past the bank,
lowers the ground to at most

$$h_v(e) = \ell + 2v_0 + k\,e \quad\text{for } e < \min\big((I + 1)/k,\ V_{\max}\big),$$

with the side slope $k = k_0 + (k_1 - k_0) f$ ($k_0 = 0.9$, $k_1 = 0.3$,
`valley_slope_permille`, `valley_slope_mouth_permille`) and
$V_{\max} = 32$ m (`valley_max_cm`).

**Where water meets** (`water.rs`, `column_in`). A column takes the lake
it lies in first; outside a lake's water every river near it is asked.
Of the channels over the column the highest level wins (the lowest bed
on a tie), and it holds its water unless the highest bank over the
column stands higher, or the column lies in the reach of a lake of
another level: then the bank's ground (or the lake's) dams it. A river
of the lake's own level crosses that lake's bank. Outside every channel
and bank the lowest valley wins, never below a voxel over a lake whose
bank stood higher. Every channel column is ringed by its own bank, so
water of one level never touches lower water: rivers are born at rest
(test `rivers_are_flat_and_contained`).

**Pruned scan.** A column needs the sample nearest to it,
and its distance $d$. For a bin $B$ of 10 x 10 columns each segment $s$
(samples $a$ to $b$) gets the bound
$\ell_s = \max(0,\ \mathrm{dist}(B, \mathrm{aabb}(a, b)) - \epsilon)^2$, a lower
bound of $|p - s|^2$ for every column centre $p$ in $B$ ($\epsilon = 0.01 +
10^{-5}\,\max|B|$ m covers the rounding of the computed distance). The
bin's segments are sorted by $(\ell_s, s)$; a column walks them in that
order and stops at the first $s$ with
$\ell_s > d^2_{\text{best}}$: no later segment can be nearer or tie the
nearest. The nearest is
chosen by $(d^2, s)$, so equal distances go to the lowest segment, as in
the unsorted scan, and the result is bit for bit the same.

## 8. Caves

`terrain/field.rs` (`cave`), `caves.rs`. With $(u, v, w) = (x, 1.7y, z)/42$:

$$C(x, y, z) = \min\Big(\frac{a^2 + b^2}{W},\ \ \tau\,\big(1 + 12\,(\chi_0 - c)\big),\ \ \tau\,\big(1 + g_k\,(\chi_k - k)\big)\Big),\quad a, b = n^{3D}_{a,b}(u, v, w),\ c = n^{3D}_c\big(x/70, 2.4y/70, z/70\big)$$

Tunnels are the lines where the zero surfaces of $a$ and $b$ meet
(vertically squashed by 1.7, so they wind more than they climb); caverns
are where $c > \chi_0$ ($\chi_0 = 0.42$). Two slow
modifiers further shape the network (off unless the stage sets them): the tunnels' **width**
$W = W_0 + (W_1 - W_0)\,S(-0.4, 0.4, n^{3D}_W(\mathbf{x}/\lambda_W))$
($W$ 0.5 to 2.6 over $\lambda_W$ = 60 m in the default pack,
`width_permille`, `width_wavelength_cm`: thin spaghetti to wide noodles,
the carved radius growing about as $\sqrt W$), and **cheese** chambers
where $k = n^{3D}_k(x/\lambda_k, s_k y/\lambda_k, z/\lambda_k)$ rises
past $\chi_k$ ($\lambda_k$ = 90 m, $s_k$ = 1.4, $\chi_k$ = 0.38,
$g_k$ = 10): big rooms with pillars where $k$ dips back. The modifiers
are sampled on a coarse lattice of 16 level voxels (global multiples)
and interpolated onto the cave grid (`CaveGrid::build_mods`), so they
cost 2 noise samples per 64 grid points. A voxel at depth $d$ below the
surface, height $y$, is air when $C < \theta$:

$$\theta = \tau\,\kappa\;\mathrm{clamp}\Big(\frac{d - r}{f_r}\Big)\,\mathrm{clamp}\Big(\frac{d_{\max} - d}{5}\Big)\,\mathrm{clamp}\Big(\frac{y - y_f}{10}\Big),\qquad \theta = 0 \text{ above the cap } y_c,$$

with $\tau$ = 0.013 (in the default pack; 0.012 default), the region
weight $\kappa = S(0.1, 0.4, n(x/260, z/260))$, the deepest cave
$d_{\max}$ (`max_depth_cm`, 14 m) and the band floor $y_f = -120$ m.
Per column (`CaveColumn::of`) the **opening** $o \in [0, 1]$ sets the roof
$r = 3\,(1 - o)$ and the fade under it $f_r = 5 + (2.5 - 5)\,o$: with
the entrance weight $e = S(\ell_e, \ell_e + 0.15, n(x/300, z/300))$
($\ell_e = 0.5 - p_e$ for the entrance share $p_e$ = 0.35,
`entrance_permille`), $o = S(l, l + 0.6 - 0.3e, \sigma)$ for the slope
$\sigma$ with $l = 0.7 + (\sigma_e - 0.7)\,e$ ($\sigma_e$ = 0.35,
`entrance_slope_permille`): cliffs open everywhere (from 0.7, fully at
1.3), hillsides from 0.35 in entrance regions. No
column within 2-3 m of the sea level opens ($o$ scaled by
$S(h_s + 2, h_s + 3, h)$). The **cap** $y_c$ is the lowest wet ground of
the column and its eight neighbours less the full roof (3 m), or none:
a cave never opens beside or under standing water, which would drain
into it and wake the water core. A chunk's field is sampled on a
4-voxel grid and trilinearly interpolated (`CaveGrid`); a box whose grid
minimum cannot reach $\tau\kappa_{\max}$, or that lies entirely below
$h_{\min} - d_{\max}$, carves nothing and may take the uniform fast path.

**Entrances at level 1** (`surface_max_lod`, 1 in the default pack): the
levels past `max_lod` (0) up to it carve the same field, but only in open
columns ($r < 1.5$ m) and at most 6 m deep, so an entrance seen past the
level 0 window is still a hole in the hillside. The field there is
interpolated on that level's grid, so its outline matches level 0's to
about a voxel.

**Deep floors** (`terrain/deep_caves.rs`). Each `[[stage.layer]]`
$k$ is the same field $C_k$ with its own wavelengths $\lambda_k$ (tunnels),
$\mu_k$ (caverns), squashes and cavern level, its own seeds (generator
features $40 + 4k \ldots 43 + 4k$) and its own region
$\kappa_k = S(\ell_k, \ell_k + 0.15, n(x/\Lambda_k, z/\Lambda_k))$ with
$\ell_k = 0.35 - 0.7\,p_k$ for a region share $p_k$. Its band is
$[d^k_{\min}, d^k_{\max}]$ below the ground $h$ with a fade $f_k$ at both
ends. The floors fold into one normalised value

$$V(x, y, z) = \min_k \frac{C_k(x, y, z)}{\tau_k\,\kappa_k\,\mathrm{clamp}\big(\frac{d - d^k_{\min}}{f_k}\big)\,\mathrm{clamp}\big(\frac{d^k_{\max} - d}{f_k}\big)\,\mathrm{clamp}\big(\frac{y - y_f}{10}\big)},\quad d = h - y,$$

capped at 8; a voxel is air where the trilinear interpolation of $V$ on
the cave grid is below 1, and lava where it is also below the lava level
$y_\ell$ (-90 m). The grid points take $h$ from the height grid, whose
4-voxel lattice the cave grid shares, so $V$ is a pure function of the
point. The default floors: 28-42 m, 50-66 m and 74-100 m ($\lambda$ 50,
56, 60 m, regions 30 %, 28 %, 30 % of the ground), and the shafts, a
floor from 26 m to 100 m whose tunnel field is stretched 8x upright
($\lambda = 26$ m, squash 0.12, no caverns, 16 % of the ground), so the
floors join through vertical passages. The band floor $y_f$ is -120 m.

A **channel** floor (`channel_width_cm` $2W > 0$, height $2H$)
replaces $C_k/\tau_k$ by
$$\Big(\frac{\lvert n(\mathbf x/\lambda)\rvert\,\lambda/2}{W}\Big)^2 + g(v),\quad v = \frac{d - d_c}{H},\ g(v) = v^4\ (v > 0),\ v^2\ \text{else},$$
divided by $\kappa_k$ and the floor's and the high ground's fades (not
the band's): $\lvert n\rvert\lambda/2$ is the distance from the zero
line (a gradient noise crosses zero at about two a wavelength, measured:
7 m set, 7-10 m across along an axis), the fourth power flattens the
floor, and the centre depth
$d_c = \bar d + s\,\mathrm{clamp}(2.5\,n'(\mathbf x/4\lambda), -1, 1)$
wanders by $s = (d_{\max} - d_{\min})/2 - H$ about the band's middle
$\bar d$. The default: $\lambda$ 180 m, $W$ 3.5 m, $H$ 1.75 m, band
14-21 m (under the deepest river bed: the floors are not capped under
water), regions 25 % (350 m).

**Ores** (`ores.rs`). Ore $o$ (wavelength $\lambda_o$, sheet half-width
$w_o$, patch share $p_o$) is at a voxel of host rock with depth $d$ in
its band when

$$|n^{3D}_o(\mathbf{x}/\lambda_o)| < w_o \ \wedge\ n^{3D}_{o'}(\mathbf{x}/2\lambda_o) > 0.35 - 0.7p_o + 0.05$$

and the voxel is in a cave's **lining**: $V \in [1, 1 + s)$ for the deep
value, or $C/\theta \in [1, 1 + s)$ for the near-surface field, $s$ =
`shell_permille`/1000 (0.5). A box whose grid minimum reaches $1 + s$
(or $\theta_{\max}(1+s)$) is filled even when it carves nothing, so
aligned and unaligned boxes agree. Whole grid cells whose corner range
cannot meet the lining are skipped.

**Grottoes** (`grotto.rs`). Site lines sit at $(c + 0.1 + 0.8u)\,\ell$
in each $\ell$ = 1.6 m cell. Along a line the deep value is evaluated
at every voxel exactly as the cave grid interpolates it (`DeepLine`: the
same lattice points, ground heights and order of operations), over the
box's height plus the features' reach; a floor is a voxel with $V \ge 1$
under one with $V < 1$, a ceiling the reverse. A floor or ceiling rolls
$u$ against the cumulative $\sum_f c_f\,\kappa_f$ over the features
that fit it ($c_f$ the chance, $\kappa_f$ its region weight, its depth
over `depth_min_cm`). Shapes, at radial distance $r$ and distance $t$
from the base ($q = 1 - t/L$): a stalactite $r \le R\,q^{1.5}$, a
stalagmite $r \le R\,q(0.6 + 0.4q)$, a column of gap $g$
$r \le R(0.55 + 0.45(2u-1)^2 + 0.5\max(0, 1 - 6\min(u, 1-u))^2)$ with
$u = t/g$; a shard a hexagonal prism of inradius $0.866\rho$ along its
axis (tilt up to 0.7 rad), its last quarter tapering to a point; a
mushroom a stem of radius $0.22R$ bent by up to $0.3R$ and a half
ellipsoid cap $(R, 0.6R)$. Every shape fills only deep cave air above
the lava. Moss: a floor voxel of host rock where
$0.75\,v(\mathbf{x}/12) + 0.25\,v(8\mathbf{x}/12) > 0.7$ ($v$ value
noise, metres).

**Shafts of the sinkholes** (`collapse.rs`): a share $s$ (25 %) of the
sinkhole sites is a shaft, radius 2.5-5 m and floor 30-52 m below the
rim, with a rubble cone at most $0.8r$ high; the reach of every site
grows to the larger radius.

## 9. Trees and leaves

`terrain/trees/`. **Placement.** Tree cell $c_t$ = 9 m, shrub cell 4.5 m;
cell $(i, k)$ has its candidate at $((i + 0.15 + 0.7u_0)c, (k + 0.15 +
0.7u_1)c)$ and holds a plant if $\sigma \le 0.6$ (0.8 for shrubs), the
ground is soil, and $u_2 < t\,(0.3 + 0.7\,\pi_f)$ with $t$ the biome's
tree chance and $\pi_f$ the forest patch noise. **Species**: the biome
(dithered), then the biome's weights $W_j$ with

$$v = 2.5\,\big(\tfrac12 + \tfrac12 \nu_s\big) + 0.25\,u_3,\qquad U = v - \lfloor v\rfloor,$$

the species whose cumulative weight passes $U\sum W$. $\nu_s$ is the
species noise; taking the fractional part spreads its centred
distribution over the whole list (a plain blend $0.7\nu + 0.3u$ biased
70 % of trees to the middle of the list) while nearby trees keep
nearby $U$, so stands form.

**Fit** (`trees/fit.rs`): $W_j$ is multiplied by
$S(a_j - 10, a_j, y - h_{\text{sea}})\,(1 - S(b_j, b_j + 10, y - h_{\text{sea}}))$
for an altitude band $[a_j, b_j]$ (metres) and by
$1 + 6 g_j S(0.1, 0.3, n_j(\mathbf x/200))$ for groves $g_j$ ($n_j$ a
gradient noise seeded by the species' index), the weights as floats (a
set without bands or groves sums integers). **Clearings**: both tree grids' chance is multiplied by
$1 - S(\ell - 0.025, \ell + 0.025, n_c(\mathbf x/120))$, $\ell$ the
gradient noise's measured upper quantile for the share (table
`QUANTILES`: 0.485 for 6 %, 0.40 for 10 %). A clearing's share
$c = S(\ldots)$ of a column adds $f_c\,c$ to its flowers and scales
its forest floor by $1 - c$. **Slope and moisture bands** multiply
$W_j$ by $I(s, [s_0, s_1])\,I(m, [m_0, m_1])$ with
$I(v, [a, b]) = S(a - 0.05, a, v)\,(1 - S(b, b + 0.05, v))$, $s$ the
ground's rise over run and $m$ the climate's moisture. **Waterside
strip**: a cell whose point lies within $r_w$ of a lake bank or a river
(`Lake::blocks`, `River::blocks` with margin $r_w$) passes with
$u_2 < \max(t', p_w)\,o$ instead of $u_2 < t'\,o$ ($t'$ the chance
above, $o$ the clearings' factor, $p_w$ the strip's floor), and there
$W_j + w_j$ replaces $W_j$ for the species' waterside weight $w_j$.

**Size classes.** With classes, hash $s$ of the tree gives
$u_c = $ `unit(next(s xor SIZE_SALT))` and the class $k$ with
$\sum_{j<k} w_j \le \lfloor u_c \sum w\rfloor <\sum_{j\le k} w_j$, the weights
$w_j$ of the tree's biome and stand (open or closed: the stand amount over
0.5); no weights, no class. The height factor is
$f = f_0 + (f_1 - f_0)\,u_h$ with $u_h = $ `unit(next(next(s xor SIZE_SALT)))`;
height, trunk and crown ranges are scaled by $f$, $f_t$, $f_c$, the limbs
by $f_c$ (at least 1) and the leaves of a cluster by $f_l$ (at least 1).
The skeleton then draws from its own stream. The stage's bounds:
$H_{max} = \max(17.5,\ 1.5 + \max_{sp} H_{sp} f_1)$ and
$R_{reach} = \max(7.5,\ 2.5 + \max_{sp} R_{sp} f_c)$.

**Closed stands.** $\sigma_s = $ `fbm2` (2 octaves) at wavelength 300 m and
$a = \mathrm{smoothstep}(-0.05, 0.05,\ \sigma_s + 0.9\,(m - 0.5))$ with $m$
the biomes' blended `closed_permille`. The tree grid keeps
$u_2 < t_o(1 - a)$, $t_o = t\,(0.3 + 0.7\pi_f)$ when a stand grid exists
(otherwise $t_o + (t_c - t_o)a$); the stand grid (cell $c_s$, candidates at
$(i + 0.25 + 0.5u_0)c_s$) holds a tree where $a > 0.5$ and
$u_2 < t_c$, $t_c = t_s\,(0.75 + 0.25\pi_f)$ with $t_s$ the blended stand
`trees_permille`. The bare floor test of §6 becomes
$\tfrac12 + \tfrac12 p < b\,f + (b_s - b)\,a$ ($b$ the biome's, $b_s$ the
stand's `bare_floor_permille`, $f$ the forest density, $p$ the patch
noise).

**Broadleaf skeleton** (`build.rs`). Height $H$, crown radius $R$, trunk
radius from the species ranges; fork at $(0.24 + 0.1u)H$, crown centre at
$\max(H - R, \text{fork} + 0.6R)$. Limb $i$ of $n$ leaves the trunk at a
golden-angle azimuth $\phi_0 + 2.39996\,i$ and aims at the crown centre
plus $0.45$-$0.65R$ in direction (azimuth, elevation
$-0.15 + 0.9(i + u)/n$), squashed to 0.75 vertically; four branches leave
each limb along its outer 70 %, each of length $(0.28 + 0.14u)R$, turned
$\pm(0.5 + 0.7u)$ rad; twigs (1 voxel) spread along the branch's outer
60 %, and each twig carries a cluster of $n_c$ leaves fanned around its
tip ($\tfrac{2\pi k}{n_c}$ plus a hashed spin).

**Leaf plates** (`leaves.rs`). A leaf is a centre $c$, a unit axis $a$
from the stem, a unit $b$ across, half sizes $(L, W)$ with
$W = L\cdot$aspect (maple 0.95, oak 0.75, lance 0.45). A voxel with centre
$p$ belongs to it when

$$\lvert (p - c)\cdot \hat n\rvert \le \frac{v/2}{\lvert \hat n_k\rvert},\quad \hat n = a \times b,\ k = \arg\max_j \lvert \hat n_j\rvert,\qquad
\Big(\tfrac{(p - c)\cdot a}{L}, \tfrac{(p - c)\cdot b}{W}\Big) \in \text{mask}$$

(the slab is one voxel thick along the normal's dominant axis, so a plate
has no holes from any side; the mask is a 32×32 bitmap per shape).
Coarser levels inflate $L, W$ by $v/4$ (level 1) or $v/2$ (2+) so leaves
stay visible, and drop twigs. A clump (pom-pom) keeps a voxel within
radius $\rho$ with probability $1 - 0.75\,S(0.55, 1, \lvert p - c\rvert/\rho)$
by its hash: dithered edges.

**Leaf colour.** With $n$ materials and variation $\nu$, a leaf with hash
$h$ takes material $j = 1 + \lfloor u(h)/(\nu/n)\rfloor$ when
$u(h) < \nu (n - 1)/n$, else the first: each other variant takes $\nu/n$
of the leaves.

**Flutter** (wind-math §8): the leaf materials alternate the `flutter`
and `flutter_b` classes, so the hash that picks a leaf's colour also
picks its flutter phase.

## 10. Costs

`gen-stats --stages` measures per-stage generation time per chunk (single
thread). The relief is sampled on a coarse grid and shared by a window
column's chunks through the height cache; a tree is grown from its cell's
hash once per worker cache; a leaf costs at most $(2L/v)^2$ mask tests at
level 0, after a per-chunk bounds filter.

The plant grids dominate coarse-level generation cost: a level 7 column
covers about 530 m square, about 34,000 plant cells, of which one in
twenty holds a plant. A cell's chance is bounded without its ground:
with $u$ the cell's hash in $[0, 1)$, $p$ the forest patch, $g$ the open
ground (both one or two noise octaves) and $T$, $S$, $B$ the largest
tree, closed-stand and shrub densities of the biomes (times 1.001 for the
rounding of a blend), a cell is empty when

- tree grid: $u \ge \max(T(0.3 + 0.7p), f)\,g$ ($f$ the waterside floor;
  without a stand grid the closed chance $S(0.75 + 0.25p)$ joins the max);
- stand grid: $u \ge S(0.75 + 0.25p)\,g$, or the stand noise $n$ has
  $n + 0.9(\text{share}_{max} - 0.5) < -10^{-3}$ (the stand weight is then
  under a half);
- shrub grid: $u \ge B(0.4 + 0.6p)$.

Each bound is the full test's expression with every factor at its
maximum, and floating-point products are monotone, so a rejected cell
is one the full test rejects too. A grown plant costs far more than a
cell test and takes memory, which is why a column's cache keeps the
plant cells and their heights, not the plants.

## 11. Constants

| Constant | Value | Why |
|---|---|---|
| Continent, warp | 2.4 km, 520 m × 70 m | a few coasts per map; bent, not blobby |
| Sea floor, lowland, upland | -18, 3.5, 26 m | shallow seas, meadows a few metres over the water |
| Mountains | 380 m ridged, 3 octaves, 185 m × 1.6, 45 % of land | tall ridged ranges with strong vertical relief |
| Crags | 520 m mask, 45 % of mountains, 30 m steps | sheer faces with ledges |
| Valleys | 900 m field, width 0.09, 18 m deep, floor 1.5 m | a valley every kilometre or so, above the sea |
| Canyons | 1.1 km field, regions 1.7 km × 22 %, width 0.04, 35 m deep, floor 3 m | gorges in uplands and mountains |
| Chasms | 700 m field, regions 1.3 km × 20 %, 5 m wide, 40 m deep | vertical cracks to fall into |
| Plateau, terraces | 14 m over the upland; 4.5 m steps | cliffs where the strata show |
| Noise origin, spawn search | (6500, -3500) m; 3 km disc, slope 0.5 | the terrain under the origin; a random start within reach that passes the landing tests |
| Rock bands | 1.1 m, ±1.5 m undulation, cliff slope 1.3, 2.5 m deep | layers readable from 1 km |
| Biome climate | 600, 500 and 450 m, lapse 0.011/m over 30 m, blend 0.12 | biomes of a few hundred metres, snow on the peaks |
| Tree, shrub cell | 9 m, 4.5 m | the densest forest within the brick pool (generation.md §13) |
| Forest bare floor | 0.75 (swamp 0.3) | a dense forest stays inside the brick pool |
| Caves | $\tau$ 0.013 (`threshold_ppm`), $\chi_0$ 0.42 (`cavern_level_permille`), roof 3 m (`roof_cm`), depth 14 m, region 260 m, floor -120 m | tunnels near the surface, no walls under mountains |
| Props | 10 m cell (`cell_cm`), reach 5.2 m, boulders 3 % + 30 % on slopes, moss 15 % + 80 % of the forest | boulders on slopes, moss in woods |
| Lakes | 24/km² in 128 m cells (`lake_cell_m`), r 8-18 m, lowest of 6 points, lobes 0.15, rim margin 0.15 m | a lake in sight from most hills |
| Outlets | 100 %, head 0.5 m, width 2.5 m, run 14 m (`outlet_run_cm`) | every lake that can drain does |
| Rivers | 8/km² in 320 m cells (`cell_m`), 3 → 11 m wide, 0.8 → 2.2 m deep over 400 m (`flow_length_m`), 5 m steps (`step_cm`) × 300 (`max_steps`), incision 10 m, valleys slope 0.9 → 0.3, at most 32 m | flat rivers from an inland head to the sea or a lake, widening downstream |

Every number in this table is a field of its stage in `generator.toml`.

## 12. Tests

| Test | What it pins |
|---|---|
| `math::noise::tests::*` | `values_are_pinned` (bits of every function at fixed points), bounded and zero on the lattice, fractal ranges, curl divergence-free |
| `terrain::relief::tests::the_spawn_is_a_meadow_at_its_height_and_the_relief_varies` | Spawn ground 4.5 ± 1 m, sea floor and mountains within 2 km, the height bound |
| `tests/golden.rs::golden_chunk_hashes` | A fixed set of chunks of the engine test world at seed 1 (surface at four levels, cave, a tree across a chunk border, shore, sinkhole, sea, lake, outlet, river, banded cliff, snow, and the terrain forms) |
| `tests/golden.rs::the_golden_set_covers_what_it_claims` | Each golden chunk holds what its name says (air, trunk, sand, gravel, water, sandstone, snow) |
| `tests/golden.rs::config_hash_is_stable` | The test world's config hash is stable per seed; a parameter change changes it |
| `terrain::trees::tests::bounds_respect_reach_and_height_and_every_species_grows` | Every species grows somewhere; no tree reaches past `TREE_REACH` or `TREE_MAX_HEIGHT` |
| `terrain::trees::fit::tests::*` | The test world's clearings cover 4-9 % of the ground; the oak weighs nothing 80 m over the sea, 1-3.4 times its weight below 70 m and over 2 in a grove; the waterside strip holds over 1.5 times the trees per cell of elsewhere and over 1.5 times the pines' share (its riparian species); the oak's slope band ends at 0.45 and the pine's moisture band at 0.3 |
| `terrain::tests_scar::stumps_stand_in_forests` | The test world's forests hold over 10 stumps, each within its height and radius ranges and the props' reach; without `stump_permille` the props are the same but for them (a crater's snapped stumps stay) |
| `terrain::tests_stands::*` | Species without classes keep their plain ranges; classes spread heights 2.5x and widen the bounds; per-biome class weights; closed stands add trees and a stand field follows its share; a pack without stands keeps its chance; bad classes are refused |
| `pipeline_tests::*`, `terrain::tests::*` | Game stages insert and hash, `generator.toml` kinds, renumbered packs refused, `flat` and `scatter`, seeds; chunk borders agree and fast paths equal full fills |
| `math::profile::tests::*` | Profiles pass through their points, never overshoot, stay flat on flat runs, rise on rising points; TOML round trip, bad points refused |
| `terrain::surface_rules::tests::*` | Inclusive ranges, water asked last; a noise band covers a share and the first rule wins |
| `terrain::tests_scar::*` | Craters are common (three within 3.5 km on seed 1) with a bowl under the ejecta ring, dry; the scar biome and its rules hold in the bowl and on the ring; fallen trunks lie away from the centre; a root plate and the ring's crest agree across chunk borders; a biome's erosion range and the scar biome's takeover |
| `terrain::relief::detail::tests::detail_is_pure_and_follows_the_slope` | No detail when off; on, the same value on every call (the slope memo never changes it), over three times the spread on a 0.8 slope than on level ground, under half on a valley floor |
| `terrain::relief::coast::tests::fjords_drown_valleys_inland`, `terrain::tests_forms::a_fjord_is_drowned_and_holds_no_cave_beside_its_water` | With 30 m fjords seed 1's relief has over 100 points 5 m under the sea with a land share over 0.9 within 4 km (none without), none deeper than 30 m; the test world's fjord nearest the origin lies over 6 m under the sea and no air under the sea level touches its water in the 3 x 3 chunks around it |
| `terrain::relief::tests::sea_cliffs_rise_from_the_water` | With a constant 20 m cliff profile over 70 % of the coasts crossed on 60 rows of seed 1 rise over 8 m within 3 m (within 40 m of the waterline), under 10 % without; the height bound grows by the cliff |
| `terrain::tests_tepui::*` | Tepuis stand in their host biome, clear of craters, with a flat top at their height over the level, a drop of over 10 m within a metre and the top biome on top; a wall agrees across chunk borders on all three axes |
| `terrain::tests_forms::coastal_columns_stand_on_the_coast` | The test world's `basalt_coast` columns over 1 m tall within 2.4 km (over 20 samples) stand on relief 8 m under to 14 m over the sea with a land share of 0.6-0.999, and a chunk of them agrees across its borders |
| `terrain::tests_forms::glaciers_fill_their_hollows_with_ice`, `terrain::water::tests::frozen_lakes_wear_ice_at_every_level` | Where the test world's glacier fill is full and no crevasse cuts, ground over 2 m under the smoothed level plus 6 m stands exactly there (over 20 samples within 2.4 km); with every biome freezing its lakes under 50 cm, the lake nearest the origin has ice within $\max(0.5, v)$ under its level at levels 0-3 and water only under that |
| `terrain::tests_forms::*`, `surface_rules::tests::cracks_are_thin_lines_between_polygons` | A salt flat well inside on level land stays within 1.5 m over 20 x 20 m and its crust carries crack lines; the nearest karst tower is 31-70 m tall, falls over 4 m within a metre on its flank, ends within 32 m and agrees across chunk borders; the test world's glacier columns over 5 m down a crevasse lie mostly within 6 m of a 5 m wall; its basalt columns over 1 m tall are mostly flat over 20 cm, of over 10 heights, and agree across chunk borders; cracks cover 8-30 % of the ground for 4 m cells and 30 cm width |

## 13. Structures

Code: `terrain/structures/` (generation.md §16). Lengths in metres.

**Placement.** Set $k$ with spacing $S$, separation $d$ and salt $\sigma_k$
has one candidate per cell $(c_x, c_z)$: with $h = $ `hash2`$(seed \oplus
\sigma_0 \oplus \sigma_k, c_x, c_z)$ and $f = (S - d)/S$, the start is
$((c_x + f u_1) S, (c_z + f u_2) S)$ for $u_1, u_2$ the next two hashes,
so two starts of a set are at least $d$ apart. It is kept if $u(h_3) <$
`chance`. A chunk box $[l, h]$ asks the cells $\lfloor (l - R)/S \rfloor
\ldots \lfloor (h + R)/S \rfloor$, $R$ = `max_extent_m` + fade + 4 m (+ the
trees' reach, for the trees and props that avoid structures): every part
of a structure lies within `max_extent_m` of its start (larger
structures are refused when built), so no chunk misses one.

**Frames.** A primitive's local box $[a, b]$ is placed by a quarter turn
$R_r$ ($r \in 0..3$, $R_1: (x, z) \mapsto (-z, x)$) and a translation;
pieces and the structure compose them, so world bounds are exact boxes
and a point is tested as $R_r^{-1}(p - t) \in$ shape. Shapes (in the local
box, $c$ its centre, $w$ its size):
- arcade: inside the box except openings $|u| < W/2$, $y \in [y_s,
  y_c + \rho\sqrt{1 - (2u/W)^2})$ with $u = ((x - a_x) \bmod P) - P/2$;
- cylinder: $|xz - c_{xz}| \in [r_i, w_x/2)$; vault: $\sqrt{(z - c_z)^2 + (y -
  a_y)^2} \in [r_i, w_z/2)$, $y \ge a_y$; gable: $|z - c_z| < \frac{w_z}{2}(1
  - t)$, $t = (y - a_y)/w_y$, minus the inside of a shell; stairs: $y < a_y
  + (k + 1) w_y / n$, $k = \lfloor n (x - a_x)/w_x \rfloor$; mound:
  $\|((x - c_x)/r_x, (y - a_y)/w_y, (z - c_z)/r_z)\|^2 < 0.55 + 0.6\,u$,
  $u$ a hash of the 50 cm lump holding the point; leaning stone: $|u| <
  h_x$, $|v| < h_z$ with $(u, v)$ the offset from $c$ turned by the stone's
  angle and $u$ shifted by $-\lambda (y - a_y)$.

**Fitting.** A footprint's ground is sampled every 3 m (and its corners)
through the surface every earlier stage makes (relief, sinkholes, lake
beds, river channels and valleys: `site::Probe`), and the ring out to
$\max($`water_clear_m`, fade$)$ for water. Refused if any sample is wet,
if $\max - \min >$ `max_relief_cm` or $\min <$ sea + `ground_min_cm`
(surface footprints). The floor $F$ is the samples' mean, min or max, a
fixed height, or $\min - D$ (underground), rounded to $1/16$ m. The
column edit at distance $\delta$ from the rectangle is $g' = g + (G - g)
w$, $w = 1$ inside and $S(1, 0, \delta/\phi)$ over the fade $\phi$, with
$G = F$ (foundation), $\min(g, F)$ (cut) or $\max(g, F)$ (bury); of
several footprints the heaviest $w$ wins (the first on a tie).
A buried part skips a voxel that was air below the (edited) ground before
any structure drew in the box (a per-box bit set of that air): natural
caves stay open through it, its own carved rooms do not count. A buried
wall makes no rubble mound.

**Decay.** With $u_i$ the structure's hashes: age $a =
\mathrm{clamp}((a_0 + (a_1 - a_0) u_1)\, D(x_s, z_s))$, $D$ the decay
field: $D = b (1 + k\,\sigma(x, z))$, $b$ = `decay_permille`/1000, $k$ =
`scar_decay_permille`/1000, $\sigma$ the Scar's influence (1 at a crater's
centre, 0 beyond its reach); inside a crater's reach the lean is the
blast's outward direction turned by $(u_2 - 0.5)\,0.7$ rad, elsewhere at
angle $2\pi u_2$; member $m$'s age $a_m =
\mathrm{clamp}(a\,\alpha_m)$. Per column, $n = \mathrm{clamp}(0.5 + 0.55
g(x/4.5, z/4.5) + 0.5 (v(x/1.3, z/1.3) - 0.5))$ ($g$ gradient, $v$ value
noise) and the skyline share
$$s = \min(\mathrm{clamp}(1.15 - a_m (0.55 + 0.9 n)),\ c),$$
$c$ the fracture cap: for each plane (normal $\hat n$, point $q$; up to
two, the $k$-th with chance $a - 0.35 - 0.3k$, turned up to ±1 rad from
the lean), past $(p - q)\cdot\hat n + j > 0$ ($j$ a 2.5 m gradient noise ×
1.4 plus a 0.7 m value noise × 0.5 along the plane) $c = \ell (0.6 + 0.8
v)$, $\ell \in [0.05, 0.3]$. A wall voxel is kept below
$$T = \left\lfloor \frac{h_0 + (h_1 - h_0) s + [s < 1]\,1.1 a_m (u_c - 0.5)}{0.25} \right\rfloor 0.25,$$
$u_c$ a hash of the 25 cm column: courses with a jagged top. A roof voxel
is kept where $s \ge 0.97$; a floor voxel unless $v(x/1.7, z/1.7) < 0.7
a_m - 0.22$; a thin voxel unless the hash of its 25 cm block is under
$1.15 a_m$. An edge voxel (the middle of its distances to the box's x
faces, z faces and $T$ is $e$) chips if $e < 0.4 a_m u$ ($u$ per 25 cm
lump). Role chain $c_0 \ldots c_{n-1}$: step $\lfloor n\,
\mathrm{clamp}(a_m(0.15 + 0.85 v_p + 0.45 u_b), 0, 0.999)\rfloor$, $v_p$ a value
noise of 3 m patches (sheared with height: stains), $u_b$ per 50 cm block
(a level 0 brick: thick walls stay uniform inside). Moss on the top
voxel where $v(x/1.6, z/1.6) <$ `moss` $(0.35 + 0.65 a_m)$; a vine strand
per 25 cm of face with chance `vines` $\cdot a_m$, hanging $0.25 + 0.6 u$ of
the member's height.

**Rubble.** For each wall box of length $L$, thickness $t$ and member
height $H$: $V = \frac12 L t H \,\mathrm{clamp}(a_m - 0.15, 0, 0.9)$ in
$n = \lceil L/10 \rceil \le 3$ half ellipsoids of radii $(r, 0.28 r, 0.8 r)$ (lumps of 50 cm),
$r = (0.6 + 0.7u) r_0$, $0.19 \pi r_0^3 = V/n$, $r_0 \in [0.6, 3.5]$, against the
wall's foot (centre $t/2 + 0.15 r$ out), three in four on the lean side. A
lump is the `rubble` role's with chance 0.3, else the wall's chain at
step $\lfloor k^2 n \rfloor$ ($k$ uniform: mostly the wall's own stone).

**Tests** (`terrain/structures/tests.rs` and the modules'):
`a_structure_is_a_pure_function_of_its_cell`,
`unaligned_boxes_agree_over_a_structure`,
`coarse_levels_show_the_same_ruin` (level 2 and level 0 agree at 80 %+
of level 2's voxel centres inside the parts),
`trees_and_water_keep_out_of_structures` (no water under a footprint,
the ground is the floor), `sets_refuse_unknown_layouts_and_missing_roles`,
`buried_rooms_keep_what_stands_in_them` (a buried data hall's platform
is drawn inside its carved room, the room over it open),
`a_data_layout_joins_its_pieces` (extending.md's jigsaw example parses
and builds, buried at its depth), `ruins_decay_harder_near_a_crater`
(the field near a crater's centre is over 1.5 with an outward blast, 1
far from all),
`quarter_turns_compose_and_invert`, `arcade_openings_repeat_along_the_wall`,
`a_joined_piece_faces_back_into_its_socket`,
`skyline_falls_with_age_and_cuts_cap_it`,
`decay_is_a_pure_function_of_its_inputs`.
