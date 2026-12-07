# Wind: maths

The formulas behind [wind.md](wind.md): the field, its noise, emitters,
the rounded wind fire reads, the shading term, the foliage sway (its
integer displacement, the ground and the rewrite that draws it), drag
and the costs.

Constants marked **[design]** were chosen by eye rather than derived.

## Contents

1. [Notation](#1-notation)
2. [The wind field](#2-the-wind-field)
    - [2a. The slow cycle](#2a-the-slow-cycle)
3. [Noise: two twins of one lattice](#3-noise-two-twins-of-one-lattice)
4. [Emitters](#4-emitters)
5. [The rounded wind of the simulation](#5-the-rounded-wind-of-the-simulation)
6. [Precision: lattice cell and fraction](#6-precision-lattice-cell-and-fraction)
7. [Gust shading](#7-gust-shading)
8. [The foliage sway](#8-the-foliage-sway)
9. [The ground of a brick column](#9-the-ground-of-a-brick-column)
10. [Drawing the sway: the rewrite](#10-drawing-the-sway-the-rewrite)
11. [Object drag](#11-object-drag)
12. [Costs](#12-costs)
13. [Constants](#13-constants)

## 1. Notation

| Symbol | Meaning | Default |
|---|---|---|
| $\mathbf x$ | world position, metres | |
| $t$ | presentation time, s: the world clock plus the frame's fraction of a step | |
| $\hat{\mathbf d}$ | unit prevailing direction in the xz plane | the grass comb at the origin |
| $s_0$ | base speed | 3 m/s |
| $s_g$, $\lambda_g$, $v_g$ | gust amplitude, size, travel speed | 3 m/s, 20 m, 3 m/s |
| $s_t$, $\lambda_t$, $v_t$ | turbulence amplitude, size, travel speed | 0.8 m/s, 2 m, $1.3\,v_g$ |
| $N(\cdot)$ | value noise in $[-1, 1)$ | |
| $\mathbf c_k, r_k, a_k(t), \mathbf u_k$ | emitter centre, radius, envelope, direction field | |
| $\mathbf u_c(\mathbf p)$ | sway displacement of class $c$ at voxel $\mathbf p$, whole voxels | |
| $\mathbf A_c$ | class amplitude of a brick column, Q4 voxels | |
| $g$, $h$ | brick column ground, height above it, voxels | |

## 2. The wind field

$$\mathbf w(\mathbf x, t) =
\underbrace{\hat{\mathbf d}\Big(s_0 + s_g\,N_g(\mathbf p_g)\Big)}_{\text{prevailing and gusts}}
+ \underbrace{s_t\,\big(N_{t1}, N_{t2}\big)(\mathbf p_t)}_{\text{turbulence}}
+ \underbrace{\sum_k a_k(t)\,\phi\!\Big(\frac{\lVert\mathbf x - \mathbf c_k\rVert}{r_k}\Big)\mathbf u_k(\mathbf x - \mathbf c_k)}_{\text{emitters}}$$

with lattice coordinates that scroll downwind,

$$\mathbf p_g = \frac{\mathbf x_{xz} - \hat{\mathbf d}\,v_g t}{\lambda_g},\qquad
\mathbf p_t = \frac{\mathbf x_{xz} - R_{15^\circ}\hat{\mathbf d}\,v_t t}{\lambda_t}.$$

The field is a prevailing direction with noise-varied strength, a
second noise layer for turbulence, and point-like local sources. The
first two terms are horizontal.

- **Two speeds.** Each octave is a frozen pattern carried by the flow;
  the turbulence moves 30 % faster and 15° off the wind, so the small
  detail changes inside a gust instead of sliding rigidly with it.
- **No backflow.** With $s_g \le s_0$ the along-wind speed stays in
  $[0, 2 s_0)$.
- **No height profile, no terrain shadow.** Grass lives in the first
  metre, so height-dependent profiles and terrain wind shadows are
  omitted.

`WindField::sample(pos, t)` evaluates it; `WindField::at(t)` freezes
everything that depends only on $t$ for many samples at one moment
(`WindSampler`). `sample_global` leaves the emitters out.

### 2a. The slow cycle

$\hat{\mathbf d}$, $s_0$, $s_g$ and $s_t$ above are the settings after
the cycle (`WindField::now`, `WindNow`). With $k$ the world clock's step
($\lfloor 120\,t \rfloor$), $P$ = `period_s` in steps, $\sigma$ =
`strength`, $\nu$ = `veer_deg` and $n(\cdot; k, P)$ the one-dimensional
Q12 value noise of the wind lattice's top 12 bits at cells $\lfloor k/P
\rfloor$ and the next, smoothstep-interpolated in Q12 (`cycle.rs`
`noise1`, salted seeds):

$$m = 1 + \sigma\,\frac{2\,n_1(k; P) + n_2(k; \lceil P/3\rceil)}{3},\qquad
\theta = \theta_0 + \nu\,n_3(k; 2P),$$

and the field uses $m s_0$, $m s_g$, $m s_t$ and the direction $\theta$.
The lattice coordinates $\mathbf p_g$, $\mathbf p_t$ keep the settings'
$\theta_0$ and $v_g$: they integrate the motion since $t = 0$, and a
turned or faster scroll would jump the pattern by kilometres. The sea
does not use the cycle: it reads the settings' $s_0$ times the storm
multiplier $q$ below (`WindField::sea_speed`), so a storm's swell holds
through the cycle's lulls. The rounded wind of §5 is the settings' (no
cycle). All integer up to the final scaling, so every machine and replay
agrees; with $\sigma = \nu = 0$ it returns $m = 1$, $\theta = \theta_0$
exactly. The default pack: $P$ 40 s, $\sigma$ 0.45, $\nu$ 15°; the
step-to-step change is under 0.002 in $m$ and a few hundredths of a
degree (test `the_cycle_wanders_slowly_within_its_bounds`).

**Storms** multiply $m$ by $q(k)$ (`WindCycle::storm_at`). With $E$ =
`storm_every_s` and $L$ = `storm_s` in steps ($L \le E$), $S$ =
`storm_strength` and $\operatorname{ss}(x)$ the smoothstep of $x$
clamped to $[0, 1]$, spell $j = \lfloor k/E \rfloor$ holds one storm
from $a_j = jE + h_j \bmod (E - L + 1)$ ($h_j$ the wind lattice's hash
of the spell, salted) to $a_j + L$, and with $x = (k - a_j)/L$ inside
it

$$q = 1 + (S - 1)\,\min\big(\operatorname{ss}(x/0.25),\ \operatorname{ss}((1-x)/0.25)\big),$$

1 outside. **A weather command** (`Weather::storm`) issued at step
$k_0$ for $D$ steps with a ramp of $R \le D/2$ steps, $q_0$ the
multiplier at $k_0$ and target $T$ ($S$ for a storm, 1 for a calm),
replaces $q$ for $k_0 \le k < k_0 + D$ by

$$b = q_0 + (T - q_0)\,\operatorname{ss}\Big(\frac{k - k_0}{R}\Big),\qquad
q' = q + (b - q)\,\operatorname{ss}\Big(\frac{k_0 + D - k}{R}\Big)$$

($\operatorname{ss} = 1$ when $R = 0$): continuous at both ends and at
a command issued over another (tests in `wind/weather.rs`).

## 3. Noise: two twins of one lattice

The lattice value of point $(c_x, c_z)$ under seed $s$ is one lowbias32
round of $s \oplus 2654435761\,c_x \oplus 2246822519\,c_z$ (wrapping
32-bit multiplies; one function on each side, `wind::lattice_hash` and
its WGSL twin `wind_hash` in `common.wgsl`), and the noise is
smoothstep-interpolated between the four corners:

$$N(\mathbf p) = 2\,\text{lerp}_{S(f_z)}\big(\text{lerp}_{S(f_x)}(v_{00}, v_{10}),\ \text{lerp}_{S(f_x)}(v_{01}, v_{11})\big) - 1,\qquad S(t) = t^2(3 - 2t).$$

Two implementations read this lattice, on purpose:

| Twin | Arithmetic | Rust | WGSL | Used by |
|---|---|---|---|---|
| float | `f32`/`f64`, top 24 bits of the hash | `wind::value_noise` | `frame.wgsl` `wind_noise`, `wind_octave`, `wind_gust` | shading, sound, leaves, drag |
| integer | Q12 throughout, top 12 bits | `sway::noise::noise12`, `octave12` | `foliage.wgsl` `sway_noise`, `sway_octave` | the sway (bit-exact CPU and GPU) |

They agree within $4\cdot10^{-3}$ (test
`integer_noise_is_bounded_and_follows_the_wind_lattice`). The float twin
may differ between CPU and GPU in the last bits, which is fine for
shading; the sway's picking parity needs the integer one.

Seeds: $s_g, s_1, s_2$ = lowbias32(seed ⊕ salt) (`noise_seeds`); the
second turbulence noise is read half a cell over (the turbulence cell is
an even number of voxels).

## 4. Emitters

Falloff, compact and smooth (zero value and slope at the edge):

$$\phi(\rho) = (1 - \rho^2)^2 \text{ for } \rho < 1,\ 0 \text{ beyond}.$$

Direction fields with $\mathbf r = \mathbf x - \mathbf c_k$ and a core
$\epsilon_k = r_k/8$:

| Kind | $\mathbf u_k(\mathbf r)$ |
|---|---|
| `Directional(e)` | $\hat{\mathbf e}$ |
| `Blast` | $\mathbf r / \max(\lVert\mathbf r\rVert, \epsilon_k)$ |
| `Vortex` | $(-r_z, 0, r_x) / \max(\lVert\mathbf r\rVert, \epsilon_k)$ |
| `Updraft` | $\hat{\mathbf y}$ |

Envelope in clock steps from the start $t_0$ (attack $t_a$, hold $t_h$,
release $t_r$):

$$a_k(t) = A_k\,\operatorname{clamp}\Big(\frac{t - t_0}{t_a},0,1\Big)\,
\operatorname{clamp}\Big(1 - \frac{t - t_0 - t_a - t_h}{t_r},0,1\Big).$$

At most 64 (`MAX_EMITTERS`), evaluated by brute force. A `GustCommand`
stores them in integers (1/4096 m and m/s, steps) so a replay spawns
the same emitter under the same id.

## 5. The rounded wind of the simulation

$$\text{sector} = \operatorname{round}(\theta_d / 22.5^\circ) \bmod 16,\qquad
\text{speed}_q = \operatorname{round}(4 s_0)$$

(`WindSettings::prevailing`): division and rounding only, so it is the
same on every platform. Sector $j$'s direction is a table of
$\operatorname{round}(65536(\cos, \sin)(2\pi j/16))$
(`PrevailingWind::dir_q16`). The fire rule keeps, per neighbourhood
offset, the clamped cosine to each sector and combines it with the
current sector and speed at each evaluation
([simulation-math §7](simulation-math.md#7-fire)); the clouds drift by
$\text{speed}_q$ along the sector per tick ([sky-math.md](sky-math.md)).

## 6. Precision: lattice cell and fraction

After a day at 3 m/s an octave has scrolled 259 km, which an `f32`
holds only to about 3 cm. So with $\Lambda$ the octave's cell in level 0
voxels (320 for gusts, 32 for turbulence) and $X$ an integer voxel
coordinate,

$$\frac{X - O(t)}{\Lambda} = \Big(\Big\lfloor\frac{X}{\Lambda}\Big\rfloor - \mathbf c\Big)
+ \Big(\frac{X \bmod \Lambda}{\Lambda} - \mathbf f\Big),\qquad \frac{O(t)}{\Lambda} = \mathbf c + \mathbf f.$$

The CPU computes $O(t)$ in `f64` once a frame and splits it into whole
cells $\mathbf c$ (wrapping like `i32`) and a fraction $\mathbf f$
(`WindField::octave_offset`); the GPU adds integers exactly and only the
fraction is a float (Q12 for the sway). Test
`precision_split_holds_after_long_runs`.

`WindUniform` (`crates/lithium-render/src/wind.rs`, 80 bytes, a field of
`FrameUniform`) carries the direction, both octaves' cells,
fractions, lattice edges and seeds, the speeds, the shading
strength, and the time wrapped every hour.

## 7. Gust shading

On a primary foliage hit with wind weight $w_v$ and gust noise
$\gamma = N_g$ at the voxel:

$$\mathbf a' = \operatorname{clamp}\big(\mathbf a\,(1 + 0.25\,S\,w_v\,\gamma),\ 0,\ 1\big),\qquad
S = \texttt{shading}\cdot\operatorname{clamp}(s_g / 3,\ 0,\ 1.5).$$

Tips up to 25 % brighter in a gust and darker in a lull; calm air
($s_g = 0$) draws none. The composite multiplies albedo after the
denoiser, so there is no lag. The **wind weight** is derived, not
stored: for `blade` materials $\min(1, 2^L c/8)$ with $c$ the hit's
clearance above the ground in level voxels (`foliage_clearance` in
`trace.wgsl`: at most three bricks, a bit scan per brick), 0.5 for other
foliage, so no per-voxel weight layer is stored.

No normal is tilted: unequal foliage normals stop the à-trous filter's
edge test.

## 8. The foliage sway

A voxel $\mathbf s$ of sway class $c$ is drawn at
$\mathbf s + \mathbf u_c(\mathbf s)$ with

$$\mathbf u_c = \operatorname{clamp}\Big(\operatorname{round}\big(\mathbf A_c\,w_c(h)\big),\ \pm\min(m_c, h^+)\Big),\qquad h = s_y - g,$$

$\mathbf A_c$ and $g$ belonging to $\mathbf s$'s brick column.

**Amplitude** at the brick column's centre $\mathbf x_0$ (with the
cycle's $\hat{\mathbf d}$, $s_0$, $s_g$, $s_t$, §2a):

$$\mathbf A_c = \big(G_c\,s_g\,N_g(\mathbf x_0) + W_c\,s_0\,o_c(\mathbf x_0)\big)\,\hat{\mathbf d}
+ T_c\,s_t\,(N_{t1}, N_{t2})(\mathbf x_0) + \sum_{e} \mathbf E_{c,e}(\mathbf x_0),$$

the last sum over the four strongest emitters (below).

in Q4 voxels, each component clamped to $\pm127$. The gust term is
centred, so a steady breeze leaves the generated comb as it is. The
**swing** $o_c$ is a smoothed triangle wave (close to a sine) of phase

$$\varphi_c = \frac{t}{P_c} + \frac{N_\varphi(\mathbf x_0/\lambda_c) + 1}{2} + j_c\,\ell(\mathbf x_0) \pmod 1,$$

with $N_\varphi$ a phase noise of size $\lambda_c$ (`swing_cell_m`),
$j_c$ = `phase_jitter` and $\ell$ a per-column hash blended over the
column and its eight neighbours (weights 1 2 1 per axis, its spread
scaled back by 8/3), so neighbouring patches swing nearly but not quite
in step.

**Profile.** With $H_c$ the bend height in level 0 voxels and
$h_0 = h\,2^L$: $w_c = \min(h_0, H_c)/H_c$ (linear, blades) or its
square (quadratic, trees). The cap $\min(m_c, h^+)$ keeps every voxel
within a voxel of the one below and the foot on its ground, so a blade
never breaks (test `every_voxel_stays_within_a_voxel_of_the_one_below`).

**What a voxel shows** (`World::swayed_voxel`, the definition every
tracer implements): a voxel of no sway class where it is; else, per
class (blade, tree, flutter, opposite flutter) and per brick column
$C_k$ of the nine around $\mathbf p$'s (its own first, `SOURCE_ORDER`),
the voxel at $\mathbf p - \mathbf u_c^{(k)}$ if it lies in $C_k$ and is
of class $c$; else air. Every source moves with its own column's field
and shows exactly once.

**Emitters in the sway** (`sway/gusts.rs`, WGSL `sway_gust`). The
CPU picks the four live emitters with the largest amplitude
$a_e = \operatorname{clamp}(16\,G_c\,A_e\,\text{env}_e(t), \pm127)$
(Q4, per class; ties by id), skipping updrafts, and sends each one's
centre $\mathbf c$ in level 0 voxel columns and radius $R \le 1023$
voxels. Per brick column, with $\mathbf d = \mathbf x_0 - \mathbf c$
and nothing where $\lvert d_x\rvert$ or $\lvert d_z\rvert \ge R$ or
$\lVert\mathbf d\rVert \ge R$:

$$\rho^2_{12} = \lfloor 4096\,\lVert\mathbf d\rVert^2 / R^2\rfloor,\quad
\phi_{12} = (4096 - \rho^2_{12})^2 \gg 12,\quad
\mathbf v = \begin{cases} \lfloor 16384\,\mathbf d / R\rfloor & \text{blast}\\ \lfloor 16384\,(-d_z, d_x)/R\rfloor & \text{vortex}\\ \hat{\mathbf e}_{12} & \text{directional}\end{cases}$$

$$\mathbf E_c = \big(((a_e\,\phi_{12}) \gg 12)\,\mathbf v\big) \gg 12,$$

(division truncating towards zero, as Rust's and WGSL's `/`): the
field's falloff times $4\rho$ along the radial or tangential unit vector,
which needs no square root, peaks near $\rho \approx 0.45$ and is zero
under the centre. All terms stay under $2^{25}$. Emitters set the sway
on even in calm air.

**Leaf flutter** (level 0): leaves add $\pm f\,\mathbf e$ with $\mathbf e$
the settings' direction rounded per axis (`flutter_axis`, without the
cycle's veer: a turning axis would rewrite every leaf brick), $f \in \{-1, 0, 1\}$ the rounded
$a\,o_f$, $a$ = Q4 of $F(s_t + s_0/4)$, $o_f$ the triangle wave of
$t/P_f$ plus a per-column hash phase; `flutter` and `flutter_b`
materials take opposite signs.

**Level 1** takes its own bend height, jitter and gain $g_c$
($\mathbf A^{(1)} = g_c \mathbf A$): with a one-voxel bend height a far
blade moves as one piece by a whole coarse voxel. **The shimmer** (shading
only) multiplies the albedo of blades and `shimmer` turf past
`shimmer_from_m` by $1 + r(t)\,\sigma\,o(\mathbf x)$, $o$ the blades'
swing with a full turn of jitter per `shimmer_cell_m` patch.

**Hysteresis.** The GPU holds each column's amplitudes against last
frame's:
$A^{\text{held}} = \operatorname{clamp}(A^{\text{prev}}, A - \delta, A + \delta)$
with $\delta$ a quarter voxel (`HOLD_Q4`), a backlash operator: wiggles
under half a voxel at the tip no longer flip a voxel. The CPU's
picking reads the fresh field, so a picked voxel can be a voxel off the
drawn one where the hold binds.

**Integers.** Every step is integer arithmetic, identical in Rust and
WGSL: the CPU sends the octave offsets as whole cells and Q12 fractions,
the phases in Q16 turns and every gain as an integer (`SwayParams`), and
both sides run the same code from there. $\lvert A\rvert \le 127$,
$w \le 4096$ and $64 \cdot 127 \cdot 4096 < 2^{25}$ rule out overflow.
$\lvert u\rvert \le 7$ (`MAX_DISPLACEMENT`), under a brick.

## 9. The ground of a brick column

A voxel column's ground is its highest occupied voxel in the window of
no sway class (`World::sway_ground`; `sway_column_ground` on the GPU),
or 4096 voxels below the window; a brick column's ground is the highest
of its four corner columns':

$$g = \max\big(g(x_0, z_0), g(x_0 + 8, z_0), g(x_0, z_0 + 8), g(x_0 + 8, z_0 + 8)\big).$$

The maximum never overestimates $h$, so every foot stays still; on a
slope the downhill blades of a column bend a little less. Sway voxels
never count as ground, so a tree's height is measured from the terrain.

## 10. Drawing the sway: the rewrite

A compute pass makes the GPU mirror's pool bricks of levels 0 and 1
show §8's voxels, so every tracing pass walks the plain DDA. Per frame,
while the sway is drawn (and once more after it stops):

0. **Pack**: a foliage brick just uploaded is packed into its **rest
   copy** (a 4-bit palette index per voxel, up to 15 sway materials, 272
   bytes), once per upload. A brick without one (the pool full,
   16 materials, a coarser level) is frozen: kept as it is.
1. **Field** (per brick column): the corner grounds (rescanned only on
   frames that uploaded), the held amplitudes, the leaf flutter, and a
   column state: which classes' displacements differ from last frame's
   at some height (compared exactly over $t = 1 \ldots t_{max}$,
   `sway_rows_same`).
2. **Check** (a thread per brick slot): a brick whose nine columns
   changed hashes its rows' displacements per class, in its own column
   and its eight neighbours, into a 128-bit signature (plus the nine
   flutters exactly); a column that cannot reach the brick, or a class
   its source lacks, signs as "unreached". A signature different from the
   stored one queues the brick. Calm or underground bricks sign zero and
   are never rewritten; a brick the CPU marked (content, neighbours or
   chunk changed) signs dirty and is rewritten whole. A slot whose
   brick does not sway and whose stored state is a brick at rest's (key
   none, signature and flutter zero; a byte per slot, `sway_live`, that
   the check keeps and a CPU mark sets) is passed over, since it would
   store what it holds; this avoids reading the whole state of every
   non-swaying slot of the pool each frame.
3. **Rewrite** (a workgroup per queued brick): each voxel by §8's rule
   from the rest content of it and its neighbours; a brick queued only
   because its columns changed redoes only the rows whose displacement
   or flutter changed.

**Exactness**: the rewritten brick equals `World::swayed_voxel` because
the rows of a brick column share one displacement per class, the
signature covers every input the content depends on, and sources are
rest content only (`rewritten_pool_is_the_swayed_world`).

**Receive masks and receiving bricks.** A brick can only receive a voxel
from its 3x3 horizontal neighbourhood ($\lvert\mathbf u\rvert < 8$), so
per chunk slot the class masks dilated by one brick across chunk borders
name the bricks to check (`gpu_world/sway/receive.rs`). An empty brick
named there gets a GPU-only slot past the pool, linked into its
chunk only while it holds a swayed voxel; so with the sway off, the GPU's
chunks are the CPU's byte for byte. A blade swaying into an empty or
unloaded neighbour **chunk** is still cut at the chunk face. The slots
are a quarter of the pool's capacity, made once with the GPU buffers;
the bench reports those in use (`sway_receivers`) and the wanted bricks
left without one (`sway_receivers_short`). When a level's window
moves, only the chunks that left it give up their slots (and the chunks
short of slots try again); the chunks it kept keep theirs, and only the
border cells that lost a neighbour recompute their receive masks. A cell outside the window has the class masks of an empty one,
so an empty cell coming into the window and an empty neighbour leaving
it change no receive mask and queue nothing; only the faces the window
moved away from can lose a neighbour.

## 11. Object drag

Applied every physics step to each awake object through the
`ExternalForces` hook (`WindDrag`), sampled at the centre of mass at
clock time:

$$\mathbf F = \tfrac12\,\rho_{\text{air}}\,C_d\,A_\perp\,\lVert\mathbf w - \mathbf v\rVert\,(\mathbf w - \mathbf v),\qquad
\rho_{\text{air}} = 1.2\ \text{kg/m}^3,\ C_d = 1.05,$$

$A_\perp$ the projected area of the object's box along the relative wind.
In an 8 m/s wind a 1 m cube of density 2000 kg/m³ accelerates at
0.02 m/s² (0.2 % of gravity), a 1/16 m one at 0.32 m/s², and a 1/16 m
cube of density 600 kg/m³ (a wood splinter) at 1.08 m/s² (11 %; test
`drag_magnitudes`): only small, light pieces move visibly.

## 12. Costs

| Item | Cost |
|---|---|
| Gust shading | a few lattice hashes per foliage pixel in the primary pass (one octave; turbulence is left to the CPU) |
| Sway pass | the field and check passes (a thread per brick column and per brick slot), then a rewrite of the queued bricks only |
| The slow cycle | three 1D noise values once a frame (CPU), nothing on the GPU |
| Emitters in the sway | up to four bounds tests per brick column (field pass); the bricks within a live gust rewritten each frame it changes |
| The same motion inside the trace (rejected) | paid per ray in every tracing pass |
| Memory | rest copies: 272 bytes for each of half the pool's slots; receiving bricks: a quarter of the pool's slots at the GPU brick size; small per-slot and per-chunk-slot state |
| CPU per frame | `SwayParams::new` (a few hundred operations), sound and leaf field samples, drag per awake object |

## 13. Constants

| Constant | Value | Why |
|---|---|---|
| $s_0, s_g$ | 3, 3 m/s **[design]** | a breezy day; no backflow |
| $\lambda_g, v_g$ | 20 m, 3 m/s | a gust crosses a 20 m meadow in about 7 s |
| $s_t, \lambda_t, v_t$ | 0.8 m/s, 2 m, 3.9 m/s | small wobble that evolves inside a gust |
| Emitter cap | 64 | brute force stays cheap |
| Shading $\beta$ | 0.25 **[design]** | tips up to 25 % brighter in a gust |
| Blades $G, T, W, P$ | 0.8, 1.0, 0.15 voxels per m/s, 1.4 s | a full gust leans a tip 2.4 voxels; continuous breeze sway with a 1.4 s period |
| Blade bend $H$, curve, $m$ | 0.5 m, linear, 3 voxels | short blades move, feet stay |
| Trees $G, T, W, P$ | 0.5, 0.6, 0.4 voxels per m/s, 4 s | the crown leans and swings, the trunk stays |
| Tree bend | 8 m, quadratic, 4 voxels | |
| Flutter $F$, $P_f$ | 0.5 voxels per m/s, 1.5 s | canopy flutter period |
| `HOLD_Q4` | a quarter voxel | stops flicker at rounding edges |
| `MAX_DISPLACEMENT` | 7 voxels | under a brick: one brick of dilation suffices |
| Rest palette | 15 materials | a 4-bit palette index per voxel |
