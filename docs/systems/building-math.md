# Building: the maths

The integer rotation, the rotated voxelisation, each family's layout, the piece colouring, the record checks and the pool use of placement ([building.md](building.md)).

## 1. Units

Positions are fixed point, $q = 256$ units per voxel (1/4096 m), as edits ([editing-math.md §8](editing-math.md#8-command-quantisation)). A voxel $\mathbf v$ has its centre at $256\,\mathbf v + 128$. The anchor $\mathbf A$ is `i64`; pattern-local points $\mathbf l$ are `i32` (local bounds are at most `MAX_PLACE_VOXELS` = 2048 voxels a side, so $|\mathbf l| < 2^{20}$).

## 2. Sine and cosine of a yaw

The yaw $a \in [0, 2^{16})$ is in turns/65536. With quadrant $k = \lfloor a / 2^{14} \rfloor$ and $r = a \bmod 2^{14}$, the octant angle is $\theta = 2\pi\, r / 2^{16}$ (or $2\pi (2^{14} - r)/2^{16}$ with sine and cosine swapped when $r > 2^{13}$), so $0 \le \theta \le \pi/4$. In `i128` with 60 fraction bits ($2\pi \cdot 2^{60}$ = `7244019458077122842`):

$$
\sin\theta = \sum_{n=0}^{9} \frac{(-1)^n\,\theta^{2n+1}}{(2n+1)!},\qquad
\cos\theta = \sum_{n=0}^{9} \frac{(-1)^n\,\theta^{2n}}{(2n)!},
$$

each term from the previous by one multiply, a shift by 60 and an exact integer division (truncating). The truncation error is below $\theta^{21}/21! < 10^{-21}$, far under the result's $2^{-30}$. The results are rounded to $s, c$ in units of $2^{30}$ (`TRIG_ONE`), then the quadrant applies $(s, c) \to (c, -s) \to (-s, -c) \to (-c, s)$. Quarter turns are exact; $s^2 + c^2 = 2^{60} \pm 2^{32}$ (tested). No float is involved, so every machine computes the same $(s, c)$ (`place/rotate.rs`, `sin_cos`).

## 3. Turning offsets

Right-handed, +Y up, counter-clockwise seen from above. With $\rho(x) = \lfloor (x + 2^{29}) / 2^{30} \rfloor$ (an arithmetic shift):

$$
\text{world}(\mathbf l) = \big(\rho(l_x c + l_z s),\ l_y,\ \rho(l_z c - l_x s)\big),\qquad
\text{local}(\mathbf w) = \big(\rho(w_x c - w_z s),\ w_y,\ \rho(w_x s + w_z c)\big).
$$

A quarter turn takes local $+x$ to world $-z$. Products stay below $2^{20} \cdot 2^{30} = 2^{50}$.

## 4. The rotated voxelisation

A voxel belongs to the placement when its centre, turned into the pattern frame, lies in the local bounds $[\mathbf b_0, \mathbf b_1)$ (times 256):

$$
\mathbf l(\mathbf v) = \text{local}(256\,\mathbf v + 128 - \mathbf A),\qquad 256\,\mathbf b_0 \le \mathbf l < 256\,\mathbf b_1 .
$$

`for_each_voxel` (`place/raster.rs`) visits rows: $y$ needs no rotation, so the rows are $\lceil (A_y + 256 b_{0y} - 128)/256 \rceil \le y < \lceil (A_y + 256 b_{1y} - 128)/256 \rceil$. For each world column $x$ in the turned rectangle's x range (plus one voxel each side), the $z$ range comes from intersecting the line $x$ with the rectangle's four edges in `f64`, padded by a voxel each side; every voxel in it is then tested exactly with the integer $\mathbf l(\mathbf v)$. The floats only narrow the visit, so they never change the set (a brute-force test over a box agrees for five poses). Cost: proportional to the placement's turned area times its height, not to its bounding box.

## 5. The families' layouts

All in fixed point; $F = 256$. A point classifies to a piece, a joint or nothing.

**Masonry** (brick $b_x \times b_y \times b_z$, mortar $m$, extent $n$ units, $c$ courses). Units of one bond period: running and stack $[b_x]$, Flemish $[b_z, b_x]$; period $P = \sum (u_i + m)$; wall length $L = \sum_{i<n} (u_{i \bmod |u|} + m)$; course pitch $p_y = b_y + m$; bounds $[0, L) \times [0, c\,p_y) \times [0, b_z)$. Course $j = \lfloor l_y / (F p_y) \rfloor$; $l_y - j F p_y < F m$ is the bed joint. Shift $s_j = (j \bmod 2)\, F P / 2$ (stack: 0). With $t = l_x - s_j - F m$, period $q = \lfloor t / (F P) \rfloor$ and remainder $r$, walk the units: $r < F u_i$ is unit $i$, the next $F m$ a head joint. The piece index is $j K + (q |u| + i + |u|)$ with $K = L + 2|u| + 2$ (no course holds more units). Next slots: $(\pm F L, 0, 0)$ along, $(s_c, F c\, p_y, 0)$ above, so the course above continues the bond.

**Stone** (cell $e$, mortar $m$, extent $\mathbf L$). On the local voxel $\mathbf k = \lfloor \mathbf l / F \rfloor$, the integer fracture field $(\mathbf g, \Delta) = $ `cell_at(seed ^ salt, e, k)` ([destruction-math.md §3a](destruction-math.md#3a-seams-and-fracture-cells)): the nearest jittered grid point's cell $\mathbf g$ and $\Delta = F_2^2 - F_1^2$. Joint where $m > 0$ and $\Delta \le m e$ (a wall about $m$ voxels thick, since $F_2^2 - F_1^2 = 2 t D$ at distance $t$ from the bisector of points $D \approx e$ apart). Piece index: $\mathbf g + 1$ in a grid of $\lceil \mathbf L / e \rceil + 2$ cells per axis. A voxel's point lies in its grid cell's 27 neighbours, so the piece box is $[(\mathbf g - 1) e, (\mathbf g + 2) e)$ clipped to the bounds.

**Plank** (width $w$, thickness $h$, gap $g$, extent length $\ell$, boards $N$). Across coordinate $a$ ($l_z$ for a floor, $l_y$ for a wall), board $k = \lfloor a / (F(w+g)) \rfloor$, a board where $a - k F (w+g) < F w$, else air. Grain: the local x axis (structure grain 1), turned by the yaw (§6).

**Pane** (tile $t_x \times t_y$, joint $j$, extent $W \times H$). Per axis, $t = l - F j$; negative is the leading joint; tile $k = \lfloor t / (F(t+j)) \rfloor$, inside the tile where the remainder is below $F t$. A point inside a tile on both axes is piece $k_x + k_y (\lceil W/(t_x+j) \rceil + 1)$, else joint.

## 6. Grain under a yaw

The structure byte's 13 grain axes (`destruct/grain.rs`) turn with the yaw's integer matrix (rows $(c, 0, s), (0, 1, 0), (-s, 0, c)$ at $2^{-20}$): each axis's image is compared with all 13 by squared cosine in exact integers, ties to the lower axis (`grain_turn_matrix`, shared with the stamp's `grain_turn_table`). A plank at a quarter turn has grain along z (axis 3), at an eighth turn along $(1, 0, -1)$ (axis 7).

## 7. Piece colours

Let $\mathcal P$ be the pieces with a written voxel, in index order, and for each piece $p$ the forbidden set

$$
X_p = \{\text{colour}(\mathbf n) \ne 0 : \mathbf n \text{ face-adjacent to a voxel of } p,\ \mathbf n \text{ not written}\}.
$$

Greedy in index order: $\text{colour}(p) = \min\big(\{1..7\} \setminus (X_p \cup \{\text{colour}(q) : q < p \text{ touches } p\})\big)$, refused if empty. A voxel the placement writes as a joint is colour 0 and forbids nothing; an old voxel kept under `FillAir` keeps its byte and forbids its colour. Greedy colouring of a graph of maximum degree $\Delta$ needs at most $\Delta + 1$ colours, so a piece with at most 6 coloured neighbours always fits; a dry 3D Voronoi volume (about 15 neighbours per cell) can refuse.

## 8. Records

The footprint of a record is the set of storage bricks $\lfloor \mathbf v / 8 \rfloor$ of the voxels in its turned bounds (§4), sorted $(z, y, x)$, recomputed from the pattern on insert and on load. `note_store` remembers a written storage brick when it is in the index and the write's journal source is a command; after the command, each record on a remembered brick is kept if some voxel of its footprint pages has a non-zero colour, the built bit, and a centre inside its turned bounds. A restore writes records exactly and skips the check.

Snapping: slot $k$ of a record is $\mathbf A + \text{world}(\mathbf o_k)$. A chain of $n$ hops accumulates at most $n/2$ units ($n/512$ voxel) of rounding; tested within 32 units (1/8 voxel) over 40 hops on a turned wall.

## 9. Storage: pool use of a large wall

A masonry pitch of $9 \times 5$ voxels never lines up with 8³ storage bricks. `masonry_wall_pool_use` (lithium-core, `#[ignore]`d; run it in release with `--nocapture`) places a running-bond wall of 22 units by 40 courses (198 × 200 voxels, 12.4 × 12.5 m, 900 pieces) on an empty world and counts the pool bricks it takes:

| Wall | Voxels | Pool bricks | Same voxels as one material |
|---|---|---|---|
| 4 deep (one brick), aligned | 158,400 | 676 (0.39 MB) | 676 |
| 4 deep, turned 30° | 158,400 | 1,196 (0.69 MB) | 1,196 |
| 8 deep, on storage bricks | 316,800 | 625 (0.36 MB) | 25 |

A one-brick wall (4 voxels) never fills a storage brick's depth, so every storage brick it touches is mixed with or without mortar: mortar costs nothing there, and turning the wall 30° spreads it over 1.8 times the storage bricks. A wall a storage brick deep and aligned with them is where mortar costs: 625 mixed bricks against 25 for solid material (25 times; 576 bytes each). Either way 2.3 to 4.4 KB of pool per square metre of wall face. Each storage brick written also gets a 512-byte structure page (CPU only).

## 9a. Load limits

The pieces a placement lays enter the seam graph of
[destruction-math.md §13.2](destruction-math.md#132-structural-load-per-piece):
nodes are colour regions, joined along an axis through at most two joint
voxels, so a masonry pattern's 1-voxel joints (and the 1-2 voxel joints
of a rotated wall) join its bricks and its bed joint grounds the first
course. A pattern's limits are its piece material's `cantilever_pieces`
and `span_pieces`; a family adds nothing.

**Forecast in the preview.** `place_preview` lays the plan's
writes over the storage bricks they touch (materials and bytes, an
overlay read in place of the world) and runs the same check the history
issues after the step: the box spanning the written bricks, its seed
bricks, the graph and the failing pieces. `PlacePreview::falls` is that
count, so it equals what the placement then drops (test
`the_preview_forecasts_what_falls`); `None` when the structure is past
the graph's caps. `EditHistory::place` skips the forecast
(`place_bricks`): the real check follows the step.

## 10. Tests

`destruct/load/tests_preview.rs`: `the_preview_forecasts_what_falls` (a stone beam of 3, 5 and 7 bricks on a pillar: the forecast is 0, 2 and 4, the dry run writes nothing, the placement drops that many objects), `a_floating_placement_falls_whole`.

`place/tests.rs`: `golden_rasterisation` (48 random placements of the test patterns, yaws included, hashed voxel by voxel with their cells; the constant changes only on purpose), `quarter_turns_turn_the_voxels`, `report_counts_the_voxels_written`, `overlap_modes`, `touching_pieces_take_different_colours`, `no_free_colour_refuses`, `plank_grain_follows_the_yaw`, `objects_and_movers_block_the_preview`, `unloaded_terrain_refuses`, `malformed_placements_are_refused`, `patterns_file`. `place/tests_records.rs`: `records_are_found_near_their_pieces`, `snapping_along_a_rotated_wall_does_not_drift`, `a_record_goes_when_its_last_piece_does`, `remove_piece_takes_one_brick_and_leaves_the_mortar`, `undo_and_redo_carry_voxels_and_records`, `records_round_trip_through_saves`, `placements_replay_from_the_log`, `masonry_wall_pool_use` (ignored; prints §9). `place/rotate.rs` and `place/raster.rs` test the trigonometry and the row walk.

## Read next

- [building.md](building.md)
- [destruction-math.md](destruction-math.md#3a-seams-and-fracture-cells) §3a: the cell field stones reuse.
