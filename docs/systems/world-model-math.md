# World model: the maths

Bit layouts, index arithmetic, toroidal addressing, window geometry,
downsample rules and the memory model behind [world-model.md](world-model.md).

Paths are relative to the repository root; shader files such as
`common.wgsl` and `trace.wgsl` are in `crates/lithium-render/shaders/`.

## Notation

| Symbol | Meaning | Code |
|---|---|---|
| $L$ | level (LOD) index, $0 \le L < 8$ | `Level::lod`, `MAX_LEVELS` (`consts.rs`) |
| $s_L$ | voxels per metre at level $L$, $16 / 2^L$ | `voxels_per_m` (`coords.rs`) |
| $h_L$ | voxel edge in metres, $2^L / 16$ | `voxel_size_m` (`coords.rs`) |
| $\mathbf v$ | integer voxel coordinate at a level, $\in \mathbb Z^3$ | `IVec3` |
| $\mathbf c,\ \mathbf b,\ \mathbf u$ | chunk, brick-in-chunk, voxel-in-brick | `split_voxel` (`coords.rs`) |
| $i$ | linear index in an $8^3$ grid, $0 \le i < 512$ | `brick_index` (`consts.rs`) |
| $W_z$ | occupancy word of slice $z$ (64 bits) | `Brick::occupancy[z]` |
| $\mathbf D$ | window size in chunks, default $(31, 31, 31)$ (`LevelConfig::cubes`) | `Level::dims` |
| $\mathbf O$ | window origin (min chunk) | `Level::origin` |
| $\mathbf C$ | the camera's chunk at a level | `world_to_chunk(camera, lod)` |
| $r_L$ | trace distance of level $L$ | `Level::max_trace_distance` |
| $S(\mathbf v),\ M(\mathbf v)$ | solid flag, material id of a voxel | `get_voxel` |
| $a \gg k$ | arithmetic right shift ($\lfloor a / 2^k \rfloor$) | `>>` on `i32` |
| $a \bmod n$ | Euclidean remainder, always in $[0, n)$ | `rem_euclid` |

## 1. Units and level scale

A level 0 voxel is $1/16$ m. Level $L$ voxel $\mathbf v$ covers the world
box

$$
\big[\,\mathbf v\,h_L,\ (\mathbf v + 1)\,h_L\big), \qquad h_L = \frac{2^L}{16}\ \text{m}.
$$

World point $\mathbf p$ lies in voxel $\lfloor s_L \mathbf p \rfloor$
(`world_to_voxel`, `coords.rs`). A chunk is $64$ voxels, so its edge is
$4 \cdot 2^L$ m (`chunk_size_m`, `coords.rs`). The voxel containing
level $L$ voxel $\mathbf v$ at the coarser level $L + k$ is

$$
\mathbf v^{(L+k)} = \mathbf v \gg k \qquad (\texttt{voxel\_to\_coarser},\ \texttt{coords.rs}).
$$

**The world's edge.** With the window reach
$M = 96 \cdot 64 \cdot 2^{7}$ level 0 voxels (a window axis of at most
96 chunks at the coarsest of eight levels, `WORLD_LIMIT_MARGIN_VOXELS`),
every key stays in `i32` while

$$
16\,\ell + 2M < 2^{31} - 1, \qquad \ell = \texttt{WORLD\_LIMIT\_M} = 1.34 \times 10^{8}\ \text{m},
$$

which holds with about 119 km to spare ($2^{31}/16 = 134{,}217{,}728$ m;
$2M/16 = 98{,}304$ m). Positions are clamped to $|p_i| \le \ell$
(`clamp_to_world`, `coords.rs`) or refused past it.

**Anchored positions.** A position kept or
computed in `f32` is an integer level 0 voxel anchor $\mathbf a$ plus an
`f32` offset $\mathbf q$: $\mathbf p = \mathbf a / 16 + \mathbf q$. The
anchor is the nearest point of the lattice $\Lambda = 16384\,\mathbb Z^3$
(1,024 m, `ANCHOR_LATTICE_VOXELS`):

$$
\mathbf a(\mathbf p) = 16384 \cdot \operatorname{round}\!\big(\mathbf p / 1024\ \text{m}\big)
\quad (\texttt{lattice\_anchor}),\qquad
\mathbf a(\mathbf v) = 16384 \left\lfloor \frac{\mathbf v + 8192}{16384} \right\rfloor
\quad (\texttt{lattice\_anchor\_voxel}),
$$

so $|\mathbf q| \le 512$ m and its `f32` step is at most $2^{-15}$ m
(30 µm) anywhere in the world. Three properties carry the design:

- $\mathbf a = 0$ for $|p_i| < 512$ m: there $\mathbf q = \mathbf p$ and
  every formula runs the same `f32` operations as before anchoring, so
  frames and simulation hashes at the spawn are unchanged.
- $16384 = 2^{14}$ is a whole number of chunks at every level (the
  coarsest chunk of eight levels is $2^{13}$ voxels) and of water blocks
  ($4 \cdot c_v$ voxels for cell sizes $c_v \in \{2, 4, 8\}$), so an
  anchor converts to chunks, voxels at any level and water blocks by
  exact shifts and divisions.
