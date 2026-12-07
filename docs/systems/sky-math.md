# Sky: the maths of the voxel clouds

Companion to [sky.md](sky.md). Code: `lithium_core::clouds`,
`lithium_render::passes::clouds` (`uniform.rs`, `view.rs`), and in
`crates/lithium-render/shaders/`: `cloud_field.wgsl`, `cloud_window.wgsl`,
`clouds.wgsl`, `cloud_view.wgsl`, `sky.wgsl` (`cloud_shade`,
`cloud_scatter`, `cloud_flat`, `cloud_shadow`).

## Contents

1. [Notation](#1-notation)
2. [The cloud field](#2-the-cloud-field)
3. [The window and the walk](#3-the-window-and-the-walk)
4. [The shadow map](#4-the-shadow-map)
5. [Lighting a cell](#5-lighting-a-cell)
6. [Compositing and the eighth-rate view](#6-compositing-and-the-eighth-rate-view)
7. [Constants](#7-constants)

## 1. Notation

| Symbol | Meaning | Default |
|---|---|---|
| $s$ | cell edge (`cell_m`) | 2 m |
| $y_b$ | layer base (`altitude_m`) | 120 m |
| $H$ | tallest column, cells (`height_cells`, at most 128) | 128 |
| $C$ | coverage $\lfloor 255\,c + 0.5\rfloor$ | 115 ($c$ = 0.45) |
| $P_0, P_1$ | 2D lattice periods, columns (`scale_cells`) | 128, 24 |
| $E$ | erosion $\lfloor 255\,e + 0.5\rfloor$ | 153 ($e$ = 0.6) |
| $Q_0, Q_1$ | 3D lattice periods, cells (`erosion_cells`) | 8, 2 |
| $\Lambda$ | most cells a base is lifted (`base_lift_cells`) | 8 |
| $\sigma$ | extinction per metre in a cell (`density`) | 2 (0.08 with `--cloud-density 0.08`) |
| $\sigma_\ell$ | extinction per metre the key light sees (`light_density`) | 0.1 |
| $\kappa$ | ground shadow optical depth per metre (`shadow`) | 0.06 |
| $G$ | gain on the sky as seen (`LookUniform.sky_view`): the look's `[haze] sky_view`, faded to 1 as the sun nears the horizon | 1 |
| $W$ | window edge, columns | 1024 |
| $B$ | block edge, columns; superblock $8B$ | 8 |
| $T$ | ticks per second | 20 |

## 2. The cloud field

**Lattices.** One lowbias32 round $\mu$ of the seed and the lattice
coordinates, the top byte:

$$
L(\text{seed}, i, k) = \mu\big(\text{seed} \oplus 2654435761\,i \oplus 2246822519\,k\big) \gg 24,\qquad
L_3(\text{seed}, i, j, k) = \mu\big(\text{seed} \oplus 2654435761\,i \oplus 3266489917\,j \oplus 2246822519\,k\big) \gg 24 .
$$

**2D octave** of period $P$ at column $c$: $i = \lfloor c_x / P\rfloor$,
$f_x = c_x - P i$, the smoothstep weight in 1/256
$w(f) = \lfloor t^2 (768 - 2t) / 65536\rfloor$ with $t = \lfloor 256 f / P\rfloor$,

$$
a = L_{i,k}(256 - w_x) + L_{i+1,k}\,w_x,\quad b = L_{i,k+1}(256 - w_x) + L_{i+1,k+1}\,w_x,\quad
O_P(c) = \Big\lfloor \frac{a (256 - w_z) + b\, w_z}{65536} \Big\rfloor
$$

(flat at the lattice points: rounded domes, not the pointed peaks of
bilinear noise).

**Base density and reach.**

$$
N(c) = \Big\lfloor \frac{2\,O_{P_0}(c) + O_{P_1}(c)}{3} \Big\rfloor,\qquad
d(c) = \operatorname{clamp}\big(2\,(N + C - 255),\ 0,\ 255\big),\qquad
r(c) = \Big\lceil \frac{H\,(96 + \lfloor 159\, O'_{P_0}(c) / 255\rfloor)}{255} \Big\rceil
$$

with $O'$ a third, salted octave (each cloud reaches three-eighths to
all of $H$).

**3D octave** of period $Q$ along column $c$ at cell $k$, trilinear with
one floor at the end: with the bilinear sums $S_j = \sum L_3(\cdot, j,
\cdot)$ weighted $(Q - f_x)$, $f_x$, $(Q - f_z)$, $f_z$ and $j = \lfloor k /
Q\rfloor$, $f_y = k - Qj$,

$$
O^3_Q(c, k) = \Big\lfloor \frac{S_j (Q - f_y) + S_{j+1} f_y}{Q^3} \Big\rfloor,\qquad
e(c, k) = \Big\lfloor \frac{3\,O^3_{Q_0} + O^3_{Q_1}}{4} \Big\rfloor .
$$

**Column.** The dome leaves, at cell $k$ (integer division towards 0),

$$
q(k) = \Big\lfloor \frac{d \cdot 4r^2 - 255 (2k + 1)^2}{4r^2} \Big\rfloor
$$

and the cell holds cloud when

$$
255^2\, q(k) > E\,\big(e(c,k) - 64\big)\, d .
$$

Where $q$ is small against $d$ (the dome's top, a cloud's short edge
columns) the noise eats cells; where $e < 64$ it adds them a little past
the dome ($q < 0$).

**Base lift.** With a fourth salted 2D octave on the fine
period, $n_b(c) = O_{P_1}(c)$ (salt `0x3B9F47D1`), the lowest

$$
\lambda(c) = \Big\lfloor \frac{\Lambda\,\big(2\,(255 - d) + n_b\big)}{765} \Big\rfloor
$$

cells of the column are cleared: the cell condition above also needs
$k \ge \lambda$. A dense core ($d = 255$) is lifted by at most
$\Lambda/3$ cells, a thin edge column ($d \to 0$) by up to $\Lambda$, and
the noise varies it between neighbours, so the underside is a lumpy lens
rather than one flat plate. $\Lambda = 0$ gives flat bases
(`CloudField::lift_cells`, WGSL `cloud_base_lift`; test
`lifted_bases_rise_most_at_thin_edges`, and `gpu_clouds` compares the
lifted columns bit for bit). The walk up a column stops once $q \le -d$ (no lump
reaches further). Every product fits in 32 bits (the WGSL twin is the
same integers; the GPU test checks all 128 bits).

**Drift.** The quantised prevailing wind (sector $k$, speed $q$ in ¼ m/s,
the Q16 direction, wind-math §5) and the factor $\phi$ in ‰ give, per
tick, in micrometres

$$
\delta_x = \Big\lfloor \frac{250000\, q\, \phi\, \cos_{16} k}{1000 \cdot 65536 \cdot T} \Big\rfloor,
\qquad \delta_z \text{ likewise},\qquad \boldsymbol\Delta(t) = t\,\boldsymbol\delta .
$$

The cloud column over world column $w$ at tick $t$ is
$w - \lfloor \boldsymbol\Delta(t) / (10^6 s)\rfloor$. The renderer draws
cloud column $c$ at world $x \in [(c + \Delta(\tau)/10^6 s)\,s,\ \dots + s)$
with the presentation time $\tau$ in ticks, equal to the integer drift
at whole ticks.

## 3. The window and the walk

**Window.** Its origin is the camera's cloud-space column less $W/2$,
floored to a multiple of $B$; column $c$ is stored at
$(c_x \bmod W) + (c_z \bmod W)\,W$. A move from origin $o'$ to $o$
evaluates the columns $[o_x + W - \Delta_x, o_x + W)$ (or
$[o_x, o'_x)$ westward) over every row and the rows likewise over every
column; a jump of $W$ or more evaluates all. The block tops
$\tau_1(b) = \max_{c \in b} \operatorname{top}(c)$ and superblock tops
$\tau_2$ (window-relative) are recomputed on every refresh.

**Levels.** Level $k < K$ is a window of the same $W$
columns of cells $s_k = 2^k s$: its column $c$ covers the field's
columns $[2^k c, 2^k (c + 1))$ on each axis, its origin is the camera's
level-$k$ column less $W/2$ floored to a multiple of $B$, and it ends at
$R_k = (W/2 - B)\,s_k$. Its cell $j$ is set when

$$
\sum_{i=1}^{4} \big|\{\,m \in [2^k j, 2^k (j + 1)) : \text{cell } m \text{ of column } q_i\,\}\big| \ \ge\ 2 \cdot 2^k,
$$

the field's columns $q_i$ at the quarters of the square,
$2^k c + (a, b)$ with $a, b \in \{2^k/4, 3 \cdot 2^k/4\}$ (the four
columns of the square at $k = 1$, $a, b \in \{0, 1\}$): at least half
of the sampled cells under it, so a coarse cloud keeps about the fine
one's volume. $K$ is the fewest levels with $0.7 R_{K-1} \ge \sqrt 2\,r$,
$r$ the world's coarsest window's half width (its corners at $\sqrt 2
r$), at most 6: 1 up to four world levels ($r = 496$ m, $0.7 R_0 = 706$
m), then 2, 3, 4 and 5 for five to eight ($r = 7{,}936$ m, $0.7 R_4 =
11{,}290$ m). The view walks level $k$ for the horizontal distances
$[R_{k-1}, R_k)$ ($R_{-1} = 0$), each with its own caps; the shadow map
and the flat lookup read the finest level whose $R_k$ exceeds the
point's horizontal distance from the camera.

**Skipping.** From ray parameter $t$, the square (superblock, then
block) holding $o + d t$ is skipped, to its far wall plus 1 mm, when its
top is below the ray's lowest level in it,
$\min(y(t), y(t_{exit})) - y_b \ge s\,\tau$; otherwise a superblock
descends to its block, and a block is walked. The square is
$\lfloor (o + d t - \text{corner}) / (s\,\text{size}) \rfloor$ and its far
walls are at $t_w = (\text{wall} - o)/d$ per axis. **Grazing wall guard:**
for a ray almost parallel to a wall, $o + d\,(t_w + 10^{-3})$ can round
back inside the square just left, so $t_w \le t$; the walk would then
find the same square again until its 96 steps ran out and drop every
cloud behind it. An axis with $t_w \le t$ moves the square one step along
$\operatorname{sign}(d)$ and its wall to $t_w + s\,\text{size}/|d|$
before $t_{exit} = \min(t_{w,x}, t_{w,z}, t_{\max})$ is taken. A block is walked: a 2D DDA over its
columns; a column whose mask has no bit in
$[\lfloor\min(v_a, v_b)\rfloor, \lfloor\max(v_a, v_b)\rfloor]$ ($v$ the ray's
height in cells at the column's entry and exit) is passed; otherwise
the ray steps through the column's cells, each spanning
$[t, \min(t_{\text{cell edge}}, t_{\text{column exit}})]$.

**Segments.** A run of cloud cells $[t_a, t_b]$ with the fade $\phi = 1 -
\operatorname{S}(0.7R, R, \rho)$ at its middle ($R = R_{K-1}$, the
coarsest level's edge) adds

$$
L \mathrel{+}= T\,(1 - e^{-\sigma\phi(t_b-t_a)})\,L_{\text{entry}},\qquad T \mathrel{*}= e^{-\sigma\phi(t_b-t_a)},
$$

$L_{\text{entry}}$ the light of §5 at the run's first point. A run that
starts a gap $g = t_a - t_{\text{prev end}} \ge 0$ after the last one
blends its own entry light with the last run's,

$$
L_{\text{entry}} \leftarrow (1 - k)\,L_{\text{shade}}(t_a) + k\,L_{\text{prev}},\qquad k = e^{-g/s},
$$

so a run that starts where the last one ended ($g = 0$: no face between
cells) keeps its light, and one is shaded afresh only when $k < 0.99$.
The blend matters at a grazed cell corner, a block wall (the walk
restarts 1 mm past it) or a step of the base, where a hair of air would
otherwise give the whole run behind it the new face's light and, through
translucent cloud, outline every such edge as a fine lattice.
This Beer-Lambert sum is what makes the clouds translucent
with `--cloud-density 0.08` ($\sigma = 0.08$): a 2 m cell transmits $e^{-0.16} = 85\%$,
and the $T < 0.01$ stop comes after $\ln 100 / \sigma = 58$ m of cloud
(2.3 m at $\sigma = 2$). The view pass walks one pixel in eight a frame
(§6), so the translucency costs the longer walks through cloud, not more
pixels.
The face: a later start in the column means its bottom or top; a start
at the column's entry its side ($-\text{step}$ of the axis crossed); at
the walk's start the slab, or the inside when $t = 0$. The walk ends at
$T < 0.01$, after 32 walked blocks or 192 cells of a level.

## 4. The shadow map

Texel $c$ (toroidal) is the base-plane point at the column's centre;
the walk along the key light $\ell$ ($\ell_y > 0.01$) for
$(H s)/\ell_y$ metres, skipping blocks as above, counts in each column
the set cells $n$ of the ray's cell range $[k_0, k_1]$ as
$(t_e - t_s)\,n/(k_1 - k_0 + 1)$ metres, so $D$ metres in all, and

$$
T_{\text{shadow}} = e^{-\kappa D},\qquad
\text{cloud\_shadow}(p) = \operatorname{mix}\big(1,\ T_{\text{shadow}}(q),\ \operatorname{S}(0.03, 0.12, \ell_y)\big),\quad
q = p_{xz} + \ell_{xz}\,\frac{y_b - p_y}{\ell_y},
$$

bilinear between column centres from four loads, 1 outside the window.
New columns get their texels with the strips; when $\ell$ turns by
more than 0.05° (or the settings change) the map is refilled in eight
bands of 128 rows, one a frame. Each level has its own map (rows
$[kW, (k + 1)W)$ of one texture), refilled after a turn of $2^k \cdot
0.05°$, which moves its shadows by the same share of its cell.

## 5. Lighting a cell

**Light depth.** From the entry point $p$, seven samples at the middles
of segments $0.5s, s, 2s, \dots, 32s$ along $\ell$ (127 m at 2 m cells):
$D_\ell = \sum \text{seg}_i\,[\text{cell at sample } i]$, $\tau =
\sigma_\ell D_\ell$ (the light scattered forward through a cloud
crosses it far more easily than the view ray, which `density` makes
opaque in a few metres).

**Scattering** at $\cos\theta = v\cdot\ell$ ($v$ the view ray), with the
Henyey-Greenstein phase $p_g$:

$$
S(\tau, \theta) = \min\Big(10 \sum_{o=0}^{2} 0.6^o\,\big(0.4\,p_{0.8\cdot 2^{-o}}(\cos\theta) + 0.6\,\tfrac{1}{4\pi}\big)\,e^{-0.2^o \tau},\ 4\Big)
$$

(a sunlit face seen with the sun behind the viewer gets about 1; thin
edges against the sun up to 4).

**Sky light**, with the ambient cube $A$, the face normal $n$ (0 inside),
the height share $h = (y - y_b)/(H s)$ and the look's sky gain $G$
([lighting-math.md, tone mapping and look grading](lighting-math.md#tone-mapping-exposure-and-look-grading)):

$$
L_{\text{entry}} = a\Big(E_\ell\, S(\tau, \theta) + \alpha\,\operatorname{mix}\big(A_{-y},\ G A_{+y},\ w_{\uparrow}\big)\operatorname{mix}(0.35, 1, \sqrt h)\Big),
\qquad w_{\uparrow} = \begin{cases}\tfrac{1 + n_y}{2} & \text{on a face}\\ 0.85 & \text{inside } (n = 0)\end{cases}
$$

$a$ = `albedo` (1), $\alpha$ = `ambient` (1.5), $E_\ell$ the key light (zero below
$\ell_y = -0.1$). The light the walk uses is
$\operatorname{mix}(L_{\text{entry}}, Y(L_{\text{entry}})\,\mathbf 1, \omega)$, $Y$ the
luminance and $\omega$ = `white` (0.6: white clouds under a warm
sun; `cloud_white`), and the flat lookup below likewise. The sky gain $G$
ensures the sky above lights the cloud as it is seen (with $G = 1$
against a brightened sky, shaded sides read beige), and the inside
weight `CLOUD_INSIDE_UP` 0.85 prevents ground light from turning
in-cloud fog brown.

**Flat lookup** (`cloud_flat`, bounce and reflection rays from below):
the column at $q = o_{xz} + d_{xz}(y_b - o_y)/d_y$ with $n$ cells,
opacity $\phi\,(1 - e^{-\sigma n s / d_y})$, light $a\,(E_\ell
S(\sigma_\ell n s/\max(\ell_y, 0.1), \theta) + \alpha A_{-y})$ (a base:
no $G$).

## 6. Compositing and the eighth-rate view

With $\alpha_c = 1 - T$, the first cloud's distance $t_f$, the aerial
perspective $(\text{ap}_{rgb}, \text{ap}_a)$ and the froxel fog
$(f_{rgb}, f_a)$ at $t_f$:

$$
L' = \big(L\,(1 - \text{ap}_a) + \alpha_c\,\text{ap}_{rgb}\big) f_a + \alpha_c f_{rgb},\qquad
\text{pixel} = \text{scene}\cdot T + L' .
$$

**Eighth rate.** Frame $n$ walks pixel $4i + o_x, 2j + o_y$ of tile
$(i, j)$ with $o$ the $(n \bmod 8)$-th of $(0,0), (2,1), (1,0), (3,1),
(2,0), (0,1), (3,0), (1,1)$. Another pixel $p$ of the tile, with the
tile's walked distance $t_w$ ($R/|d_{xz}|$ when it saw no cloud), looks
up last frame's resolved clouds at

$$
q = \Big\lfloor \big(\operatorname{uv}(V'(\,d\,t_w + o - o'\,)) + j - j'\big)\,\text{res} \Big\rfloor,
$$

$V'$ last frame's view-projection, $o'$ its camera, $j, j'$ the two
frames' TAA jitters; it is taken when the distance last frame's walk
found in $q$'s tile reprojects to within a pixel of $q$, else the tile's
walked value is used (and always after a history reset).

**Depth test** (only while the camera moved). Each resolved pixel
stores $(t_f, t_c)$: its first cloud's distance ($-1$: none) and its
clip distance $t_c = \min(\text{depth}, R/|d_{xz}|)$. With this pixel's
$t_c$ and the slack $\epsilon = \max(s, 0.03\,t_c)$, the history at $q$
with $(t_f', t_c')$ is taken only if

$$
\neg\big(t_f' \ge 0 \wedge t_f' > t_c + \epsilon\big) \;\wedge\; t_c' \ge t_c - \epsilon,
$$

(its cloud is not behind this surface, and it was not cut off by a
nearer one) and its age $a' < 7$ (below). A still camera skips
the test: the TAA jitter alone moves silhouettes by a pixel, and the
still frames stay byte-identical.

**Fallback** (moving camera without a history that fits). A
walked pixel $w$ with first cloud $t_w$ and clip $t_c^w = \min(\text{depth}(w),
R/|d_{xz}|)$ ($d$ this pixel's ray: a few pixels away the far edge
differs far less than $\epsilon$) fits this pixel by the same test with
$(t_f', t_c') = (t_w, t_c^w)$. The tile's own walked value is taken when
it fits; else, of the eight neighbouring tiles' walked pixels that fit,
the nearest to $p$ (squared pixel distance, the first found on ties);
else no cloud when the tile's $t_w \ge 0$ lies behind this surface
($t_w > t_c + \epsilon$); else the resolve walks $p$ itself. The pixel
stores $(t_w, t_c)$ of the value it took and age 0.

**Age.** Each pixel is walked once in eight frames, so a still
camera's stored ages run 0 to 7. A history fetched at
$q = p + \Delta$ with $\Delta_y$ odd comes from the other row of its tile,
and the walked row $o_y$ alternates every frame: a chain $p - k\Delta$
then meets a walked pixel only if $(p_y - n)$ has the right parity, and
the other half of the rows never refresh while $\Delta_y$ stays odd (a
turn at pitch $\theta$ moves a pixel $x$ from the centre by about
$x \sin\theta\,\delta\psi$ rows for a yaw step $\delta\psi$ in radians). The age
$a = \min(a' + 1, 7)$ of a history (0 when walked or from the fallback)
is kept in the low three mantissa bits of $t_c$'s f16 (a relative error
under $2^{-7}$, inside $\epsilon$), and a moving camera drops a history
with $a' \ge 7$.

## 7. Constants

| Constant | Value | Where |
|---|---|---|
| `WINDOW_CELLS` $W$ | 1024 | `passes/clouds.rs`, `CloudFrame.window` |
| `BLOCK_CELLS` $B$, `SUPER_BLOCKS` | 8, 8 | `passes/clouds.rs`, `CLOUD_SUPER` |
| `MAX_HEIGHT_CELLS` | 128 | `lithium_core::clouds`, `CLOUD_MAX_HEIGHT` |
| `BULGE` | 64 | `lithium_core::clouds`, `CLOUD_BULGE` |
| height scale floor | 96/255 | `HEIGHT_SCALE_MIN` |
| walk caps (view) | 32 blocks, 192 cells | `cloud_view.wgsl` |
| walk cap (shadow) | 48 blocks | `clouds.wgsl` |
| opaque stop | $T < 0.01$ | `cloud_view.wgsl` |
| run light kept across a gap $g$ | $k = e^{-g/s}$, shaded below $k = 0.99$ (`CLOUD_RUN_KEEP`) | `cloud_view.wgsl` |
| fade | last 30 % of the coarsest level's radius | `CloudFrame.fade_m` |
| cloud levels | at most 6 (`MAX_CLOUD_LEVELS`), $0.7 R_{K-1} \ge \sqrt 2\,r$ | `passes/clouds/uniform.rs` `cloud_levels_for`, `CLOUD_LEVELS` |
| `CLOUD_INSIDE_UP` | 0.85 | `sky.wgsl` |
| `density`, `albedo`, `ambient`, `white` | 2, 1, 1.5, 0.6 (`--cloud-density 0.08` for translucent clouds) | `sky.toml [clouds]`, `CloudFrame` |
| base lift $\Lambda$ | `base_lift_cells`, at most 128 | `CloudFrame.base_lift` |
| walk tile | 4 x 2 pixels | `view.rs` `TILE`, `CLOUD_TILE` |
| history age cap (moving camera) | 7, three bits of $t_c$ | `cloud_view.wgsl` `CLOUD_AGE_MAX` |
| shadow refresh | $2^k \cdot 0.05°$ of key light at level $k$ | `passes/clouds.rs` |
| salts | `0x2F6B1C4D`, `0x7A319E05`, `0x5C1E83A7`, `0x13D76B29`, `0x6E45F08B`, `0x3B9F47D1` (base lift) | `lithium_core::clouds`, `cloud_field.wgsl` |
