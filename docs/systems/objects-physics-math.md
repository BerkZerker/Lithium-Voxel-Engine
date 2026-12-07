# Objects and physics: the maths

Rigid-body state, transforms, mass properties, the contact model, the
sequential-impulse solver and sleep rules behind
[objects-physics.md](objects-physics.md), with constants traced to code.

## Contents

- [Notation](#notation)
- [State and fixed stepping](#state-and-fixed-stepping)
- [Object space and transforms](#object-space-and-transforms)
- [Mass, centre of mass and inertia](#mass-centre-of-mass-and-inertia)
- [Contacts: sampling and the penetration rule](#contacts-sampling-and-the-penetration-rule)
- [Contacts between objects](#contacts-between-objects)
- [Broad phase: the hashed grid](#broad-phase-the-hashed-grid)
- [Two solid boxes](#two-solid-boxes)
- [Contact reduction](#contact-reduction)
- [Boxes against objects](#boxes-against-objects)
- [Sequential impulses](#sequential-impulses)
- [Islands, batches and threads](#islands-batches-and-threads)
- [Contact coefficients from two materials](#contact-coefficients-from-two-materials)
- [Warm starting](#warm-starting)
- [Position correction, damping and integration](#position-correction-damping-and-integration)
- [Sleep, support and retirement](#sleep-support-and-retirement)
- [Tracing an object](#tracing-an-object)
- [Stamping: resampling the turned grid](#stamping-resampling-the-turned-grid)
- [Carrying: the hold drive](#carrying-the-hold-drive)
- [Constants](#constants)
- [Tests](#tests)
- [Buoyancy and drag](#buoyancy-and-drag)

## Notation

| Symbol | Meaning | Code |
|---|---|---|
| $h$ | fixed time step, $1/120$ s, one world clock step | `PHYSICS_DT` = `STEP_SECONDS` |
| $\mathbf p$ | world position of the centre of mass (`f64`, metres) | `ObjectState::position` |
| $q$, $R$ | rotation quaternion and its matrix (object to world) | `rotation`, `rotation_matrix()` |
| $\mathbf v$, $\boldsymbol\omega$ | linear (m/s) and angular (rad/s, world axes) velocity | `velocity`, `angular_velocity` |
| $\mathbf c$ | centre of mass in object voxels | `ObjectShape::com` |
| $\mathbf o_v$ | world voxel that object voxel 0 came from | `voxel_origin` |
| $M$, $I_b$ | mass (kg) and diagonal body inertia (kg m²) | `mass`, `1/inv_inertia` |
| $I_w^{-1}$ | world inverse inertia, $R\,I_b^{-1}R^\top$ | `Body::inv_i` (`physics/body.rs`) |
| $\mathbf s_i$ | surface sample $i$, metres from $\mathbf c$ in object axes | `ObjectShape::samples` |
| $\mathbf r_i$ | contact arm $R\,\mathbf s_i$ (of body $a$); $\mathbf r_i^b$ the arm from body $b$ | `Contact::ra`, `rb` |
| $\mathbf n_i$, $d_i$ | contact normal (out of the world or of body $b$) and depth (m) | `Contact::n`, `depth` |
| $a$, $b$ | the two bodies of a contact: $a$ owns the sample, $b$ is the world or the object whose grid it is inside | `Contact::a`, `b` |
| $\lambda_i$, $\mathbf j_i$ | accumulated normal and friction impulse | `Contact::jn`, `jt` |
| $e$, $\mu$ | restitution and friction coefficients of a contact | `Contact::restitution`, `friction` |
| $\mathbf g$ | gravity, $(0, -9.81, 0)$ | `PhysicsSettings::gravity` |
| $u = 16$ | voxels per metre | `VOXELS_PER_METER` |

## State and fixed stepping

The state of an object is $(\mathbf p, q, \mathbf v, \boldsymbol\omega)$ plus
the sleep counters $n_{\text{still}}$, $n_{\text{rest}}$ (whole steps). Time
is the integer $s$ = `World::clock.step`; physics never reads a duration.
The `StepPacer` (`clock.rs`) converts frame time $\Delta t$ to steps with
an integer backlog $b$ in units of $10^{-9}$ steps:

$$
b \leftarrow \min\bigl(b + 120\,\Delta t_{\text{ns}},\ (B+1)\cdot10^9 - 1\bigr),\qquad
n = \min\bigl(\lfloor b / 10^9 \rfloor,\ N\bigr),\qquad b \leftarrow b - n\cdot10^9 ,
$$

with $N = 12$ steps per frame and a backlog cap $B = 120$ steps (1 s).
The fraction carries over, so 60 frames of $1/60$ s give exactly 120
steps; past the cap, real time is not simulated (the simulation slows
down rather than spiralling). `simulate(world, T)` runs
$\operatorname{round}(T/h)$ steps with no cap. The same number of steps
gives the same world whatever the frame rate
(`physics_step_counts_do_not_depend_on_frame_rate`).

Invariant: within one step, bodies are processed in **serial** order
(`ObjectPhysics::gather` sorts them), and every contact of the step is
solved together. Slots never matter: the same objects in other slots give
bit-identical states (`pair_contacts_do_not_depend_on_slots`). The same
initial state and the same sequence of `Δt` give bit-identical states on
the same build (`physics_is_deterministic`).

## Object space and transforms

Object space is the 64³ grid in voxel units, or a grid of up to
4³ such chunks: voxel $\mathbf x$ lies in chunk $\lfloor \mathbf x /
64\rfloor$. The chunk at offset $\mathbf k$ is traced as its own grid
with $\mathbf c_k = \mathbf c - 64\mathbf k$ in place of $\mathbf c$:
$\mathbf p + R(\mathbf x_l + 64\mathbf k - \mathbf c)/u = \mathbf p +
R(\mathbf x_l - \mathbf c_k)/u$, so the GPU's entry per chunk needs no
new transform code. The map to world metres
(`VoxelObject::local_to_world`, `object.rs`) and its inverse:

$$
\mathbf x_w = \mathbf p + R\,\frac{\mathbf x_l - \mathbf c}{u},\qquad
\mathbf x_l = \mathbf c + u\,R^{-1}(\mathbf x_w - \mathbf p).
$$

As $4\times4$ matrices for positions relative to an origin $\mathbf O$
(`ObjectState::local_to_world_matrix`, `object.rs`):

$$
M_{lw}(\mathbf O) = T(\mathbf p - \mathbf O)\;R\;S(1/u)\;T(-\mathbf c),\qquad
M_{wl}(\mathbf O) = T(\mathbf c)\;S(u)\;R^{-1}\;T(\mathbf O - \mathbf p).
$$

Both are composed in `f64` and **rounded to `f32` once**. The subtraction
$\mathbf p - \mathbf O$ happens in `f64`, so the `f32` matrix only holds
small numbers. The GPU uses $\mathbf O$ = the render origin, the level 0
window min corner (`GpuWorld::render_origin`); the CPU tracer uses
$\mathbf O = 0$ (`object/trace.rs`).

Precision: an `f32` near magnitude $X$ has spacing
$\operatorname{ulp}(X) = 2^{\lfloor\log_2 X\rfloor - 23}$. Relative to the
render origin, $X$ is at most a few hundred metres, so
$\operatorname{ulp} \le 2^{-15}\ \text{m} \approx 3\times10^{-5}$ m, under
$1/2000$ of a voxel. On the CPU path with $\mathbf O = 0$ the spacing at
$X = 1$ km is $2^{-14} \approx 6\times10^{-5}$ m, and at 10 km
$2^{-10}\approx 10^{-3}$ m, $1/64$ of a voxel. The padded world box
(`world_bounds`, `object.rs`) adds
$10^{-3} + 10^{-6}\max|x|$ m against this rounding.

**Motion vectors.** The mirror keeps last frame's state per serial and
rebuilds its matrix against the *current* origin,
$M^{\text{prev}}_{lw}(\mathbf O_t)$ (`gpu_world/objects.rs`), so the
previous position of a surface point $\mathbf x$ is
$M^{\text{prev}}_{lw}(\mathbf O_t)\,M_{wl}(\mathbf O_t)\,\mathbf x$
(`hit_prev_point`, `trace.wgsl`), and an origin shift cancels exactly
as it does for the camera ([lighting-math.md](lighting-math.md#temporal-accumulation)).

## Mass, centre of mass and inertia

For solid voxels $V$ (`measure`, `object.rs`; `VoxelObject::new`,
`object.rs`):

$$
M = \sum_{\mathbf v\in V}\frac{\rho_{m(\mathbf v)}}{u^3},\qquad
\mathbf c = \frac{\sum_{\mathbf v}\rho_{m(\mathbf v)}\big(\mathbf v + \tfrac12\big)}{\sum_{\mathbf v}\rho_{m(\mathbf v)}},
$$

with $\rho_m$ the material's density from the material physics table
(`MaterialPhysics::density`, at least 1 kg/m³). The sums are in `f64` and exact (an
`f32` density times a half-integer coordinate, summed over at most
$64^3$ voxels, fits the 53-bit mantissa), so an object of one chunk and
one material gets exactly the unweighted mean. With the bounds $[\mathbf l, \mathbf h)$ of $V$ and
$\mathbf b = \max\big((\mathbf h - \mathbf l)/u,\ 1/u\big)$ metres, the
body inertia is that of a solid box:

$$
I_b = \frac{M}{12}\operatorname{diag}\big(b_y^2 + b_z^2,\ b_x^2 + b_z^2,\ b_x^2 + b_y^2\big).
$$

Two deliberate approximations: the tensor is the box's
about the **box centre**, used about $\mathbf c$ (no parallel-axis term
$M\lVert\mathbf c - \mathbf c_{\text{box}}\rVert^2$), and the box is
filled. For a solid ball of radius $r$, $b = 2r$ and the box gives
$\tfrac{2}{3}Mr^2$ against the true $\tfrac25 Mr^2$: 1.67 times too much
rotational inertia, so balls spin up more slowly than they should. The
launch velocity of explosive debris is in
[destruction-math.md §11](destruction-math.md#11-classification-debris-chunks-and-throw).

**Surface samples.** $S = \{\mathbf v\in V : \exists$ a face neighbour
$\notin V\}$, in brick order; with stride
$k = \lceil |S| / 256\rceil$, $\mathbf s_i = (\mathbf v_{ik} + \tfrac12 - \mathbf c)/u$,
at most 256 samples (`object.rs`).

## Contacts: sampling and the penetration rule

Per step and sample of a dynamic body (`world_contacts`,
`physics/contacts.rs`):

$$
\mathbf r_i = R\,\mathbf s_i,\qquad \mathbf x_i = \mathbf p + \mathbf r_i,\qquad
\mathbf w = \lfloor u\,\mathbf x_i\rfloor,\qquad \mathbf f = u\,\mathbf x_i - \mathbf w \in [0,1)^3 .
$$

The sample is a contact iff level 0 voxel $\mathbf w$ is a collider (not
air, no `FLAG_FOLIAGE`). Let $\operatorname{solid}(\cdot)$ test colliders.
For each axis $a$ and sign $\sigma\in\{+1,-1\}$, find the first
$k\in\{0,1,2\}$ with $\neg\operatorname{solid}(\mathbf w + \sigma(k+1)\mathbf e_a)$;
the distance from the sample to that free voxel's face is

$$
\delta_{a,+} = (k+1) - f_a,\qquad \delta_{a,-} = f_a + k\qquad\text{(voxels)}.
$$

The contact takes the smallest $\delta$ over the six directions
(`exit_direction`, `physics/contacts.rs`):

$$
\mathbf n_i = \sigma^*\mathbf e_{a^*},\qquad d_i = \delta_{a^*,\sigma^*}/u .
$$

If all six directions are solid for 3 voxels, $\mathbf n_i = +\mathbf y$
and $d_i = (4 - f_y)/u$. Ties keep the first found in the order
$+x, -x, +y, -y, +z, -z$ (strict `<`).

Properties: $d_i \in [0, 4/u]$; $\mathbf n_i$ is always a unit axis
vector; the rule is local (reads at most 18 voxels) and deterministic.

## Contacts between objects

`grid_contacts`, `physics/contacts.rs`. Bodies $a$ and $b$ with world
boxes $[\mathbf l_a,\mathbf h_a]$, $[\mathbf l_b,\mathbf h_b]$ are a
candidate pair iff at least one is dynamic and the
boxes overlap: $\mathbf l_a\le\mathbf h_b \wedge \mathbf l_b\le\mathbf h_a$
per axis. For each sample $\mathbf s_i$ of $a$:

$$
\mathbf x_i = \mathbf p_a + R_a\mathbf s_i,\qquad
\mathbf y = \mathbf c_b + u\,R_b^{-1}(\mathbf x_i - \mathbf p_b),\qquad
\mathbf w = \lfloor\mathbf y\rfloor,\qquad \mathbf f = \mathbf y - \mathbf w .
$$

It is a contact iff object voxel $\mathbf w$ of $b$ lies in $b$'s solid
bounds and is a collider. The exit rule of the previous section runs in
$b$'s grid, giving a local axis $\sigma^*\mathbf e_{a^*}$ and a depth in
voxels; the contact normal is $\mathbf n_i = R_b\,\sigma^*\mathbf e_{a^*}$
(out of $b$), the depth $d_i = \delta/u$, and the arms
$\mathbf r_i = R_a\mathbf s_i$, $\mathbf r_i^b = \mathbf x_i - \mathbf p_b$.
If all six directions are solid for 3 voxels, the axis is the one of
largest $|\cdot|$ in $\mathbf y - \mathbf c_b$, with its sign. Then the
same with $a$ and $b$ swapped (each unordered pair once, in serial order).

**Wake on strike.** Before the solve, a sleeping body $b$ becomes dynamic
for this step if a dynamic body $a$ with
$\lVert\mathbf v_a\rVert \ge 0.12$ or $\lVert\boldsymbol\omega_a\rVert\ge 0.25$
(after gravity) has a contact with it in either direction, and $b$'s
level 0 ground is loaded. The struck set $S$ is a union over strikers and
a woken body moves at $\lVert g\rVert h = 0.08$ m/s $< 0.12$, so it strikes
nothing in the same step: $S$ does not depend on the order the strikers
are tested in, which lets them be tested on several threads
(`Narrow::find_struck`, `physics/narrow.rs`).

## Broad phase: the hashed grid

`physics/broad.rs`. Cell edge $c = 1$ m. A body box
$[\mathbf l,\mathbf h]$ enters every cell
$\mathbf k \in [\lfloor\mathbf l/c\rfloor, \lfloor\mathbf h/c\rfloor]$
(a box over 16 cells along an axis, bad data, enters its centre cell
only). A cell's key packs its coordinates modulo $2^{21}$:

$$
K(\mathbf k) = (k_x \bmod 2^{21}) + 2^{21}(k_y \bmod 2^{21}) + 2^{42}(k_z \bmod 2^{21}),
$$

and its bucket in a table of $T = 2^t \ge 2E$ buckets ($E$ entries) is
the top $t$ bits of $K \cdot \mathtt{0x9E3779B97F4A7C15} \bmod 2^{64}$
(Fibonacci hashing). Entries are placed by a counting sort (count per
bucket, prefix sums, scatter in body order), so each bucket lists its
bodies in ascending body index and the build is $O(E + T)$.

The bodies overlapping box $A$ are, over the cells $\mathbf k$ of $A$, the
entries $(K', j)$ of $\mathbf k$'s bucket with $K' = K(\mathbf k)$, $j$ not
$A$'s body, boxes overlapping, and

$$
K\big(\lfloor \max(\mathbf l_A, \mathbf l_j)/c\rfloor\big) = K(\mathbf k):
$$

the low corner of the intersection lies in exactly one cell, which both
boxes entered, so each neighbour is reported once; the list is then
sorted. Equal keys from far cells (the wrap) and shared buckets only add
candidates the exact overlap test removes. The grid is rebuilt when a
step first needs it and the boxes $\{(\mathbf l_i,\mathbf h_i)\}$ differ
from the last build's; otherwise kept.

## Two solid boxes

`physics/box_box.rs`. A body whose voxels fill their bounds
$[\mathbf m, \mathbf M)$ with one colliding material is a box of half
extents $\mathbf e = (\mathbf M - \mathbf m)/(2u)$ and centre
$\mathbf p + R\,((\mathbf m + \mathbf M)/2 - \mathbf c)/u$. For boxes $A$
(at the origin, axes $\mathbf a_i$ = columns of $R_A$) and $B$ (centre
$\mathbf d$, axes $\mathbf b_j$), with $C_{ij} = \mathbf a_i\cdot\mathbf b_j$,
$|C|_{ij} = |C_{ij}| + 10^{-6}$, $\mathbf d^A = R_A^{\mathsf T}\mathbf d$,
$\mathbf d^B = R_B^{\mathsf T}\mathbf d$, the penetrations along the 15
candidate axes are

$$
\begin{aligned}
\pi^A_i &= e^A_i + \textstyle\sum_j e^B_j |C|_{ij} - |d^A_i|, \\
\pi^B_j &= e^B_j + \textstyle\sum_i e^A_i |C|_{ij} - |d^B_j|, \\
\pi^{\times}_{ij} &= \big(e^A_{i+1}|C|_{i+2,j} + e^A_{i+2}|C|_{i+1,j}
 + e^B_{j+1}|C|_{i,j+2} + e^B_{j+2}|C|_{i,j+1}
 - |d^A_{i+2}C_{i+1,j} - d^A_{i+1}C_{i+2,j}|\big) / \sqrt{1 - C_{ij}^2}
\end{aligned}
$$

(indices mod 3; edge pairs with $\sqrt{1-C_{ij}^2} < 10^{-4}$ skipped). Any
$\pi < 0$: apart. Otherwise the axis of least penetration, faces first:
an edge axis wins only if $\pi^\times < 0.95\,\pi^{\text{face}}$. The
normal $\mathbf n$ is that axis, signed so $\mathbf n\cdot\mathbf d < 0$
(out of $B$ towards $A$).

*Face axis.* The reference face is the box's face along the axis facing
the other box (outward normal $\mathbf o = -\mathbf n$ for $A$,
$+\mathbf n$ for $B$); the incident face is the other box's face whose
normal is most against $\mathbf o$. Its four corners are clipped by the
reference face's four side planes (Sutherland-Hodgman); each remaining
point $\mathbf q$ with depth $\delta = (\mathbf o\cdot\mathbf p_{\text{ref}}
+ e_{\text{ref}}) - \mathbf o\cdot\mathbf q \ge 0$ gives a contact at
$\mathbf q + \mathbf o\,\delta/2$ (midway between the surfaces). More
than four points: keep the deepest, the farthest from it, the farthest
from that line (largest $|(\mathbf p_1-\mathbf p_0)\times(\mathbf q-\mathbf p_0)\cdot\mathbf n|$),
and the farthest from those three's centroid. None (a grazing touch):
the incident box's deepest corner at depth $\pi$.

*Edge axis.* The two support edges (each box's edge along its axis, on
the side facing the other box) give one contact at the midpoint of their
closest points, depth $\pi^\times$.

The warm start key's sample is $2^{31} + x + 65y + 65^2 z$ with
$(x,y,z)$ the owner's voxel corner nearest the point (rounded, not
floored: resting box corners sit on voxel corners, where a floor would
flicker between neighbours and lose the warm start).

**Support of a box on a box**: $A$ is supported by box $B$ if $A$ moved
down by $1/u$ overlaps $B$ (the test above returns contacts). The sample
test is not used for it: box contacts do not let a sample sink half a
voxel into the box below, so it would miss boxes resting face to face.

## Contact reduction

`physics/reduce.rs`. A body's world contacts have axis normals.
For each normal $\sigma\mathbf e_k$ with more than four contacts, let
$\mathbf t_u, \mathbf t_v$ be the body's own axes nearest the world
tangents $\mathbf e_{k+1}, \mathbf e_{k+2}$ (in object coordinates:
$\mathbf t = \operatorname{axis}(R^{-1}\mathbf e)$, the signed unit axis of
largest component). With $\mathbf r$ a contact's arm in object
coordinates, $u = \mathbf r\cdot\mathbf t_u$, $v = \mathbf r\cdot\mathbf t_v$,
keep the contact maximising each of $u+v$, $u-v$, $-u+v$, $-u-v$ (the
first in sample order on ties). The scores do not change while the body
turns by less than 45 degrees, so the same samples are kept step after
step and their warm starts persist; the kept contacts stay in sample
order.

## Boxes against objects

The box sweep itself (layers, step-up, unloaded chunks) is in
[editing-math.md §5](editing-math.md#5-the-walking-sweep); here is what
objects add (`crates/lithium-core/src/sweep.rs`).

**Near set.** Before moving, with box $B$, motion $\mathbf d$ and step
height $s$, the objects whose padded world box meets
$[\min(B, B+\mathbf d) - \tfrac1u,\ \max(B, B+\mathbf d) + s\,\mathbf e_y + \tfrac1u]$
are collected once, in id order (`gather_near`).

**Cell rule.** Level 0 cell $\mathbf w$ is solid iff its voxel is not air,
or for some near object $o$ whose box holds the cell centre
$\mathbf x = (\mathbf w + \tfrac12)/u$,

$$
\operatorname{voxel}_o\Big(\big\lfloor \mathbf c_o + u\,R_o^{-1}(\mathbf x - \mathbf p_o)\big\rfloor\Big) \ne 0 ,
$$

the nearest-voxel rule of [stamping](#stamping-resampling-the-turned-grid).
The sweep therefore treats an object exactly as the voxels it would stamp
into the world, so a box resting on an object rests where it would rest on
the stamped voxels. Cost per tested cell: one box test per near object,
plus one transform and voxel read for each that contains the centre.

**Contacts.** When a move along axis $i$ by $\Delta$ is stopped for good
(after any step-up failed), every near object with cells in the blocking
layer gives a contact with normal $-\operatorname{sign}(\Delta)\,\mathbf e_i$
and point $\bar{\mathbf x}_o$, the mean of those cells' centres.

**Push** (`push`, `crates/lithium-entity/src/player.rs`; per physics step). For a
horizontal contact with push direction $\hat{\mathbf d} = -\mathbf n$,
the walker's velocity $\mathbf v_p$ and the object's surface velocity at
the point, $v_s = (\mathbf v + \boldsymbol\omega\times(\bar{\mathbf x}_o - \mathbf p))\cdot\hat{\mathbf d}$:

$$
J = \min\big(M\,(\mathbf v_p\cdot\hat{\mathbf d} - v_s),\ F_{\max}\,\Delta t\big),\qquad
\text{applied iff } \mathbf v_p\cdot\hat{\mathbf d} > 0,\ J > 0,
$$

with $F_{\max}$ = `push_force` (2000 N). `World::apply_impulse` adds
$\Delta\mathbf v = J\hat{\mathbf d}/M$ and
$\Delta\boldsymbol\omega = I_w^{-1}\big((\bar{\mathbf x}_o - \mathbf p)\times J\hat{\mathbf d}\big)$
and wakes the object. Whether it then slides is decided by the solver:
a block of mass $M$ slides while $F_{\max} > \mu M |g|$ (2000 N moves a
stone block up to $2000 / (0.6 \cdot 9.81) \approx 340$ kg), and pushed
above its centre of mass a tall one tips once
$F_{\max}\,h > M |g|\,w/2$ for push height $h$ and base width $w$. A
rolling ball needs far less force than sliding.

## Sequential impulses

`physics/solver.rs` (`prepare`, `iterate`).

**Gravity first.** $\mathbf v \leftarrow \mathbf v + \mathbf g h$ for
every dynamic body.

**Two bodies.** A contact joins body $a$ (sample owner) and body $b$
(the world or the grid owner). Static bodies (the world, sleeping,
frozen objects) have $M^{-1} = 0$ and $I_w^{-1} = 0$. The relative
velocity at the contact and its normal component are

$$
\mathbf v_c = (\mathbf v_a + \boldsymbol\omega_a\times\mathbf r_i)
- (\mathbf v_b + \boldsymbol\omega_b\times\mathbf r_i^b),\qquad
v_n = \mathbf v_c\cdot\mathbf n_i ,
$$

and an impulse $\mathbf P$ is applied as $+\mathbf P$ to $a$ and
$-\mathbf P$ to $b$:
$\mathbf v_a \mathrel{+}= M_a^{-1}\mathbf P$,
$\boldsymbol\omega_a \mathrel{+}= I_{w,a}^{-1}(\mathbf r_i\times\mathbf P)$,
$\mathbf v_b \mathrel{-}= M_b^{-1}\mathbf P$,
$\boldsymbol\omega_b \mathrel{-}= I_{w,b}^{-1}(\mathbf r_i^b\times\mathbf P)$.
With a static $b$ this reduces to the single-body solver.

**Effective mass.** $v_n$ changes by $\lambda k_n$ for an impulse
$\lambda\mathbf n$, with

$$
k_n = \sum_{k\in\{a,b\}} \Big(M_k^{-1} + (\mathbf r^k\times\mathbf n)\cdot I_{w,k}^{-1}(\mathbf r^k\times\mathbf n)\Big)
= \sum_k \Big(M_k^{-1} + \mathbf n\cdot\big((I_{w,k}^{-1}(\mathbf r^k\times\mathbf n))\times\mathbf r^k\big)\Big),
$$

the second form being the one in the code (`inv_mass_along`), equal by
the scalar triple product. Contacts with $k_n = 0$ (two static bodies) are
never formed.

**Restitution threshold.** Before warm starting and iterating, with the
post-gravity approach velocity $v_n^-$:

$$
b_i = \begin{cases} -e\,v_n^- & v_n^- < -0.6\ \text{m/s}\\ 0 & \text{otherwise}\end{cases}
$$

A resting object approaches at $|g|h \approx 0.082$ m/s per step, far below
the threshold, so resting contacts never bounce; a fall from more than
$0.6^2/(2|g|) \approx 1.8$ cm bounces.

**Normal row** (8 iterations, all contacts of the step in order):

$$
\lambda' = \max\!\Big(\lambda + \frac{b_i - v_n}{k_n},\ 0\Big),\qquad
\mathbf P = (\lambda' - \lambda)\,\mathbf n,\qquad \lambda\leftarrow\lambda' .
$$

Clamping the **accumulated** $\lambda$, not each increment, lets later
iterations take back impulse that earlier ones over-applied (projected
Gauss-Seidel on $\lambda\ge0$).

**Friction row**, right after, with the updated velocity:

$$
\mathbf v_t = \mathbf v_c - (\mathbf v_c\cdot\mathbf n)\mathbf n,\quad
\hat{\mathbf t} = \mathbf v_t/\lVert\mathbf v_t\rVert,\quad
k_t = \sum_k \Big(M_k^{-1} + (\mathbf r^k\times\hat{\mathbf t})\cdot I_{w,k}^{-1}(\mathbf r^k\times\hat{\mathbf t})\Big),
$$

$$
\mathbf j' = \mathbf j - \hat{\mathbf t}\,\frac{\lVert\mathbf v_t\rVert}{k_t},\qquad
\mathbf j' \leftarrow \mathbf j'\cdot\min\!\Big(1,\ \frac{\mu\lambda}{\lVert\mathbf j'\rVert}\Big),\qquad
\mathbf P = \mathbf j' - \mathbf j .
$$

Skipped when $\lVert\mathbf v_t\rVert \le 10^{-6}$. The accumulated
friction impulse is a 3D vector clamped to a disc of radius $\mu\lambda$:
an isotropic friction cone, not the two-axis box of a pyramid
approximation. The tangent direction is recomputed each iteration.

## Islands, batches and threads

`physics/islands.rs`. Let $M$ be the movable bodies (dynamic,
inverse mass $> 0$). The islands are the connected components of the
graph on $M$ with an edge for every contact whose two sides are both in
$M$ (union-find; each component's root is its lowest body index). A
contact belongs to the island of its movable side. Static bodies and the
world are in no island: their inverse mass and inverse inertia are zero,
so every impulse leaves their velocities exactly as they were, and they
can be copied into every batch that touches them.

Contacts are counting-sorted by root, keeping their order within an
island. Islands, in root order, are packed into batches: a batch closes
once it holds at least $\max(128, |C|/(4T))$ contacts ($T$ worker
threads). A batch's solver bodies are its movable bodies, then copies of
the static bodies and of the world it touches, in first-use order; its
contacts index them. Projected Gauss-Seidel over a batch updates only
its own movable bodies, and an island's updates depend only on its own
contacts in their order, so

$$
\text{solve}(B_1 \cup \dots \cup B_m) = \text{solve}(B_1), \dots, \text{solve}(B_m)
$$

in any order and on any threads, bit for bit, and the packing (which
depends on $T$) cannot change a result. The batches are solved by halves
with `rayon::join`; velocities are written back by body index.

Per contact, the normal row's angular terms are fixed for the step:
$\mathbf r_a\times\mathbf n$, $\mathbf r_b\times\mathbf n$,
$I_a^{-1}(\mathbf r_a\times\mathbf n)$, $I_b^{-1}(\mathbf r_b\times\mathbf n)$, so
$v_n = \mathbf n\cdot(\mathbf v_a - \mathbf v_b) + \boldsymbol\omega_a\cdot(\mathbf r_a\times\mathbf n) - \boldsymbol\omega_b\cdot(\mathbf r_b\times\mathbf n)$
and the impulse update are dot products and scaled additions.

**The contact search** (`physics/narrow.rs`) cuts the dynamic bodies, in
serial order, into runs of $\max(16, |D|/(4T))$; each run appends its
bodies' world contacts and pair contacts to its own list, and the lists
are joined in run order: the same sequence as one thread visiting the
bodies in order.

## Contact coefficients from two materials

`Surfaces`, `physics/contacts.rs`. A contact touches two
materials: $m_a$, the voxel of the sampling object under its surface
sample (local voxel $\lfloor \mathbf s\,\rho + \mathbf c\rfloor$ for
sample $\mathbf s$ in metres from the centre of mass $\mathbf c$, voxel
density $\rho = 16$ per metre; a sample is a voxel centre, so the floor
is exact), and $m_b$, the world or other-grid voxel the sample is inside.
Each material has $\mu_m$ and $e_m$ from its table entry, or the
settings' $\mu_0 = 0.6$, $e_0 = 0.2$ where it sets none. The contact uses

$$
\mu = \begin{cases}\mu_{m_a} & \mu_{m_a} = \mu_{m_b}\\ \sqrt{\mu_{m_a}\,\mu_{m_b}} & \text{otherwise}\end{cases}
\qquad
e = \max(e_{m_a},\ e_{m_b}).
$$

The geometric mean is the common rule (Box2D, Bullet, PhysX "multiply"
variants): either side near zero makes the contact slippery, and it is
symmetric. The equal case is taken exactly so a pair of equal values
gives bit-identical steps; $\sqrt{0.6 \cdot
0.6}$ in `f32` need not round to 0.6. The maximum for restitution means
one bouncy side bounces; a material can raise restitution but never
lower it below the other side's, so a soft floor deadens nothing under a
default object (the default packs leave $e$ unset everywhere).

**Slope check.** On a slope at angle $\theta$ a resting box holds while
$\mu \ge \tan\theta$ and otherwise slides with $a = |g|(\sin\theta -
\mu\cos\theta)$. Stone on stone at 20° ($\mu = 0.6 > 0.36$) holds; stone
on ice ($\sqrt{0.6\cdot0.05} = 0.17$) slides at 1.8 m/s²
(`a_box_slides_on_a_slick_slope_and_holds_on_stone`: 3.4 m in 1.75 s).
**Bounce check.** From a drop of $h$ the rebound peak is about $e^2 h$
(less the push-out): from 1 m, 0.04 m at $e = 0.2$ and 0.64 m at $e =
0.8$; the test measures 5 mm and 0.63 m.

## Warm starting

Following Erin Catto (2005), *Iterative Dynamics with Temporal Coherence*
(projected Gauss-Seidel / sequential impulses). Each contact has the key

$$
\kappa_i = (\text{serial}_a,\ \text{serial}_b \text{ or } 2^{64}-1 \text{ for the world},\ i),
$$

stable across steps because samples are fixed per object and serials
never change. After the iterations the cache (`WarmCache`) keeps
$(\kappa_i, \mathbf n_i, \lambda_i, \mathbf j_i)$ for every contact of
the step, sorted by $\kappa$; the previous step's entries are dropped.
At the next step, after the restitution targets are computed, a contact
whose key is in the cache with $\mathbf n^{\text{prev}}\cdot\mathbf n_i \ge 0.9$
starts from

$$
\lambda_i^{(0)} = \beta\,\lambda_i^{\text{prev}},\qquad
\mathbf j_i^{(0)} = \operatorname{clampLen}\!\Big(\beta\big(\mathbf j_i^{\text{prev}} - (\mathbf j_i^{\text{prev}}\cdot\mathbf n_i)\mathbf n_i\big),\ \mu\lambda_i^{(0)}\Big),
$$

and $\mathbf P_i = \lambda_i^{(0)}\mathbf n_i + \mathbf j_i^{(0)}$ is
applied to both bodies before the first iteration; $\beta$ =
`PhysicsSettings::warm_start` (default 1). In Catto's general form, for
constraint rows $J_i\mathbf v + b_i = 0$:

$$
\Delta\lambda_i = -\frac{J_i\mathbf v + b_i}{J_i M^{-1}J_i^\top},\qquad
\lambda_i \leftarrow \operatorname{clamp}(\lambda_i + \Delta\lambda_i,\ \lambda_i^-,\ \lambda_i^+),\qquad
\mathbf v \leftarrow \mathbf v + M^{-1}J_i^\top\big(\lambda_i^{\text{new}} - \lambda_i^{\text{old}}\big),
$$

with $\lambda_n\in[0,\infty)$ and $|\lambda_t|\le\mu\lambda_n$; warm
starting only changes the initial $\lambda$, so the fixed point is the
same, and a resting contact, whose impulse barely changes from step to
step, starts at its solution: the iterations only correct the small
change, instead of rebuilding the whole impulse through a chain of
contacts that Gauss-Seidel propagates one body per iteration. Nothing is
cleared explicitly: a contact that is not found again (an object fell
asleep, was stamped, teleported, or the ground under it was edited away)
has no entry next step, and a changed normal fails the $0.9$ test.
Deterministic: the cache is a sorted `Vec` searched by key, never a hash
map. It is world state (`World::contact_warm`): the
$(\kappa_i, \mathbf n_i, \lambda_i, \mathbf j_i)$ of the last step are
saved in key order and put back on load, and the state hash
folds each object's entries after its counters, so a save taken while a
body rests on, or slides along, a contact goes on with the same
$\lambda^{(0)}$, hence the same step, as a continuous run.

`warm_starting_reduces_resting_jitter` measures 0.5 m stone boxes on flat
stone with sleep off, for $\beta = 0$, $0.5$ and $1$: the RMS of the
distance from the mean position, of the speed and of the angular speed.
A single box on the ground already converges in 8 iterations; stacks are
where warm starting matters, as Catto's paper predicts.

## Position correction, damping and integration

After the iterations (`solver::push_out`), for a dynamic body $k$ with
$N_k$ contacts (on either side) and slop $\delta = 0.25/u$, each contact
contributes its penetration shared by inverse mass,
$\mathbf q_i = \mathbf n_i\max(d_i - \delta, 0)/(M_a^{-1} + M_b^{-1})$,
as $+M_a^{-1}\mathbf q_i$ to $a$ and $-M_b^{-1}\mathbf q_i$ to $b$:

$$
\Delta\mathbf p_k = \operatorname{clampLen}\!\Big(\frac{0.8}{N_k}\sum_{i\ni k} \pm M_k^{-1}\mathbf q_i,\ \frac{2}{u}\Big),
\qquad \boldsymbol\omega_k \leftarrow \frac{\boldsymbol\omega_k}{1 + 2h}\ \ (\text{if } N_k>0).
$$

Against a static partner the share is 1, matching the single-body rule.

The push-out moves the position directly and adds no velocity, unlike
Baumgarte's velocity bias $b = -\tfrac{\beta}{h}\max(0, d - d_{\text{slop}})$;
it is the position-level analogue. Averaging (not summing) keeps a flat
contact patch from multiplying the correction by its sample count.

Damping and caps:

$$
\mathbf v \leftarrow \frac{\mathbf v}{1 + 0.05\,h},\qquad
\boldsymbol\omega \leftarrow \operatorname{clampLen}(\boldsymbol\omega, 40).
$$

**Semi-implicit (symplectic) Euler**: velocities are updated first, then

$$
\mathbf p \leftarrow \mathbf p + \mathbf v h,\qquad
q \leftarrow \operatorname{normalize}\!\Big(q + \frac h2\,(\boldsymbol\omega, 0)\,q\Big),
$$

where $(\boldsymbol\omega,0)$ is the pure quaternion and the product is
the quaternion product: the first-order integration of
$\dot q = \tfrac12\,\tilde\omega\,q$ for a world-frame angular velocity.

## Sleep, support and retirement

**Falling asleep** (`ObjectPhysics::step`): after integration, if
$N > 0$ (world or object contacts), $\lVert\mathbf v\rVert < 0.12$ m/s
and $\lVert\boldsymbol\omega\rVert < 0.25$ rad/s, then
$n_{\text{still}} \mathrel{+}= 1$, else $n_{\text{still}} = 0$. At
$n_{\text{still}}\ge$ `sleep_after` (48 steps, 0.4 s) the object sleeps
and $\mathbf v = \boldsymbol\omega = 0$, $n_{\text{rest}} = 0$.

**Asleep**: $t_{\text{rest}} \mathrel{+}= h$ each step. When
$(\text{step} + \text{serial}) \bmod 30 = 0$ (every 0.25 s, each object at
its own phase, so the checks spread evenly over the steps), test
support:

$$
\operatorname{supported} \iff \exists i:\ \operatorname{solid}\big(\mathbf z_i\big),\qquad
\mathbf z_i = \mathbf p + R\mathbf s_i - \mathbf e_y/u ,
$$

where $\operatorname{solid}$ is true if level 0 voxel $\lfloor u\mathbf z_i\rfloor$
is a collider or $\mathbf z_i$ is inside another object's box and its
grid voxel there is a collider; wake (all counters to 0) if not
(`supported_by_world`, then `supported_by_body` over the grid's nearby
bodies, `physics/contacts.rs`; two solid boxes use the
[box test](#two-solid-boxes) instead of samples).

**The loaded window** (`physics/distance.rs`). An object's
chunks are the level 0 chunks (inclusive box) of its world box grown by
$m = 0.25$ m and one step's travel: with half extents
$\mathbf e = \tfrac12(\mathbf h - \mathbf l)/u$, box centre
$\mathbf b = \mathbf p + R\,(\tfrac12(\mathbf l + \mathbf h) - \mathbf c)/u$
($\mathbf c$ the centre of mass in object voxels) and
$\mathbf r = |R|\,\mathbf e + m + |\mathbf v|\,\Delta t$,

$$
C(o) = \Big[\big\lfloor u(\mathbf b - \mathbf r)\big\rfloor \gg 6,\;
\big\lfloor u(\mathbf b + \mathbf r)\big\rfloor \gg 6\Big].
$$

$m$ covers the contact exit search (3 voxels) and the support probe (one
voxel below a sample). With $S(\mathbf k)$ "chunk $\mathbf k$ is loaded
in the level 0 window" (`World::level0_resident`), the object is
*inside* iff $\forall \mathbf k \in C(o): S(\mathbf k)$. In a world
without a chunk base (nothing streams) a chunk $\mathbf k$
with $\neg S(\mathbf k)$ is past the world's edge, $E(\mathbf k)$, and
reads as air; there a test $P$ over the object's chunks becomes
$P(\mathbf k_c) \wedge \forall \mathbf k \in C(o): P(\mathbf k) \vee
E(\mathbf k)$, with $\mathbf k_c = \lfloor u\,\mathbf p\rfloor \gg 6$
the centre's chunk (in $C(o)$, so with a chunk base, where $E$ is
false, the test is unchanged). Then:

- inside and asleep: the full sleep path (rest steps, staggered support
  checks, stamping, woken by strikes); inside and awake: it moves (role
  dynamic);
- not inside: static (frozen), $\mathbf p$, $q$, $\mathbf v$,
  $\boldsymbol\omega$, $n_{\text{still}}$, $n_{\text{rest}}$ held, never
  woken by a strike, until $S$ holds for all its chunks again.

Every input is state or the loaded window, so the result does not
depend on the streamer's order or the thread count, only on what it has
loaded.

**Park and restore** (`ObjectPhysics::park_and_restore`, `object/far.rs`),
at the start of every step: first every parked object, in serial order,
whose centre's level 0 chunk $\lfloor u\,\mathbf p\rfloor \gg 6$ is
inside the level 0 window, or that is inside (all its chunks loaded),
is recreated under its
serial with its state and sleep counters, while fewer than `MAX_OBJECTS`
are live and the pools have room; then every live object
whose centre's chunk is outside the window, that is not inside and
that is asleep or frozen is parked. Restoring needs the complement of what parking needs, so no
object is parked and restored in the same step, and neither changes
$(\text{serial}, \mathbf p, q, \text{asleep}, n_{\text{still}}, n_{\text{rest}}, |V|)$ (saves keep the counters; a parked object has no warm-start entries): the state hash is the
same before and after (`far_frozen_objects_release_their_slots`).
Open: the live count depends on the window (nothing inside it is
parked), so the `MAX_OBJECTS` bound can refuse a restore on one
machine and not on another.

**Retire**, after every step (`ObjectPhysics::proposals`, carried out
by `Session::step`): delete every *awake* object with $p_y <$
`fall_limit_y` (world-absolute, default $-4096$ m), and stamp every
sleeping object with $n_{\text{rest}}\ge$ `stamp_after` (600 steps). Sleeping objects
are never deleted, and the limit does not depend on the camera. A stamp
is refused while a level 0 chunk under the object is not loaded
(`World::stamp_object`). $n_{\text{rest}}$ and
$n_{\text{still}}$ are saved and folded into
the state hash.

## Tracing an object

For a world ray $\mathbf o + t\mathbf d$ (`object/trace.rs`,
`trace.wgsl`):

1. **Cull** against the padded world box: slab entry
   $t_n = \max_a \min(\cdot)$, exit $t_f = \min_a\max(\cdot)$; skip if
   $\max(t_n, t_{\min}) > \min(t_f, t_{\text{best}})$.
2. **Transform** with $A = M_{wl}$: $\mathbf o_l = A\mathbf o$,
   $\mathbf d_l = A_{3\times3}\mathbf d$ (not normalised, length $u$).
   Then $\mathbf o_l + t\mathbf d_l = A(\mathbf o + t\mathbf d)$ for every
   $t$: the parameter is unchanged by an affine map, so object and world
   hits compare by $t$ directly.
3. **Slab** against $[\mathbf l, \mathbf h)$ in object voxels, clipped to
   $[t_{\min}, t_{\text{best}}]$.
4. `trace_chunk` at level 0 over the object's brick table; for an
   object of several chunks, over each chunk's table with the slab
   clipped to $[64\mathbf k, 64\mathbf k + 64) \cap [\mathbf l,
   \mathbf h)$, the nearest hit winning.

Ties: an object hit at exactly $t_{\max}$ (the world hit distance) does not
count, so the world wins; between objects the first in order wins.

## Stamping: resampling the turned grid

For each level 0 world voxel $\mathbf w$ in the object's world box
(`stamp_object`, `cut.rs`):

$$
\mathbf x = \frac{\mathbf w + \tfrac12}{u},\qquad
\mathbf x_l = R^{-1}\big(u(\mathbf x - \mathbf p)\big) + \mathbf c,\qquad
m = \operatorname{voxel}_{\text{obj}}\big(\lfloor\mathbf x_l\rfloor\big),
$$

and $\mathbf w$ takes $m$ if $m\ne0$ and $\mathbf w$ is air. This is
nearest-voxel resampling: for an unrotated object at integer offset it is
exact (the cut-and-stamp round trip restores the world); for a turned
object the count of written voxels differs from $|V|$ only by
discretisation at the boundary, within 3 % in the test
`stamping_a_turned_object_keeps_its_volume`. Solid world voxels are never
overwritten, so overlapping matter is lost rather than duplicated.

**Structure bytes** (`object/structure.rs`). A written voxel also
takes the byte of the object voxel $\lfloor\mathbf x_l\rfloor$, with its
grain $g\in1..13$ (axis $\mathbf a_g$ of the `grain.rs` table) replaced by
the axis nearest the image $R\,\mathbf a_g$. Axes are lines, so nearness
is the squared cosine, and the image's length is common to every
candidate:

$$
g' = \arg\max_{k}\ \frac{\big((R\,\mathbf a_g)\cdot\mathbf a_k\big)^2}{\lvert\mathbf a_k\rvert^2},
$$

ties to the lower $k$. $R$ is computed once per stamp from the quaternion
in scalar `f64` and rounded to $Q = \operatorname{round}(2^{20}R)$; with
$\mathbf a$ components in $\{-1,0,1\}$, $Q\mathbf a$ is below $3\cdot2^{20}$,
its dot with $\mathbf a_k$ below $2^{23.2}$, and the comparison
$d_k^2\lvert\mathbf a_j\rvert^2 > d_j^2\lvert\mathbf a_k\rvert^2$ is exact
in `i128`. Quarter turns permute the axes exactly; random turns agree
with a float search wherever the best axis leads by more than $10^{-6}$
(`grain_turns_to_the_nearest_axis`). An exact tie in the reals (for
example $\mathbf x$ turned 22.5° about $\mathbf z$ is equally near
$\mathbf x$ and $(1,1,0)$) is broken by the rounding, the same way on
every machine.

## Carrying: the hold drive

A player carrying an object (`object/carry.rs`, `lithium-entity`
`carry.rs`; [objects-physics.md](objects-physics.md#carrying)) holds its
centre of mass at the target

$$t = f + e\,\hat y + d\,\ell(\psi, \operatorname{clamp}(\theta, -0.87, 1.22)),$$

with $f$ the feet, $e$ the eye height, $d$ the hold distance
(1/4096 m in the command and the state), $\ell(\psi, \theta) =
R_y(\psi) R_x(\theta)(0, 0, -1)$ the look of the input's yaw $\psi$ and
pitch $\theta$. At $\theta = -0.87$ (about -50°) the target is
$d \cos 0.87 \approx 0.64\,d$ from the feet horizontally, clear of a
0.6 m wide body for any object the default limits allow at the default
gap.

At each step, before physics, with the object at $x$ moving at $v$, the
step $\Delta t = 1/120$ s and gravity $g$:

$$v^\ast = \operatorname{clamp}_{|\cdot| \le v_{max}}\!\left(\frac{t - x}{\tau}\right),\qquad
v \leftarrow v + \operatorname{clamp}_{|\cdot| \le a_{max}\Delta t}(v^\ast - v) - g\,\Delta t,$$

$\tau$ = `CARRY_TAU_S` = 0.06 s, $v_{max}$ = `CARRY_MAX_SPEED_M_S` = 15 m/s,
$a_{max}$ = `CARRY_MAX_ACCEL_M_S2` = 120 m/s². Physics then adds
$g\,\Delta t$, so a free object leaves the step at $v^\ast$ (within the
acceleration cap). Away from contacts the gap $e = t - x$ of a still
target shrinks as $e_{k+1} = e_k (1 - \Delta t/\tau) \approx 0.861\,e_k$:
first order, never overshooting, 99 % closed in about 0.26 s (31 steps). A target
moving at $u$ is followed with a lag of $u\tau$ (0.27 m at a 4.5 m/s
walk). The spin is damped as $\omega \leftarrow \omega / (1 + \Delta
t/\tau_\omega)$, $\tau_\omega$ = 0.1 s. The servo sets velocity, not
position, so contacts solved after it keep the object out of walls and
the ground; held, its still and rest counters are reset every step, so
it never sleeps (it would otherwise need 48 still steps).

A release sets $v \leftarrow s\,\ell(\psi, \theta)$ with the command's
speed $s$ (the look unclamped). The app chooses $s$ from the object's
mass $m$ and the throw energy $E$ (`[carry]`):

$$s = \operatorname{clamp}\!\left(\sqrt{2E/m},\ s_{min},\ s_{max}\right),$$

6000 J, 3 m/s and 20 m/s by default: 30 kg and less fly at 20 m/s,
100 kg at 11 m/s, 1.33 t and more at 3 m/s. The hold distance is
$d = \text{gap} + \tfrac12 \max(\text{size})$ of the object's solid
bounds.

The presentation shift the renderer draws the carried object moved by is
$t_{cam} - t_{world}$: the target for the camera's position and look now
less the target the world's last step drove to (zero once the world has
caught up with the player; at most 4 m, otherwise none).

## Impacts for sound

For a contact between sample owner $a$ (arm $r_a$) and $b$ (arm $r_b$,
zero for the world) with normal $n$ out of $b$, the approach speed before
the solver runs is

$$v_\perp = -\big((v_a + \omega_a \times r_a) - (v_b + \omega_b \times r_b)\big)\cdot n .$$

Contacts with $v_\perp \ge$ `IMPACT_SPEED` = 1 m/s are reported to the
world's presentation observer, the largest per body per step, at
$x_a + r_a$ with the world material $0.03$ m behind the face
(`ObjectPhysics::note_impacts`). Nothing in the step reads the report.

## Constants

| Constant | Value | Where |
|---|---|---|
| `PHYSICS_DT` | 1/120 s | `physics.rs` |
| `SOLVER_ITERATIONS` | 8 | `physics.rs` |
| `SLOP_M` | 0.25 voxel = 1/64 m | `physics/solver.rs` |
| `PUSH_OUT` | 0.8 | `physics/solver.rs` |
| `MAX_PUSH_M` | 2 voxels = 0.125 m | `physics/solver.rs` |
| `BOUNCE_MIN_SPEED` | 0.6 m/s | `physics/solver.rs` |
| `WARM_NORMAL_DOT` | 0.9 | `physics/solver.rs` |
| `EXIT_SEARCH` | 3 voxels | `physics/contacts.rs` |
| `SLEEP_LINEAR`, `SLEEP_ANGULAR` | 0.12 m/s, 0.25 rad/s | `physics.rs` |
| `DEFAULT_SLEEP_STEPS` (`sleep_after`) | 48 steps (0.4 s) | `physics.rs` |
| `DEFAULT_WARM_START` (`warm_start`) | 1.0 | `physics.rs` |
| `SUPPORT_CHECK_STEPS` | 30 (0.25 s), staggered by serial | `physics.rs` |
| broad phase cell `CELL_M`, key bits | 1 m, 21 per axis | `physics/broad.rs` |
| box-box `EDGE_BIAS`, `MAX_POINTS` | 0.95, 4 | `physics/box_box.rs` |
| reduction `KEEP` | 4 per normal | `physics/reduce.rs` |
| `MIN_BATCH_CONTACTS`, `BATCHES_PER_THREAD` | 128, 4 | `physics/islands.rs` |
| `MIN_RUN`, `RUNS_PER_THREAD` | 16 bodies, 4 | `physics/narrow.rs` |
| `MAX_ANGULAR` | 40 rad/s | `physics.rs` |
| `LINEAR_DAMPING`, `CONTACT_ANGULAR_DAMPING` | 0.05 /s, 2 /s | `physics.rs` |
| `DEFAULT_FALL_LIMIT_Y` | −4096 m (world y) | `physics.rs` |
| defaults: gravity, $e$, $\mu$ (for materials that set none), `stamp_after` | −9.81, 0.2, 0.6, 600 steps | `physics.rs` |
| per-material $\mu$, $e$ | `MaterialPhysics::friction`, `restitution` | `destruct/material.rs`, `materials.toml` |
| pacer: steps per frame $N$, backlog $B$ | 12, 120 steps | `clock.rs` |
| `MAX_OBJECTS` | 4,096 (16,384 under the bench-only `bench-objects` feature) | `object.rs` |
| `DEFAULT_STAMPS_PER_STEP` | 64 stamps proposed per step at most, lowest serials first | `object/physics.rs` |
| `OBJECT_GRID` | 64 voxels (4 m) | `object.rs` |
| `MAX_OBJECT_CHUNKS`, `MAX_OBJECT_VOXELS` | 4 chunks, 256 voxels (16 m) per axis | `object.rs` |
| `MAX_OBJECT_PARTS` | 1,024 further chunk tables for all objects | `object.rs` |
| `MAX_SURFACE_SAMPLES` | 256 per chunk, at most `MAX_LARGE_SURFACE_SAMPLES` 1,024 | `object.rs` |
| densities | per material, `MaterialPhysics::density` | `destruct/material.rs`, `materials.rs` |
| `MAX_GPU_OBJECTS` | 4,096 | `gpu_world/objects.rs` |
| object grid | about 8 cells and at most 32 listings per object, 64 cells a side, 32,768 cells; the GPU's mover grid: boxes + 0.25 m, 8 listings | `object/cull.rs`, `gpu_world/object_grid.rs` |
| `GpuObject` size | 272 bytes | `gpu_world/objects.rs` |

## Tests

In `crates/lithium-core/src/object/tests.rs`, `object/physics_tests.rs`
and `object/physics/tests.rs`, headless.

| Test | Checks |
|---|---|
| `cut_object_holds_exactly_the_removed_voxels` | the cut moves exactly the region's solid voxels |
| `stamping_an_unmoved_object_restores_the_world` | cut then stamp is the identity |
| `stamping_a_turned_object_keeps_its_volume` | rotated stamp writes 97 % to 103 % of the voxels |
| `a_dropped_object_comes_to_rest_on_the_ground` | two balls (one turned and spinning) sleep within 5 s with their bottom within 1.5 voxels of the ground |
| `physics_is_deterministic` | two runs of 200 updates give identical states |
| `resting_objects_are_stamped_back` | an object asleep past `stamp_after` is stamped once, adding at least 90 % of its voxels |
| `physics_step_counts_do_not_depend_on_frame_rate` | 600 steps paced at 30, 60 and 144 fps give the same stamp and the same voxels |
| `undoing_a_cut_deletes_the_object_and_redo_recreates_it` | history round trip |
| `an_unmoved_object_traces_like_the_world_it_was_cut_from` | object hits equal the world's hits before the cut |
| `a_turned_object_traces_like_a_brute_force_march` | the transformed DDA against a brute-force march |
| `objects_survive_a_save_round_trip` | state, sleep flag and voxels survive a save |
| `rest_counters_round_trip_live_and_parked` (`save/tests_rest.rs`) | still and rest steps, live and parked, survive a save and move the state hash |
| `warm_starts_round_trip_and_move_the_hash` (`save/tests_rest.rs`) | the contact warm starts survive a save in key order; an object's entries move the state hash, a gone object's never; a world without objects hashes as before whatever the cache holds |
| `a_cut_object_hops_out_of_its_crater_and_lands` | an end-to-end cut: flies up, lands beside the crater, sleeps |
| `a_held_object_reaches_its_target_and_never_sleeps` (`object/carry_tests.rs`) | held 10 s: within 1 cm of the target, awake, no stamp proposed, the presentation target recorded |
| `the_ground_stops_a_held_object` | held at a point inside the ground, it rests on it |
| `a_release_throws_or_drops` | a drop falls straight down from rest; a throw at 8 m/s flies off |
| `holds_on_missing_objects_do_nothing`, `the_drive_is_bounded`, `the_settings_refuse_heavy_and_large_objects` | the edges: a missing serial, the acceleration cap and the gravity term, the limits and the throw speed |
| `a_recorded_carry_throw_and_drop_replay_bit_identically` (`lithium-entity/src/system/carry_tests.rs`) | a player picks a stone up, walks, looks down and up, throws it, picks it up and drops it; a second run and a replay of the log agree step by step |
| `a_carry_survives_a_save` | the player's hold survives the entity save section |
| `warm_starting_reduces_resting_jitter` | warm starting at least halves a resting box's RMS speed and cuts a stack's tenfold |
| `resting_contacts_are_cached_until_sleep` | resting contacts are cached under their keys; a sleeping object's leave the cache |
| `a_stack_of_boxes_stands_and_sleeps` | three stacked boxes stay put, each resting on the one below, and sleep |
| `objects_collide_with_each_other` | two balls thrown at each other bounce apart |
| `pair_contacts_do_not_depend_on_slots` | the same objects in swapped slots end bit-identical |
| `sleeping_objects_wake_when_hit_or_unsupported` | the top box falls when the bottom is removed; a thrown ball knocks a sleeping box along |
| `objects_block_the_box_and_are_reported` (`sweep/tests.rs`) | a swept box stops at an object's face and reports it; with `objects: false` it passes |
| `a_box_lands_on_an_object_and_steps_onto_a_low_one` | a falling box lands on an object; a 0.25 m slab is climbed like a step |
| `impulses_move_and_wake_objects` | `apply_impulse` sets velocity and spin and wakes the object |
| `walking_into_an_object_pushes_it_and_standing_on_one_holds` (`lithium-entity/src/player/tests.rs`) | the walker shoves a wooden crate along; with `push_n` 0 a column holds it back; it stands on the column |
| `a_box_slides_on_a_slick_slope_and_holds_on_stone` (`physics/material_tests.rs`) | under gravity tilted 20°, a stone box on stone moves under 2 mm after landing; on a slick floor (μ 0.05) and as a slick box on stone it slides over 2 m |
| `a_bouncy_pair_rebounds_higher_than_the_default` | dropped 1 m, a box with restitution 0.8 rebounds over 0.4 m off stone (stone: under 0.1 m), the same off a bouncy floor |
| `contact_coefficients_combine_two_materials` | geometric mean (exact when equal), maximum, settings fill unset materials |
| `terrain_edits_wake_objects` (`physics/edit_tests.rs`) | digging the ground from under a sleeping box wakes it at its next support check and it falls into the hole |
| `far_terrain_edits_leave_sleepers_asleep` | edits a metre away on the same chunk leave a sleeper asleep, bit for bit, still counting rest steps |
| `two_runs_give_identical_states` | a tumbling pile with a terrain edit under it, run twice, ends bit-identical |
| `one_and_many_threads_give_identical_states` | eight piles of boxes and balls stepped on a 1-thread and a 4-thread pool end bit-identical |
| `stacked_boxes_touch_at_four_corners`, `separated_boxes_do_not_touch`, `crossed_edges_touch_at_one_point`, `a_tilted_box_keeps_at_most_four_points` (`physics/box_box_tests.rs`) | the box-box test: four corner points midway between faces, apart on face and edge axes, one point between crossed edges, at most four points |
| `an_awake_object_past_the_window_freezes_until_the_window_reaches_it`, `object_below_every_window_freezes` (`object/physics_tests.rs`) | an object dropped past the window is frozen (parked with its state), and when the window reaches it falls, lands on level 0 ground and sleeps; one below every window freezes and is never deleted |
| `a_body_at_the_edge_of_a_world_without_a_base_lands_and_sleeps` (`object/physics_tests.rs`) | without a chunk base, a ball dropped 0.4 m inside the window's edge sleeps on the ground (chunks past the edge read as air); one whose centre is past the edge is frozen and parked |
| `far_frozen_objects_release_their_slots` | 300 sleeping objects outside the level 0 window are parked, a cut near the camera succeeds, a save keeps all 300, returning restores them exactly with the same state hash; stamp, spawn and despawn by serial see parked objects |

The GPU object path is checked by the ignored GPU-vs-CPU trace test and by
`--beam-check --demo objects=16` (identical hits) and
`--demo objects=32 --bench`.

## Buoyancy and drag

The force hook (`ObjectPhysics::forces`,
`crates/lithium-core/src/object/physics/forces.rs`) registers wind drag
(`crates/lithium-core/src/object/drag.rs`, [wind-math.md §11](wind-math.md#11-object-drag))
and the water forces (`object/buoyancy.rs`, `WaterForces`; see
[water-math.md §16](water-math.md#16-buoyancy-drag-and-flow): lattice cells of
solid voxels, 4 height samples per cell, still water as well as the sea's
drawn surface, drag against its orbital velocity and heave damping). The
hook sums a wrench $(\mathbf F, \boldsymbol\tau)$ per awake body and applies, after gravity
and before contacts,

$$
\mathbf v \mathrel{+}= \frac{h}{M}\,\mathbf F,\qquad
\boldsymbol\omega \mathrel{+}= h\,R\,I_{\text{local}}^{-1}R^{\mathsf T}\boldsymbol\tau ,
$$

with the forces evaluated against the world at the start of the step.

Buoyancy needs submerged volume. With interior lattice points $\mathbf y_k$
(for example 4x4x4 over the solid bounds, kept only where solid), each
carrying volume share $V_k$ with $\sum_k V_k = M/\rho_{\text{solid}}$, and
water fill fraction $\phi(\mathbf x)\in[0,1]$ of the level 0 voxel at
$\mathbf x$ (see [water-math.md](water-math.md)):

$$
V_{\text{sub}} = \sum_k V_k\,\phi(\mathbf x_k),\qquad
\mathbf x_k = \mathbf p + R\,\mathbf y_k,
$$

$$
\mathbf F_b = \rho_w\,|g|\,V_{\text{sub}}\,\hat{\mathbf y},\qquad
\mathbf c_{\text{sub}} = \frac{\sum_k V_k\phi(\mathbf x_k)\,\mathbf x_k}{V_{\text{sub}}},\qquad
\boldsymbol\tau_b = (\mathbf c_{\text{sub}} - \mathbf p)\times\mathbf F_b ,
$$

the discrete form of $\mathbf F_b = \rho_w|g|\int_{\Omega\cap\text{water}}dV\,\hat{\mathbf y}$.
Applied as impulses $h\mathbf F_b$ and $h\,I_w^{-1}\boldsymbol\tau_b$
each step, with water drag

$$
\mathbf F_d = -\tfrac12\,\rho_w\,C_d\,A_{\text{sub}}\,\lVert\mathbf v\rVert\,\mathbf v ,
$$

and wind drag from the shared wind field $\mathbf w$
($\rho_{\text{air}}\approx1.2$ kg/m³):

$$
\mathbf F_{\text{wind}} = \tfrac12\,\rho_{\text{air}}\,C_d\,A_\perp\,\lVert\mathbf w - \mathbf v\rVert\,(\mathbf w - \mathbf v).
$$

An object floats when $\rho_w V_{\text{total}} > M$, i.e. mean density
below $\rho_w = 1000$ kg/m³: wood does, stone does not. The lattice has
at most 4x4x4 cells with 4 height samples each, so the cost per object is
bounded. How the water reads and reacts to objects is in
[objects-physics.md](objects-physics.md#buoyancy-and-drag-in-water-and-wind).

## Read next

- [objects-physics.md](objects-physics.md): the design and lifecycle.
- [traversal-math.md](traversal-math.md): `trace_chunk` and the slab test.
- [world-model-math.md](world-model-math.md): bricks, chunks and pools that hold object voxels.
- [destruction-math.md](destruction-math.md): where debris comes from.
- [water-math.md](water-math.md): the fill level buoyancy reads.
- [README.md](README.md): all systems.