- Two anchors differ by whole lattice steps, so moving a value between
  frames ($\mathbf q' = \mathbf q + (\mathbf a - \mathbf a')/16$) is exact
  up to one rounding of the sum; a scene translated by a lattice vector
  computes bit for bit what it computes at the origin (tests
  `water_far`, `lithium-audio/tests/far.rs`).

## 2. Index arithmetic

**Linear index** in any $8^3$ grid (voxels in a brick, bricks in a chunk),
x fastest:

$$
i(x, y, z) = x + 8y + 64z, \qquad
x = i \,\&\, 7,\quad y = (i \gg 3) \,\&\, 7,\quad z = i \gg 6 .
$$

`brick_index` and its inverse `brick_coord` are at `consts.rs` and
`consts.rs`; the round trip is tested by `index_roundtrip`. The $64^3$
chunk scratch buffer used by the generator has the same convention with a
wider stride, $x + 64y + 4096z$ (`chunk_voxel_index`, `consts.rs`).

**Decomposition** of a level voxel coordinate, per axis, with arithmetic
shifts:

$$
\mathbf c = \mathbf v \gg 6, \qquad
\mathbf b = (\mathbf v \gg 3) \,\&\, 7, \qquad
\mathbf u = \mathbf v \,\&\, 7,
\qquad
\mathbf v = 64\,\mathbf c + 8\,\mathbf b + \mathbf u .
$$

On two's complement integers $a \gg k = \lfloor a / 2^k \rfloor$ and
$a \,\&\, (2^k - 1) = a \bmod 2^k$, so the split is floor division with a
non-negative remainder for every sign. Example: $v = -1$ gives
$c = -1,\ b = 7,\ u = 7$, and $-1 = 64(-1) + 8 \cdot 7 + 7$. Truncating
division would give $c = 0$ and put voxel $-1$ in the wrong chunk. Tested
by `floor_semantics_for_negatives` (`coords.rs`), including the round
trip over $[-200, 200)$.

A **global brick coordinate** at a level is $\mathbf g = \mathbf v \gg 3$;
its chunk is $\mathbf g \gg 3$ and its brick index in that chunk is
$i(\mathbf g \,\&\, 7)$. Propagation works in these coordinates (§8).

## 3. Occupancy masks

**Bit layout.** Bit $i$ of a brick's 512-bit mask is voxel $i$:

$$
\text{word } w = i \gg 6 = z, \qquad \text{bit } (i \,\&\, 63) = 8y + x .
$$

So word $z$ is the whole $8 \times 8$ slice at height $z$, row $y$ in byte
$y$, column $x$ in bit $x$ of that byte. `brick.rs`, checked by
`get_set_and_mask` (`occupancy[3] == 1 << (2*8 + 1)` for voxel $(1,2,3)$).

**On the GPU** WGSL has no `u64`, so a word is a `vec2<u32>` with `.x` the
low 32 bits (rows $y = 0..3$) and `.y` the high 32 bits (rows $4..7$),
which matches the little-endian `u64` bytes (`common.wgsl`).
The bit test (`word_bit`, `trace.wgsl`):

$$
\text{solid}(i) = \Big(\big(b < 32\ ?\ W.x : W.y\big) \gg (b \,\&\, 31)\Big) \,\&\, 1,
\qquad b = i \,\&\, 63 .
$$

**Material bytes** are four per `u32` on the GPU, little endian
(`trace.wgsl`):

$$
M(i) = \big(V[i \gg 2] \gg 8\,(i \,\&\, 3)\big) \,\&\, \texttt{0xFF}.
$$

**Whole-mask predicates** (`brick.rs`), one pass over 8 words:

$$
\text{count} = \sum_{z=0}^{7} \operatorname{popcount}(W_z), \qquad
\text{empty} \iff \forall z: W_z = 0, \qquad
\text{full} \iff \forall z: W_z = 2^{64} - 1 .
$$

A brick is *uniform* iff it is full and all 512 bytes are equal
(`is_uniform`, `brick.rs`); the full test is the cheap early out.
`ChunkData` has the same predicates over bricks (`chunk.rs`).

**Skip by mask.** The brick DDA tests the chunk's brick mask bit before it
reads the brick reference (`trace.wgsl`, `raycast/walk.rs`): an empty
brick costs one bit test and no memory read beyond the mask word.

**Box queries** (the beam pre-pass, `slice_mask` at `beam.wgsl`).
For an inclusive box $[x_0, x_1] \times [y_0, y_1]$ in one slice:

$$
m_x = (\texttt{0xFF} \gg (7 - x_1 + x_0)) \ll x_0
\quad\text{(a run of } x_1 - x_0 + 1 \text{ ones from bit } x_0\text{)},
$$

$$
\text{rows} = m_x \times \texttt{0x01010101}
\quad\text{(the byte copied into all four rows of a 32-bit half)},
$$

and each half $h \in \{0, 1\}$ (rows $4h..4h+3$) keeps bytes
$[a_h, b_h)$ with $a_h = \operatorname{clamp}(y_0 - 4h, 0, 4)$ and
$b_h = \operatorname{clamp}(y_1 + 1 - 4h, 0, 4)$:

$$
\text{mask}_h = \text{rows} \,\&\, \big((2^{8(b_h - a_h)} - 1) \ll 8a_h\big).
$$

The box $[x_0,x_1]\times[y_0,y_1]\times[z_0,z_1]$ holds a solid voxel iff
$\bigvee_{z = z_0}^{z_1} (W_z \,\&\, \text{mask}) \ne 0$
(`beam_brick_blocked`, `beam.wgsl`). All eight words are loaded with a
fixed trip count and selected by $z$, so the loads issue together; that
made the pre-pass 4x cheaper.

**Octant masks (not used).** A $4^3$ octant $(o_x, o_y, o_z) \in \{0,1\}^3$
of a brick is the words $z \in [4o_z, 4o_z + 3]$ masked with
$\texttt{0x0F0F0F0F} \ll (4o_x + 32 o_y)$. Coalesced skipping of empty
octants in the brick and voxel DDAs was measured and rejected:
primary $-2\,\%$, lighting $+8\,\%$ (mask reduction at every entry, a DDA
restart per skip, more registers).

## 4. Reference encodings

A `BrickRef` or `ChunkRef` is a `u32` decoded in this order
(`refs.rs`):

| Test (in order) | Kind |
|---|---|
| $r = \texttt{0xFFFF\_FFFF}$ | empty |
| $r = \texttt{0xFFFF\_FFFE}$ (chunks only) | unloaded |
| $r \,\&\, 2^{31} \ne 0$ | uniform, material $r \,\&\, \texttt{0xFF}$ |
| otherwise | pool index $r < 2^{31}$ |

The sentinels also have bit 31 set, so the order matters. The GPU tests
`cref < REF_UNLOADED` before the uniform flag (`trace.wgsl`). The beam
pre-pass uses the shared bit on purpose: an unloaded (non-coarsest) chunk
and a uniform chunk both count as "may be solid" (`beam.wgsl`).
`uniform(0)` returns `EMPTY` (`refs.rs`), so "uniform
air" cannot exist. Tested by `encodings` (`refs.rs`).

Invariants:

$$
\text{chunk mask bit } i = 1 \iff \texttt{bricks}[i] \ne \texttt{EMPTY}
\qquad (\texttt{chunk.rs}),
$$

$$
\text{brick mask bit } i = 1 \iff \texttt{voxels}[i] \ne 0
\qquad (\texttt{brick.rs}).
$$

## 5. Toroidal addressing

The slot of chunk $\mathbf c$ in a level table (`Level::slot_of`,
`level.rs`):

$$
\mathbf w = \mathbf c \bmod \mathbf D, \qquad
\text{slot}(\mathbf c) = w_x + w_y D_x + w_z D_x D_y .
$$

**Bijection.** The window is $[\mathbf O, \mathbf O + \mathbf D)$. On each
axis $c \mapsto c \bmod D$ is a bijection from any $D$ consecutive integers
onto $[0, D)$, and the flattening is a bijection from
$[0,D_x)\times[0,D_y)\times[0,D_z)$ onto $[0, D_xD_yD_z)$. So every window
chunk has its own slot whatever $\mathbf O$ is, and chunks one window apart
share a slot (`toroidal_slots_are_a_bijection`, `level.rs`).

**Recentring.** The window origin for camera chunk $\mathbf C$ is
(`origin_for_center`, `level.rs`)

$$
\mathbf O = \mathbf C - \lfloor \mathbf D / 2 \rfloor .
$$

Moving the origin by $\boldsymbol\Delta$ keeps
$K = \prod_a \max(D_a - |\Delta_a|, 0)$ chunks; $N - K$ are invalidated and
the same number required, with $N = D_xD_yD_z$. Because slots do not depend
on $\mathbf O$, each required chunk lands in a slot just vacated
(`moving_one_chunk_invalidates_one_slab`,
`recenter_across_negative_coordinates`). Work per move is
$O(D_yD_z + (N - K))$: `recenter_into` (`level.rs`) walks the rows of the
old and new windows and reports a row whole only if it left (entered),
otherwise just its ends along $x$ (scanning both windows would be
$O(N)$), and nothing when the window did not move.

**GPU form without `%`** (`toroidal_slot`, `trace.wgsl`). The shader
walks level-local cells $\boldsymbol\ell \in [0, \mathbf D)$ with
$\mathbf c = \mathbf O + \boldsymbol\ell$. With
$\mathbf m = \mathbf O \bmod \mathbf D$ precomputed on the CPU
(`LevelInfo.origin_mod`, `gpu_world.rs`),

$$
(\mathbf O + \boldsymbol\ell) \bmod \mathbf D = (\mathbf m + \boldsymbol\ell) \bmod \mathbf D,
\qquad \mathbf m + \boldsymbol\ell \in [0, 2\mathbf D - 1),
$$

so one conditional subtract of $\mathbf D$ per axis replaces the
remainder, which keeps a long signed-remainder sequence out of the chunk
loop (primary trace cost 2.51 to 1.93 ms at the default view).

## 6. Window geometry and trace distances

Level $L$'s window spans $\mathbf D \cdot 4 \cdot 2^L$ m: a $124$ m cube
at $L = 0$ by default ($\mathbf D = (31, 31, 31)$, `LevelConfig::cubes`).
The camera
sits in the chunk at index $\lfloor D/2 \rfloor$ of each axis.

**Inscribed distance** (`LevelConfig::inscribed_distance`).
In chunk units relative to $O$, the camera coordinate is
$u \in [\lfloor D/2 \rfloor, \lfloor D/2 \rfloor + 1)$. Its distance to
the low face is $u \ge \lfloor D/2 \rfloor$ and to the high face is
$D - u > D - \lfloor D/2 \rfloor - 1$. The smaller guarantee is
$\min(\lfloor D/2 \rfloor, D - \lfloor D/2 \rfloor - 1) = \lfloor (D-1)/2 \rfloor$
(for even $D$, $D/2 - 1$; for odd $D$, $(D-1)/2$, both faces alike), so a
sphere of radius

$$
r_L = \Big\lfloor \frac{\min(D_x, D_z) - 1}{2} \Big\rfloor \cdot 4 \cdot 2^L\ \text{m}
$$

stays inside the window horizontally for every camera position, and in a
cube ($D_x = D_y = D_z$) on every axis. With $D = 31$ or $32$:
$r_L = 15 \cdot 4 \cdot 2^L = 60 \cdot 2^L$ m, which gives 60, 120, 240
m (480 and 960 m for the finer levels of five and six). Tested by
`defaults_match_architecture` and `cube_levels`.

**The distance rule (cubes).** A primary ray from the camera at
parameter $t$ is at Euclidean distance $t$ from it, inside the sphere of
every level with $r_L \ge t$ and so inside its window. The level it
reads is therefore

$$
\ell(t) = \min\{L : r_L \ge t\},
$$

a function of $t$ alone, the same in every direction ($r_{N-1} = \infty$:
the coarsest level takes every $t$ beyond $r_{N-2}$ and ends where the
ray leaves its window, $\lfloor D/2 \rfloor$ to $D - \lfloor D/2 \rfloor$
chunks along each axis, 480-512 m with four levels and 1,920-2,048 m with
the default six, the same on $x$, $y$
and $z$). The rule is Euclidean rather than Chebyshev ($\max_i |x_i|$, the
cube itself): the tracer's $t$ is Euclidean already, and a Chebyshev
level would reach $\sqrt 3$ times further along a cube's diagonals than
along its axes, which is the direction dependence this removes. Tested by
`raycast::tests_iso::cube_levels_depend_on_distance_only` (8 cameras,
16,000 random directions and distances).

**Same angular voxel size at every handover.** At the end of level $L$ a
voxel subtends

$$
\theta = \frac{h_L}{r_L} = \frac{2^L/16}{60 \cdot 2^L} = \frac{1}{960}\ \text{rad},
$$

independent of $L$. A 1080-pixel-tall image with the default 70 degree
vertical field of view (`crates/lithium-render/src/camera.rs`) has
$2\tan(35^\circ)/1080 \approx 1.30 \times 10^{-3}$ rad per pixel at the
centre, so a voxel at the handover is about 0.8 pixels.

## 7. Downsample rules

Children of coarse voxel $\mathbf V$ are $2\mathbf V + \mathbf k$ for
$\mathbf k \in \{0,1\}^3$, ordered by $o(\mathbf k) = k_x + 2k_y + 4k_z$
(`octant`, `lod.rs`). Write $n_m(\mathbf V)$ for the number of children
with material $m$.

**Any-rule** (`lod.rs`):

$$
S_{L+1}(\mathbf V) = \bigvee_{\mathbf k} S_L(2\mathbf V + \mathbf k),
$$

$$
M_{L+1}(\mathbf V) = \operatorname*{arg\,max}_{m \ne 0}\ n_m(\mathbf V),
\quad \text{ties to the material whose first child has the smallest } o(\mathbf k)
$$

(`majority_material`, `lod.rs`; strict `>` keeps the earlier material,
tested by `majority_rule`). By induction over levels,

$$
S_{L+j}(\mathbf V) = \bigvee_{\mathbf k \in [0, 2^j)^3} S_L(2^j \mathbf V + \mathbf k),
$$

so every solid fine voxel lies inside a solid coarse voxel: coarse
geometry contains fine geometry. This is the "fatter coarse geometry" that
forces the secondary-ray rule in [traversal.md](traversal.md#6-secondary-rays-start-at-the-hits-level).
Tested voxel by voxel over whole windows by `any_rule_downsample`
(`lod.rs`) and `edits_propagate_to_every_coarser_level`
(`lod.rs`).

**Majority rule (not used):**

$$
S_{L+1}(\mathbf V) = \Big[\textstyle\sum_{\mathbf k} S_L(2\mathbf V + \mathbf k) \ge 4\Big].
$$

A vertical grass blade one voxel wide occupies at most 2 of the 8 children
of any coarse voxel it passes through, so under this rule it vanishes
already at level 1. Under the any-rule it survives at every level, twice as
thick per level.

**Fast paths** (`coarse_brick`, `lod.rs`; `build_coarse_chunk`,
`lod.rs`): eight empty child bricks give `EMPTY`; eight identical
uniform child bricks give that uniform reference; a uniform child brick
fills its $4^3$ octant directly; a uniform child chunk gives 64 uniform
coarse bricks; an empty child chunk leaves its octant air. Results are
re-classified, so a coarse brick that came out full and single-material is
stored uniform. Tested by `uniform_and_empty_fast_paths`.

**Liquid rule** (`coarse_material`, `lod.rs`; tested by `the_liquid_rule`).
Let $n_s$ be the number of solid non-liquid children and $n_w$ the number
of liquid children (materials with the `liquid` flag):

$$
\text{coarse}(\mathbf V) =
\begin{cases}
\text{solid} & n_s \ge 1 \\
\text{liquid} & n_s = 0,\ n_w \ge 4 \\
\text{air} & \text{otherwise.}
\end{cases}
$$

The plain any-rule would make a coarse lake surface rise by up to one
coarse voxel, $h_3 = 50$ cm. With the threshold of 4 a flat water surface
moves by at most half a coarse voxel. A solid coarse voxel takes the
most frequent material among the non-liquid children, a liquid one the
most frequent liquid. Without liquid children the rule is the plain
any-rule above.

## 8. Propagation index maths

`propagate_changed` (`propagate.rs`) takes the set $G_0$ of level 0
global brick coordinates that changed. For each level $L \ge 1$:

$$
G'_L = \operatorname{dedup}\{\, \mathbf g \gg 1 : \mathbf g \in G_{L-1} \,\}
$$

(sorted by $z, y, x$). For each $\mathbf g \in G'_L$:

- coarse chunk $\mathbf g \gg 3$, brick index $i(\mathbf g \,\&\, 7)$;
- its 8 source bricks are $2\mathbf g + \mathbf k$ at level $L - 1$. They
  all lie in one fine chunk, because $2\mathbf g$ is even per axis, so
  $(2\mathbf g + 1) \gg 3 = (2\mathbf g) \gg 3 = \mathbf g \gg 2$; their
  base inside it is $(2\mathbf g) \,\&\, 7$ (`fine_refs`, `propagate.rs`);
- the brick is rebuilt with the any-rule and stored with `edit_brick`,
  which reports whether it changed. Only changed bricks enter $G_L$.

Classification (`coarse_source`, `propagate.rs`): nothing at this level
if the coarse chunk is outside its window (`Outside`); skip if the fine
chunk is outside the fine window or unloaded; if the
coarse chunk is unloaded, leave it to the streamer
in a world with a chunk base (`Derived`: it is derived from level 0 when
it loads, [editing-math.md §4.2](editing-math.md#42-coarse-chunks-derived-from-level-0))
and rebuild it whole with `downsample_region` in one without; otherwise
rebuild the brick.

**Cost.** $|G_L| \le |G'_L| \le |G_{L-1}|$, and for a surface edit
$|G'_L| \approx |G_{L-1}| / 4$ (a radius 2 m sphere: about 500 level 0
bricks, about 125 at level 1, `propagate.rs`). Each rebuilt brick
reads at most $8 \times 512$ child voxels. Equivalence with whole-chunk
rebuilding is tested by `brick_propagation_matches_whole_chunk_rebuild`
(`propagate.rs`): every voxel of three levels and the brick count
agree after a sphere, a cylinder and a box edit on random terrain.

## 9. Pools

`Pool<T>` (`pool.rs`) keeps a `Vec<T>` reserved to capacity and the free
slots below its length $n$ as a two-level bit set (`pool/free_set.rs`):
bit $i$ of word $\lfloor i/64 \rfloor$ is set iff slot $i$ is free, and
summary bit $w$ iff word $w$ is non-zero. A slot $i < n$ is live iff its
bit is clear. A hint $h$ keeps every summary word below $h$ zero: an
insert lowers it to the inserted slot's summary word, a pop starts there.

| Operation | Cost | Note |
|---|---|---|
| `alloc` | $O(1 + (s - h))$ word reads | pops the lowest free index ($s$: its summary word), else pushes at `len` |
| `free` | $O(1)$ | double free is a debug assert, ignored in release |
| `has_room(k)` | $O(1)$ | $\text{capacity} - \text{used} \ge k$ |
| `get` | $O(1)$ | invalid index is a programmer error |

The summary has $\lceil C/4096 \rceil$ words (597 for the default
2.44M brick pool), so even a cold pop reads a few kilobytes at most. A
min-heap would pay $O(\log F)$ sifts per allocation and per free; the
pop order is the same (`pops_in_the_order_of_a_min_heap`).
`len()` is the high-water mark: the GPU mirror uploads up to it, and
free slots hold stale data nothing references (`as_slice`). Tested by
`alloc_free_reuse` (lowest index reused first, `PoolFull` at capacity)
and `committing_the_reserve_changes_nothing_visible`.

**A packed insert.** `World::insert_packed` (`world/insert.rs`) checks
`has_room` for the chunk's $k$ pool refs and for one chunk, then
allocates the bricks in brick-index order $i = 0 \ldots 511$, so it
assigns exactly the indices $k$ successive allocations would, and a
failed insert changes nothing (it does not raise the high-water mark). Tested by
`insert_packed_takes_the_lowest_free_slots_in_brick_order`.

**Page commits.** A reserved page is first written by the copy into it;
at 4 KB pages that is one fault per $4096/576 \approx 7$ bricks, and each
fault (kernel entry plus zeroing) costs roughly a microsecond — several
times the 576-byte copy. Committing the
whole pool $P$ up front (`World::commit_brick_pool`) moves
$\lceil 576\,P / 4096 \rceil$ faults (344k for $P = 2\,443\,882$) to
loading, split over the work pool.

## 10. Dirty sets and upload runs

`DirtyTracker` (`dirty.rs`) holds `HashSet<u32>` for bricks and chunks
and, per level, one bit per table slot in `Vec<u64>` words:

$$
\text{mark}(L, s):\ \ B_L[s \gg 6] \mathrel{|}= 1 \ll (s \,\&\, 63).
$$

The mirror sorts the dirty indices (`sorted_bricks`, `dirty.rs`) and
cuts them into runs (`plan_runs`,
`crates/lithium-render/src/gpu_world/upload.rs`): consecutive sorted
indices $j_{n+1} - j_n \le 8$ (`RUN_GAP`, `gpu_world.rs`) join a run, and
the gap is filled with the current CPU contents (valid, because the CPU is
the source of truth). A run of $k$ entries costs $k \cdot \text{stride}$
bytes (576 per brick, 2112 per chunk) against the per-frame budget of
$64 \cdot 2^{20}$ bytes (`DEFAULT_UPLOAD_BUDGET`, `gpu_world.rs`).
A budget below one stride still writes one entry per table per frame,
so every pending item lands at $\ge 1$ entry per frame; budgets
of at least one stride plan exactly $\lfloor \text{left} / \text{stride}
\rfloor$ entries.
Runs also stop once the frame's upload has taken
`DEFAULT_UPLOAD_BUDGET_MS` (4 ms; checked after each run, so one run
always goes through): $T_{\text{upload}} \le 4\ \text{ms} + t_{\text{run}} +
t_{\text{tables}}$, where a run's time is its bytes over the write rate
plus the census and sway bookkeeping of its bricks.

## 11. Memory model

Per item:

$$
B_{\text{brick}} = \underbrace{8 \cdot 8}_{\text{mask}} + \underbrace{512}_{\text{materials}} = 576\ \text{B},
\qquad
B_{\text{chunk}} = 8 \cdot 8 + 4 \cdot 512 = 2112\ \text{B},
\qquad
B_{\text{slot}} = 4\ \text{B}.
$$

A mixed brick costs $576 / 512 = 1.125$ bytes per voxel; a uniform or
empty brick costs only its 4-byte reference.

**Chunk pool capacity** (`WorldConfig::chunk_capacity_with`). Only mixed
chunks take a pool entry, and a window column holds at most
`CHUNK_ROWS_PER_COLUMN` = 16 of them. With $m_0$ the level 0 simulation
margin in chunks and $m_L = 0$ for coarser levels,
$S = \sum_L (D_x + 2m_L)(D_z + 2m_L)\min(D_y, 16)$ and

$$
C_{\text{chunk}} = S + \lfloor S / 16 \rfloor + 64 + \texttt{MAX\_OBJECTS} + \texttt{MAX\_OBJECT\_PARTS}.
$$

**GPU world buffers** (buffer list in ARCHITECTURE §6.1). With $P$ pool
slots and $R$ receiving bricks (below):

| Buffer | Formula | At the defaults |
|---|---|---|
| `bricks` | $576\,(P + R)$ | 1,678 MiB ($P = 2\,443\,882$, $R = 610\,970$) |
| `chunks` | $2112\,C_{\text{chunk}}$ | - |
| `level_tables` | $4$ bytes per window slot, all levels | - |
| `attr_index` | $4\,(P + R)$ | - |
| `attr_pages` | $4 \cdot 2048 \cdot 4096$ (layers $\times$ words $\times$ pages) | 32 MiB |
| `materials` | $128 \cdot 256$ | 32 KiB |
| `objects` | $272 \cdot 4096$ (`MAX_GPU_OBJECTS`) | 1.06 MiB |
| `levels` uniform | `WorldUniform` | 960 B |

**Slots are fixed** (ARCHITECTURE §6.3, `gpu_world/slots.rs`). With the
pool's capacity $P$ and one storage binding's $K = \lfloor
\text{max\_binding} / 576 \rfloor$ slots (e.g., $3\,726\,449$ for a
2,047 MB binding limit), the mirror holds $P$ pool slots, $R = \min(\max(\lfloor P/4 \rfloor, 64), K
- P)$ receiving bricks and $\max(\lfloor P/2 \rfloor, 64)$ rest copies, allocated once. The pool
is the windows' worst case plus the reserve $r = 0.04$
(`WorldConfig::worst_brick_pool`):

$$P = \left\lceil \frac{1}{1 - r} \sum_L 64\, D_{x,L} D_{z,L}\, w_L \right\rceil, \qquad w_0 = 7.0,\; w_{1..4} = 4.2,\; w_{\ge 5} = 2.4$$

bricks a brick column (`WORST_BRICKS_PER_COLUMN_TENTHS`), level 0 with
its simulation margin: $P = 2\,443\,882$ at six 31-wide levels with a
10-chunk margin ($166\,464$ columns at level 0, $61\,504$ at each
coarser one), so $R = 610\,970$ and $P + R \le K$. Eight levels give
$P = 2.75$M, still inside one binding with $R = \lfloor P/4 \rfloor$.

**Volume versus surface.** Level $L + 1$ duplicates the volume under level
$L$'s footprint, a fraction $\sum_{j \ge 1} 8^{-j} < 1/7 \approx 14\,\%$.
That bound does not hold for surfaces. Level $L$'s window covers
$(4 D_x 2^L)(4 D_z 2^L)$ m$^2$ and one brick column covers
$(2^L / 2)^2$ m$^2$, so the number of brick columns per level is

$$
N_{\text{col}} = \frac{16\, D_x D_z\, 4^L}{4^L / 4} = 64\, D_x D_z = 61\,504
$$

for every $L$ at $D_x = D_z = 31$. A terrain surface crosses at least one
brick per column, so each level costs about the same number of surface
bricks regardless of its voxel size, before trees and caves. The
per-column weights $w_L$ above are the worst cases of that count.

**The edited store** keeps a level 0 chunk as its delta
([editing-math §4.1](editing-math.md#41-level-0-deltas-in-the-edited-store)):
$160 + 8|T| + \sum_b \text{payload}(e_b)$ bytes plus structure pages,
where a whole chunk costs $2112 + 576\,m$ ($m$ mixed bricks). The soft cap is $2^{30}$ bytes
(`DEFAULT_EDITED_STORE_CAP_BYTES`): about 4,000 chunks whose 512 bricks
are all `Full`, far more of real edits (a crater 2.4-2.9 KB a chunk,
snow 9.3 KB).

## 12. Constants

| Constant | Value | Rust | WGSL |
|---|---|---|---|
| `VOXELS_PER_METER` | 16 | `consts.rs` | `common.wgsl` |
| `BRICK_SIZE`, `BRICK_SHIFT` | 8, 3 | `consts.rs` | `common.wgsl` |
| `CHUNK_SIZE`, `CHUNK_SHIFT` | 64, 6 | `consts.rs` | `common.wgsl` |
| `MAX_LEVELS` | 8 | `consts.rs` | `common.wgsl` |
| `EMPTY` / `UNLOADED` / uniform flag | `0xFFFFFFFF` / `0xFFFFFFFE` / `0x80000000` | `refs.rs` | `common.wgsl` |
| `ATTR_NONE` | `0xFFFFFFFF` | `attr.rs` | `ATTR_NONE` in `common.wgsl` |
| `ATTR_PAGE_WORDS` | 2048 ($4 \times 512$) | `attr.rs` | `ATTR_PAGE_WORDS` in `common.wgsl` |
| `DEFAULT_ATTRIBUTE_PAGE_CAPACITY` | 4096 pages | `config.rs` | buffer size of `attr_pages` |
| `DEFAULT_BRICK_POOL_CAPACITY` | 2 500 000 | `config.rs` | - |
| `DEFAULT_UPLOAD_BUDGET_MS` | 4 ms | `gpu_world.rs` | - |
| `BrickMaterials::MAX` | 7 ids (8 bytes a slot) | `brick.rs` | - |
| `DEFAULT_WINDOW` | 31 (the cube side of every level) | `config.rs` | - |
| default trace distances | 60, 120, 240 m, the coarsest infinity | `LevelConfig::cubes` | sent as `1e30` for infinity |
| `CHUNK_ROWS_PER_COLUMN` | 16 (chunk pool entries per window column) | `config.rs` | - |
| `MAX_OBJECTS` | 4,096 | `object.rs` | - |
| `RUN_GAP` | 8 | `gpu_world.rs` | - |
| `DEFAULT_UPLOAD_BUDGET` | 64 MiB | `gpu_world.rs` | - |
| `DEFAULT_EDITED_STORE_CAP_BYTES` | $2^{30}$ (1 GiB) | `config.rs` | - |

Size assertions: `Brick` 576 and 64-aligned (`brick.rs`),
`ChunkData` 2112 (`chunk.rs`), `BrickRef` and `ChunkRef` 4
(`refs.rs`); `LevelInfo` and `WorldUniform` offsets in
`gpu_world.rs` test `uniform_layouts`.

## 13. Tests

All run headless with `cargo test --workspace`.

| Test | File | Pins down |
|---|---|---|
| `index_roundtrip` | `consts.rs` | linear index and inverse |
| `floor_semantics_for_negatives`, `world_voxel_conversions` | `coords.rs` | floor splits, metre conversions, level shifts |
| `get_set_and_mask`, `uniform_detection`, `rebuild_matches_incremental` | `brick.rs` | bit layout, mask invariant, uniform test |
| `occupancy_tracks_refs` | `chunk.rs` | brick mask invariant, uniform chunk |
| `encodings` | `refs.rs` | reference bit fields |
| `alloc_free_reuse` | `pool.rs` | lowest-free-first, `PoolFull` |
| `committing_the_reserve_changes_nothing_visible` | `pool.rs` | §9 page commits |
| `pops_in_the_order_of_a_min_heap` | `pool/free_set.rs` | §9 the bit-set free list |
| `toroidal_slots_are_a_bijection`, `center_is_in_the_middle`, `moving_one_chunk_invalidates_one_slab`, `recenter_across_negative_coordinates`, `recenter_matches_scanning_both_windows` | `level.rs` | §5 |
| `defaults_match_architecture`, `cube_levels` | `config.rs` | inscribed distances, defaults, every level count |
| `cube_levels_depend_on_distance_only`, `the_coarsest_cube_reaches_as_far_up_as_sideways` | `raycast/tests_iso.rs` | §6 the distance rule |
| `set_get_and_free_on_empty`, `uniform_brick_materialises_and_collapses`, `uniform_chunk_is_a_sentinel_and_materialises_on_edit`, `insert_packed_and_evict_return_pool_usage`, `insert_packed_takes_the_lowest_free_slots_in_brick_order`, `pool_exhaustion_is_an_error_not_a_leak`, `recenter_frees_chunks_that_leave`, `recenter_all_floors_negative_positions` | `world/tests.rs` | representation changes, no leaks |
| `majority_rule`, `any_rule_downsample`, `edits_propagate_to_every_coarser_level`, `uniform_and_empty_fast_paths` | `lod.rs` | §7 |
| `brick_propagation_matches_whole_chunk_rebuild` | `propagate.rs` | §8 |
| `mark_and_clear` | `dirty.rs` | §10 |
| `sparse_pages_keyed_by_coordinate` | `attr.rs` | §15 key order and chunk ranges |
| `pages_follow_coordinates_through_reallocation`, `pages_drop_when_bricks_empty_or_chunks_leave` | `attr/set.rs` | §15 page lifecycle, slot validation, capacity |
| `attribute_pages_follow_bricks_through_recycling` | `gpu_world/upload/tests.rs` | §15 upload order under a tiny budget |
| `gpu_reads_attribute_pages_through_attr_lookup` (GPU, ignored) | `crates/lithium-render/tests/gpu_attr.rs` | §15 readback through `attr_lookup` |
| `runs_merge_gaps_and_respect_budget` | `gpu_world/upload.rs` | run merging and budget |
| `golden_chunk_hashes`, `the_golden_set_covers_what_it_claims`, `config_hash_is_stable` | `crates/lithium-gen/tests/golden.rs` | §14 |
| `values_are_pinned_and_close_to_std` | `crates/lithium-gen/src/math/mod.rs` | §14: libm bits pinned |

## 14. Bit-exactness of generation

The generator is a function $G(\text{version}, \text{config}, \ell, \mathbf c) \mapsto$ chunk. For it to agree across machines, every floating-point operation on the path must have one specified result:

- IEEE 754 specifies $+, -, \times, /, \sqrt{\ }$, conversions and comparisons as correctly rounded, so they agree everywhere. Rust does not contract $a \times b + c$ into a fused multiply-add (which rounds once instead of twice) unless `mul_add` is called, and the clippy configuration forbids that.
- $\sin$, $\cos$ and $x^n$ via `powi` are not specified to the last bit. They are replaced by `libm::sinf`/`cosf` (argument reduction and fixed polynomials in basic operations only, so the result is a function of the input bits) and by explicit multiplication. The platform functions and `libm::sinf`/`cosf` differ in the last bit on a few percent of inputs in $[-100, 100)$ and agree within $10^{-6}$ everywhere (`values_are_pinned_and_close_to_std`).
- Integer hashing (`lithium_core::hash`) is exact by construction.

A golden test pins $h(G(v, \text{config}(1), \ell, \mathbf c))$ for a set of chunks, with $v$ = `GENERATOR_VERSION`, where $h$ is the content hash of `state_hash::packed_hash` (per brick: a tag and the material or the 512 material bytes, folded with `StableHasher`). The identity of a generator is the pair $(\text{GENERATOR\_VERSION}, \text{TerrainConfig::stable\_hash})$.

## 15. Attribute pages and the slot index

A level 0 brick at global brick coordinate $\mathbf b$ has the ordered key
$(\lfloor b_z/8\rfloor, \lfloor b_y/8\rfloor, \lfloor b_x/8\rfloor, i)$ with
$i = (b_x \bmod 8) + 8(b_y \bmod 8) + 64(b_z \bmod 8)$, so the 512 bricks of
one chunk form one contiguous key range (eviction drops them with one range
query). Page $p$ of the GPU buffer holds layer $\ell$ of voxel $j$ at word

$$
o(p, \ell, j) = 2048\,p + 512\,\ell + j,\qquad \ell < 4,\ j < 512 ,
$$

and `attr_lookup(s, j)` returns $o(\text{attr\_index}[s], 0, j)$ or `ATTR_NONE`.
Page indices are allocated lowest-free-first and never change while the
brick has data.

The slot index is a hint validated on read: with $h(s)$ the page last bound
to pool slot $s$ and $k(p)$ the brick of page $p$,

$$
\text{attr\_page\_of\_slot}(s) = \begin{cases} h(s) & \text{if the level 0 ref at } k(h(s)) = \text{Pool}(s) \\ \text{ATTR\_NONE} & \text{otherwise,} \end{cases}
$$

so neither a freed and recycled slot nor a brick collapsed to a uniform
ref can show a stale page. Every brick slot written to the GPU has its
index entry written in the same run, and pages are written before bricks,
so the GPU never follows an index to a page it has not received.

**Structure bytes** (CPU only). Voxel byte
$s = g + 16c + 128b$ with grain $g \in [0, 13]$, piece colour
$c \in [0, 7]$ and built $b \in \{0, 1\}$ (`StructureByte`). A page is
$512$ bytes, $8/9$ of a mixed brick's $576$, kept only where
$\exists j: s_j \ne 0$, and $s_j = 0$ wherever voxel $j$ is air. An undo
`BrickPatch` carries an `Option<Box<[u8; 512]>>` for the page, and costs
512 more bytes when the brick has one.

## Read next

- [world-model.md](world-model.md): the high-level page for this system.
- [traversal-math.md](traversal-math.md): the DDAs that read these masks.
- [streaming-math.md](streaming-math.md) and
  [editing-math.md](editing-math.md): what fills and changes the world.
- [README.md](README.md): all systems.
