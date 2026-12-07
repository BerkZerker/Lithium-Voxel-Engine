# Streaming: the maths

Notation, window geometry, the priority key, budget arithmetic, eviction order and the bounds that keep the streamer from blocking or growing without limit.

The high-level page is [streaming.md](streaming.md).

## 0. Notation and constants

| Symbol | Meaning | Default | Where |
|---|---|---|---|
| $L$ | level index, also its LOD | 0..5 | `WorldConfig::levels` |
| $s_L$ | chunk edge in metres, $s_L = 64 \cdot 2^L / 16 = 4\cdot 2^L$ | 4, 8, 16, 32, 64, 128 m | `coords::chunk_size_m` (`crates/lithium-core/src/coords.rs`) |
| $\mathbf d = (d_x, d_y, d_z)$ | window dims in chunks | (31, 31, 31) | `LevelConfig::cubes`, `DEFAULT_WINDOW` |
| $N_L = d_x d_y d_z$ | slots per level | 29,791 | |
| $\mathbf p$ | camera position in metres | | `Streamer::update` argument |
| $\mathbf c_L$ | camera chunk at level $L$, $\lfloor \mathbf p / s_L \rfloor$ | | `coords::world_to_chunk` |
| $\mathbf o_L$ | window origin (min chunk) | | `Level::origin` |
| $C$ | in-flight cap | 512 | `StreamerConfig::max_in_flight` |
| $B_m$, $B_t$ | mixed and trivial insert budgets per update | 32, 1024 | `StreamerConfig` (`crates/lithium-stream/src/lib.rs`) |
| $f$ | frames (updates) per second | | |

Brick payload is 576 bytes (`Brick`, asserted at `crates/lithium-core/src/brick.rs`), a chunk table 2112 bytes (`ChunkData`).

## 1. The priority key

For a chunk $\mathbf k$ at level $L$ with box $[\mathbf k s_L, (\mathbf k + 1) s_L)$, the distance from the camera to the box is

$$
\delta(\mathbf k, L) = \big\lVert \max\big(\mathbf k s_L - \mathbf p,\; \mathbf p - (\mathbf k+1)s_L,\; \mathbf 0\big) \big\rVert_2 ,
$$

zero when the camera is inside the chunk. The ring is that distance in the level's own chunk units,

$$
r(\mathbf k, L) = \left\lfloor \frac{\delta(\mathbf k, L)}{s_L} \right\rfloor .
$$

The key (`priority`, `crates/lithium-stream/src/requests.rs`) is one `u64`:

```
 63            35 34  32 31                              0
+----------------+------+---------------------------------+
|  ring (29 bit) | lod  |  f32 bits of δ (IEEE 754)        |
+----------------+------+---------------------------------+
key = (ring << 35) | ((lod & 7) << 32) | δ.to_bits()
```

Smaller is more urgent. Integer order on the key is lexicographic order on $(r, L, \delta)$ because:

- the fields do not overlap: the distance takes bits 0..31, the level bits 32..34 (eight levels, `MAX_LEVELS`; a const assert in `priority` keeps it so), the ring bits 35..63;
- for non-negative IEEE 754 single floats, the bit pattern read as an unsigned integer is monotone in the value, so comparing `δ.to_bits()` compares $\delta$ (negative zero cannot occur: the `max` with zero yields $+0$);
- the ring has 29 bits, enough for $\delta < 2^{29} s_L$, which is beyond any representable camera distance in practice.

Test: `rings_then_finer_levels_then_distance` (`requests/tests.rs`).

### 1.1 Equal pace in chunks

The windows of all levels have the same dims in chunks, and the ring is measured in each level's chunk size. A level-$L$ ring $r$ is the shell $r s_L \le \delta < (r+1) s_L$, which holds roughly the same number of chunks at every level (the geometry is the same up to a scale of $2^L$). Popping in key order therefore takes ring 0 of every level, then ring 1 of every level, and so on: every level fills outwards at the same number of chunks per ring. In metres, level $L$ advances $2^L$ times faster than level 0.

### 1.2 Coarse before fine, and the exception

Claim: a coarse chunk $\mathbf K$ at level $L+1$ is requested before every level-$L$ chunk $\mathbf k$ inside it whose ring is at least 1.

Proof. $\mathbf k \subset \mathbf K$ geometrically, so $\delta(\mathbf K, L+1) \le \delta(\mathbf k, L)$ (the nearest point of a box is no farther than the nearest point of a sub-box). With $x = \delta(\mathbf k, L)/s_L$ and $s_{L+1} = 2 s_L$:

$$
r(\mathbf K, L+1) = \left\lfloor \frac{\delta(\mathbf K, L+1)}{2 s_L} \right\rfloor \le \left\lfloor \frac{x}{2} \right\rfloor .
$$

For $x \ge 1$, $\lfloor x/2 \rfloor < \lfloor x \rfloor = r(\mathbf k, L)$, so the coarse ring is strictly smaller and the coarse key sorts first. $\square$

For $x < 1$ (ring 0, the chunks within one chunk edge of the camera) both rings are 0 and the level field breaks the tie *finer first*. So coarse-before-fine holds everywhere except ring 0. In practice ring 0 of every level is submitted in the same update (the cap is far larger than ring 0), so the difference is invisible.

### 1.3 When the queue is re-keyed, and the ring walk

**Key camera.** `RequestQueue::prepare` (`crates/lithium-stream/src/requests.rs`) re-keys only if something was pushed since the last call; between pushes the order is the one for the camera $p$ of the last push frame (the *key camera*). Pushes happen whenever any window moves, which at level 0 is every time the camera crosses a 4 m boundary, so the order lags the camera by at most one level 0 chunk crossing. Every push counts, also one outside the window or of a chunk already requested. Test: `adding_requests_rekeys_the_queue_for_the_current_camera`.

**Representation.** The queue is a set $Q_L$ of window slots per level: one bit per toroidal slot (`Level::slot_of`), plus a count of set bits per $(y, z)$ row. A push outside the window is dropped (the chunk is in `RecenterDelta::required` when it re-enters); a pop clears the bit. A slot's bit stands for the window chunk that maps to it: when a window moves, the slots the leaving chunks vacate are exactly the slots of the entering chunks (the toroidal map is a bijection on any window position), and every entering chunk is pushed in the same update, so a bit left over from a leaving chunk now correctly stands for the entering one.

**Order.** The pop order is the total order $(\text{key}, \ell, z, y, x)$ with the key of section 1 for $p$, breaking ties deterministically across symmetric chunk coordinates and holding no stale or duplicate entries.

**Groups.** Because the ring and level fields are the key's high bits, the order is the concatenation over rings $\rho = 0, 1, \dots$ and, within a ring, over lods (finer first) of the groups

$$
G(\rho, L) = \{\mathbf k \in Q_L : r(\mathbf k, L) = \rho\},
$$

each sorted by the full order. `fill_group` keeps a cursor $(\rho, j)$ into this sequence and sorts the next non-empty group into `group` (most urgent last) when the previous one is used up. Levels with the same `lod & 7` share a group (they share the key's level field); the default levels have distinct lods.

**The shell walk** (`requests/shell.rs`). With the camera at $q = p / s_L$ in chunk units, a chunk's distance along one axis is $g(c) = \max(c - q,\ q - c - 1,\ 0)$ chunks and $\delta = s_L \lvert g \rvert$. A ring-$\rho$ chunk has $\rho \le \lvert g \rvert < \rho + 1$, so it lies in a $(y, z)$ row with $h^2 = g_y^2 + g_z^2 < (\rho + 1)^2$ and has

$$
\max(\rho^2 - h^2, 0) \le g_x^2 < (\rho + 1)^2 - h^2 .
$$

The walk visits the $z$ with $g_z \le \rho + 1 + \varepsilon$, in each the $y$ with $g_y^2 \le (\rho + 1 + \varepsilon)^2 - g_z^2$, skips rows whose bit count is 0, and in a row visits the $x$ with $g_x \le \sqrt{(\rho + 1 + \varepsilon)^2 - h^2}$ minus those with $g_x < \sqrt{(\rho - \varepsilon)^2 - h^2}$, all clipped to the window ($\varepsilon = 10^{-3}$ chunks, far above the keys' f32 rounding of about $10^{-6}$ relative). The visited set contains every ring-$\rho$ chunk; every requested chunk visited is keyed with `priority` and kept only if its key's ring is exactly $\rho$. So $G(\rho, L)$ is exact whatever the walk's own rounding, and no chunk is in two groups.

**Where the walk starts.** For each level the queue keeps a start ring $\rho_0(L)$ below which nothing is requested for the key camera, and a last ring $\rho_{\max}(L)$ from the farthest window corner. At a re-key from $p$ to $p'$ it first bounds, for $p$, the distance of every request of level $L$ that is not popped:

$$
b_L = \min\Big(\min_{\text{pushed since}} \delta_p(\mathbf k),\ \min_{\mathbf k \in \texttt{group}} \delta_p(\mathbf k),\ \rho_{\text{next}}(L)\, s_L\Big),
$$

where $\rho_{\text{next}}(L) = \max(\rho_0, \rho + [L \text{ walked at } \rho])$ is the first ring the cursor has not walked for $L$: every request in an earlier ring was popped or is in `group`. The pushed term is taken for every push, also of a bit already set, because that bit may have been set for the chunk that left the slot. The box distance is 1-Lipschitz in the camera point ($\delta$ is the distance from a point to a fixed box), so

$$
\delta_{p'}(\mathbf k) \ge \delta_p(\mathbf k) - \lVert p' - p \rVert \ge b_L - \lVert p' - p \rVert ,
$$

and the new start ring is $\rho_0(L) = \lfloor (b_L - \lVert p' - p \rVert - m) / s_L \rfloor$ (0 if negative), with $m = 10^{-4}(b_L + \lVert p' - p\rVert) + 10^{-3}$ m covering the f32 rounding of the keys. Rings from $\rho_0$ up to the nearest request's are walked and found empty; they cost time, never order. The cursor restarts at $(\min_L \rho_0(L), 0)$ and `group` is emptied.

**Cost.** A re-key is $O(\text{levels} + \lvert\texttt{group}\rvert)$. A group costs the rows of its ring that hold requests plus the $x$ spans near its shell (at most $\min(\pi(\rho + 2)^2, d_y d_z)$ rows; a row of a 31-wide cube costs a few span bounds), the keys of the requested chunks visited and the sort of the group. A pop is $O(1)$ between groups. In a 50 m/s flight `prepare` takes ~4 µs p99 and `prepare` plus the frame's pops ~0.20 ms p99.

**Tests.** `the_ring_walk_pops_in_full_sort_order` runs 24 random sequences (1 to 4 levels of random window shapes, lods 0 to 4, camera moves often snapped to chunk boundaries so keys tie exactly, jumps of up to 200 m, re-requests in and outside the windows, rescans, pops) against a model that sorts the whole requested set by the full order at every re-key, and compares every pop. Dropping the camera's move from the bound, the current group from the bound, or the pushed term for a bit already set each makes it fail. `queue_pops_nearest_and_ignores_chunks_outside_the_window` pins the dropped push and the deduplication.

## 2. Window geometry

### 2.1 Centring and slots

The window origin puts the camera chunk at index $\lfloor \mathbf d / 2 \rfloor$ (`Level::origin_for_center`, `crates/lithium-core/src/level.rs`):

$$
\mathbf o_L = \mathbf c_L - \lfloor \mathbf d / 2 \rfloor .
$$

A chunk $\mathbf k$ lives in slot

$$
\operatorname{slot}(\mathbf k) = w_x + w_y d_x + w_z d_x d_y, \qquad \mathbf w = \mathbf k \bmod \mathbf d \ \ (\text{Euclidean remainder}),
$$

(`Level::slot_of`, `level.rs`). Every window of $\mathbf d$ consecutive chunks per axis maps bijectively onto the slots (test `toroidal_slots_are_a_bijection`, `level.rs`), which is why a move rewrites only the slots that left and entered.

### 2.2 Recentre deltas

A move by $\Delta\mathbf o = \mathbf o' - \mathbf o$ invalidates

$$
\lvert W \setminus W' \rvert = N - \prod_{i} \max\big(0,\, d_i - \lvert \Delta o_i \rvert\big)
$$

slots, and requires the same number. In the default 31-wide cube a one-chunk step along any axis is one slab of $31^2 = 961$ chunks, a diagonal step in x and z $961 + 961 - 31 = 1{,}891$. `Level::recenter_into` (`level.rs`) finds them from the origin delta: for each of the $d_y d_z$ rows of the old window it reports the whole row if its $(y, z)$ lies outside the new window, otherwise only the $x$ ends outside $[o'_x, o'_x + d_x)$, and the same for the new window against the old. The work is $O(d_y d_z + \lvert W \setminus W' \rvert)$, 961 row tests plus the slab for a cube, against $O(N)$ = 29,791 containment tests per moving level for a full-window scan, and nothing when the level did not move. Both lists come out in window order ($z$, then $y$, then $x$), matching a full scan (`recenter_matches_scanning_both_windows`).

### 2.2a Table uploads after a move or an insert

A level's GPU table entry at window cell $i$ (slot $\sigma(i)$) is $g_i = \text{entry}(r_{\sigma(i)}, k_i)$: the chunk reference, or for an `EMPTY` cell its Chebyshev distance $k_i$ to the nearest non-`EMPTY` cell ([traversal-math §12](traversal-math.md#12-chebyshev-jumps)), with pending chunks masked. Between two uploads of an unmoved, unmasked table let $S$ be the set of slots marked dirty (every write of a reference marks its slot). Then $g$ changes only at $S$ unless the occupancy $\{i : r_{\sigma(i)} \ne \texttt{EMPTY}\}$ changed; the occupancy can only change in the bit rows $(y, z)$ containing a slot of $S$, so `LevelDistances::update_slots` rereads those rows ($\lvert S \rvert$ at most, against $d_y d_z = 961$) and recomputes $k$ only when a cell became occupied; when cells only became `EMPTY`, every exact distance can only grow, so the old $k$ is kept as a lower bound (below). The patch therefore recomputes $g$ at $S$, or everywhere when $k$ was recomputed, and writes the slot span $[\min, \max]$ of the entries that changed; the census and the sway see exactly the changed cells. A moved window by $s$ keeps every chunk of the overlap in its slot, so $g$ changes only at the slots of $S$ (the vacated ones among them), the cells the old window did not hold, the cells whose $k$ differs from the old field's at the same chunk (the old field shifted by $s$, compared a row at a time), and the cells traced in one window and not the other (level 0's untraced ring); `shift_gpu_table` sets $g$ only there, with $k$ from `LevelDistances::shift`.

*Lower bounds and refinement.* Let $T$, $T'$ be the old and new traced boxes, $H = T \cap T'$ the cells both trace and $B = T' \setminus T$ the band, per stepped axis $a$ a slab $B_a$ across $T'$. If no cell of $H$ became occupied, every occupied cell $q$ of the new window lies in $H$ (and was occupied before, so $\lVert p - q \rVert_\infty \ge k_{\text{old}}(p)$) or in some $B_a$, where $\lVert p - q \rVert_\infty \ge \max(\gamma_a(p_a), D_a(p_{\bar a}))$ with $\gamma_a$ the distance along $a$ from $p$ to the slab and $D_a$ the 2D Chebyshev field of the slab's occupancy projected along $a$. So for $p \in H$

$$
k'(p) = \min\Bigl(k_{\text{old}}(p + s),\ \min_{a : s_a \ne 0} \max\bigl(\gamma_a(p_a), D_a(p_{\bar a})\bigr)\Bigr) \le k(p),
$$

and $k'(p) = 0$ elsewhere; the same argument holds when $k_{\text{old}}$ was itself a bound. A cell of $H$ that became occupied falls back to the exact field. Cells outside the traced box hold 0 in both fields (they are `UNLOADED` on the GPU), so the shifted compare sees no difference there. The upload then refines one bounded level per frame, round-robin and not on a frame with a window step, to the exact field, writing the entries whose $k$ changed; a lower $k$ only shortens a jump ([traversal-math §12](traversal-math.md#12-chebyshev-jumps)), and once refined the table equals a whole upload. In a 50 m/s flight this moves a level's dilations off its step frame and off most patch frames (cutting table work over a 20 s flight from ~1.02 s to ~0.58 s). The sway sees entries without content as one value, so a cell whose distance alone changed queues nothing for it. A pending chunk (the mask set changes as chunks land), a resized window or a new palette (the census and sway classes change) builds the table whole. Exactness is tested against whole uploads (`patched_tables_match_whole_uploads`, and `patched_tables_with_a_margin_match_whole_uploads` with sparse chunks, moves of every direction and level 0's ring: entries equal but for `EMPTY` distances at most the whole upload's, equal once refined; `shifted_fields_bound_the_exact_ones` and `emptied_slots_keep_a_bound` for the fields) and reference frames remain byte-identical.

### 2.3 The inscribed distance

The camera lies somewhere in its centre chunk, at window-relative position $u \in [h, h+1)\,s$ along an axis with $h = \lfloor d/2 \rfloor$. The distance to the low edge of the window is at least $h s$, to the high edge more than $(d - h - 1) s$. The smaller guarantee is $\lfloor (d-1)/2 \rfloor s$ ($d/2 - 1$ for even $d$, $(d-1)/2$ for odd $d$, where both faces are alike), so a sphere of radius

$$
R_L = \left\lfloor \frac{\min(d_x, d_z) - 1}{2} \right\rfloor s_L
$$

around the camera never leaves the window horizontally (`LevelConfig::inscribed_distance`, `crates/lithium-core/src/config.rs`), and in a cube never on any axis. With $d = 31$ (the default cube) or $32$: $R_L = 15 \cdot 4 \cdot 2^L = 60 \cdot 2^L$ m, giving trace distances of 60, 120, 240, 480 and 960 m (`LevelConfig::cubes`; the coarsest level traces to its window's faces). Because each level hands over at $R_L$ and the voxel size also doubles per level, the handover happens at the same angular voxel size at every ring.

Cubic windows guarantee the same handover radius in every direction, including straight up and down ([world-model-math §6](world-model-math.md#6-window-geometry-and-trace-distances)).

### 2.4 Level selection while streaming

A point $\mathbf x$ at ray parameter $t$ is read from

$$
\ell(\mathbf x, t) = \min\{\, L \;:\; t \le t^{\max}_L,\ \mathbf x \in W_L,\ (L = L_{\text{last}} \ \lor\ \text{chunk}_L(\mathbf x) \ne \texttt{UNLOADED}) \,\}
$$

(`World::sample_level`, `crates/lithium-core/src/raycast/levels.rs`). An unloaded chunk only removes its level from the candidate set at that point; the coarsest level reads unloaded as air. With cubic windows and every chunk loaded, $\mathbf x \in W_L$ follows from $t \le t^{\max}_L$ for a primary ray, so $\ell$ depends on $t$ alone (test `raycast::tests_iso`); streaming leaves the rule's distance shape alone and only ever moves a point to a coarser level while a finer chunk is unloaded. `--lod-report` checks the ring rule: a hit at level $L$ must have $t \le t^{\max}_L$, and $t \ge t^{\max}_{L-1}$ unless the finer level could not serve that point (`crates/lithium-app/src/lod_report.rs`). With the hand-over blend on (default), a primary ray reads $t^{\max}_L (1 - b u)$ in place of $t^{\max}_L$ for its pixel's cut $u$ ([traversal-math §4](traversal-math.md#4-the-level-loop)); `--lod-report` traces on the CPU and checks the undithered rule. See [traversal-math.md](traversal-math.md) for the trace itself.

## 3. One update, as an algorithm

```
update(world, p):
    # 1. recentre and evict (core)
    for L in levels:
        o' = floor(p / s_L) - floor(d / 2)
        if o' != o_L:
            stash every other live edited chunk of L outside W(o')  # level 0: its delta; coarse: dropped
            delta = recenter_into(o')                           # slots -> UNLOADED
            free bricks and chunk of every released ref
            mark vacated slots dirty
            queue.push(L, k) for k in delta.required
    if any level moved: publish window origins to workers (atomics)
    if needs_scan: queue every UNLOADED, non-pending slot
    if retry time passed: queue.push(retry...)

    # 2. receive (never blocks)
    while f = channel.try_recv():
        in_flight -= 1
        Generated -> ready.push_back(f)
        Cancelled -> pending.remove; re-queue if still wanted

    # 3. insert within budgets
    for each r in ready (one pass, FIFO):
        drop r if out of window or slot already filled
        if mixed(r) and mixed_count == B_m: keep r; continue
        if trivial(r) and trivial_count == B_t: keep r; continue
        if mixed(r) and used + bricks(r) > limit:          # limit = capacity - reserve
            evict loaded pool chunks in descending priority while farther than r
                and used + bricks(r) > limit; queue.push(each evicted)
            still over -> queue.push(r); full = min(full, key(r)); continue
        if coarse(r) and coarse_fingerprint(r) != r.fingerprint and stale(r) < 3:
            stale(r) += 1; queue.push(r); continue           # level 0 under it changed
        result = restore_stored_with(r, generated(r))   # level 0 delta: patch the generated chunk
                 or insert_derived(r)                   # coarse: insert, propagate derived bricks up
                                                        #   unless the chunk above holds its derivation
                 or insert_packed(r)
        pool full -> queue.push(r); full = min(full, key(r))

    # 4. submit
    queue.prepare(p)          # new key camera only if pushed this frame (1.3)
    while in_flight + |ready| < C:
        k = queue.pop() or break
        skip unless in window, UNLOADED and not pending
        if full and key(k) >= full: queue.push(k); break   # held back
        derive = coarse_derive(k)          # coarse k over edited level 0 chunks, else none
        workers.submit(k, derive); in_flight += 1          # level 0 deltas too

```

The terrain lane of the work pool holds $C$ requests and starts them in
submission order (first in first out within the `Terrain` class), so the
nearest-first order of the pops is the order generation starts; it
finishes in any order (the workers run in parallel and the pool may
start a higher class's unit between two chunks), and nothing below
depends on the order results arrive: each result is checked against its
window when it is received, and a chunk's bytes are a function of
$(\ell, c)$ and the generator alone.

Source: `crates/lithium-stream/src/streamer.rs` (`update`, `receive`), `streamer/insert.rs` (`insert_ready`, `make_room`), `workers.rs`, and core's `World::recenter_all` / `move_window` (`world.rs`).

## 4. Invariants and bounds

**I1 (no blocking).** After every update $\text{in\_flight} + |\text{ready}| \le C$ (§3). Submission is the only operation that increases the sum and it checks the bound; receiving moves an item from in-flight to ready or drops it. Messages in a channel are a subset of in-flight requests, so at most $C$ are ever queued in channels of capacity $C$ (`Workers::new`) and `send` never blocks a worker.

**I2 (bounded ready memory).** At most $C$ boxed `PackedChunk`s wait in `ready`, and at most $C$ boxes sit in the recycle list (`Shared::max_recycled`, `workers.rs`). A packed chunk holds a 2112-byte table plus $m$ mixed bricks of 576 bytes, $m \le 512$, so the worst case is $C(2112 + 512 \cdot 576) \approx 152$ MB; with the measured mean of 79.2 mixed bricks per mixed chunk (section 5.1) a full ready list is about 24 MB.

**I3 (bounded queue).** After `prepare`, every queue entry is an unloaded, in-window, non-pending slot. Duplicates can arise (a slot required by a move and also by a scan), so the bound is on distinct entries: at most $\sum_L N_L = 6 \times 31^3 = 178{,}746$ for the default six levels. Stale entries pushed during a frame are removed at that frame's `prepare`.

**I4 (no double insert).** `pending[L]` holds every chunk that is submitted or ready. A chunk is submitted only if `pending.insert` succeeds (`streamer.rs`) and removed from `pending` only when it is inserted, dropped or cancelled.

**I5 (edits win).** At insertion `restore_stored_with` is tried before the generated payload (a level 0 delta is patched onto that payload, which is the generator's chunk for the same coordinate) (`streamer/insert.rs`), so a stored edited chunk is never overwritten by a generation result that was in flight when the chunk was stored.

**I6 (no leaks on pool exhaustion).** `World::insert_packed` checks both pools for room before it allocates anything, so a failed insert allocates nothing (`world/insert.rs`).

## 5. Budget arithmetic

### 5.1 The default window

$$
\sum_L N_L = 6 \times 31^3 = 178{,}746 \text{ slots}
$$

for the default six levels. Chunk pool capacity is one entry per slot but at most `CHUNK_ROWS_PER_COLUMN` = 16 per window column, plus $1/16$ slack, plus 64, plus one per object and object part (`WorldConfig::chunk_capacity_with`, `config.rs`). With level 0 widened by the 10-chunk simulation margin, $S = 51^2 \cdot 16 + 5 \cdot 31^2 \cdot 16 = 118{,}496$ and

$$
118{,}496 + 7{,}406 + 64 + 4{,}096 + 1{,}024 = 131{,}086
$$

entries, 264 MiB of GPU memory at 2,112 bytes (one per slot would be 1.4 times as many entries, for at most 2.5 mixed chunks per column).

Generated content of four 31-wide levels (`lithium gen-stats --seed 1`, whose default is four levels):

| level | empty | uniform | mixed | pool bricks |
|---|---|---|---|---|
| 0 | 13,237 | 14,214 | 2,340 | 178,171 |
| 1 | 13,948 | 14,485 | 1,358 | 130,736 |
| 2 | 13,792 | 14,594 | 1,405 | 105,720 |
| 3 | 13,325 | 14,671 | 1,795 | 131,435 |
| total | 54,302 | 57,964 | 6,898 | 546,062 |

So 5.8 % of the slots are mixed; the extra slots above and below the surface are empty or uniform and cost a table entry each, no bricks. A mixed chunk holds on average $546{,}062 / 6{,}898 = 79.2$ pool bricks. Steep or tall ground holds more (forest +15 %, lake +12 %, mountain `300,-100` +33 %: 742k of the 768k streaming limit), because bricks follow the surface.

### 5.2 Bytes per frame

A mixed insert allocates and marks dirty $\bar m$ bricks and one chunk:

$$
b_{\text{mixed}} = 576\,\bar m + 2112 \approx 576 \times 79.2 + 2112 \approx 47.7\ \text{KB}.
$$

At the budget, $B_m b_{\text{mixed}} \approx 32 \times 47.7\ \text{KB} \approx 1.5$ MB of new GPU data per frame (estimate from the mean; a frame of all-surface level 0 chunks is larger). Trivial inserts add only table slots. The GPU mirror's upload budget is 64 MiB per frame (`DEFAULT_UPLOAD_BUDGET`, `crates/lithium-render/src/gpu_world.rs`), so streaming inserts do not hit it.

### 5.3 Time to fill the default view

Each of three caps imposes a lower bound on the number of updates $U$ needed from empty. With the four-level counts of section 5.1 (6,898 mixed chunks, 112,266 trivial ones, 119,164 slots):

$$
U \ \ge\ \max\!\left( \left\lceil \frac{6{,}898}{B_m} \right\rceil,\ \left\lceil \frac{112{,}266}{B_t} \right\rceil,\ \left\lceil \frac{119{,}164}{C} \right\rceil \right) = \max(216,\ 110,\ 233) = 233 .
$$

At $f = 120$ that is 1.9 s. The in-flight term dominates, the mixed-insert term is close. Chunks are budgeted by what they pack to (`generate_packed_into` returns `out.kind()`), so level 0 chunks the generator labels mixed that actually pack empty or uniform do not consume $B_m$; restores are budgeted by the stored copy's kind. Offscreen, `Streamer::drain` lifts both insert budgets, leaving the submission term and generation throughput (about 1.76 s wall for a four-level window on 8 threads).

### 5.4 Flight

Flying at speed $v$ along x, level $L$ recentres $v / s_L$ times per second, each time requiring one slab of $d_y d_z$ chunks. For a 31-wide cube, a one-chunk move requires a slab of $31^2 = 961$ chunks, so across the default six levels:

$$
D(v) = \sum_{L=0}^{5} \frac{v}{4 \cdot 2^L}\, 961 = \frac{v}{4} \cdot 961 \cdot 1.969 \approx 473\, v \ \text{chunks/s},
$$

or 23.7k chunks/s at 50 m/s (main-thread cost of the slabs: §2.2 and §2.2a). Most of the extra chunks lie above or below the surface and generate in a few microseconds (`gen-stats --stages`: 0.1 ms a chunk on average, against 1.3 ms for a filled surface chunk), so the in-flight cap is what binds: $C f = 512 \times 60 = 30.7\text{k/s}$ at 60 fps, above 23.7k/s (measured with four levels, which need 22.5k/s: $C = 256$ yielded only 15.4k/s and fell behind, and $C = 1024$ added no further benefit).

### 5.5 Edited store memory

Each stored chunk costs its delta's bytes, $160 + 8|T| + \sum_b \text{payload}(e_b)$ plus structure pages ([editing-math.md §4.1](editing-math.md); a whole chunk costs $2112 + 576\,m$), kept as a running sum $S$ that `store` adds to and taking a chunk back subtracts from (`EditedChunks::stored_bytes`, `crates/lithium-core/src/edited.rs`). Memory grows with the number of distinct edited level 0 chunks the world has left behind, the player's edits and the simulation's changes alike (snow, growth, fire); coarse chunks are never stored (they are derived when they load, [editing-math.md §4.2](editing-math.md)). A brush edit is refused while $S >$ `edited_store_cap_bytes` (default $2^{30}$ bytes: about 4,000 chunks whose 512 bricks are all `Full`; one snow layer over a 128 m disk is about 32 MB); stashing itself never refuses, so $S$ can exceed the cap by what is already live.

## 6. Eviction order

Within one update, eviction for every level happens in step 1, before receiving or inserting anything. Inside a level's move (`World::move_window`, `world.rs`) the order is fixed:

1. `stash_leaving`: every live edited chunk outside the new window goes into the store as its delta at level 0, or is dropped at a coarse level (it must still be in the table to be packed);
2. `recenter_into`: replace the leaving slots with `UNLOADED`, collect released refs;
3. `release_chunk` for each released ref: free its pool bricks, then its chunk;
4. `mark_slot` for each vacated slot.

The pool's free list returns the lowest index first (`crates/lithium-core/src/pool.rs`), so the bricks freed here are the first reused by this frame's inserts, which keeps a frame's uploads in few contiguous runs. Levels are processed finest first. A result that arrives for a slot that has since left its window is dropped at insertion and its box recycled; the worker may already have skipped it as `Cancelled`.

## 7. Determinism

Generation is a function $g(S, L, \mathbf k) \to$ chunk of the 64-bit seed $S = 2^{32} h + l$. Every feature $f$ (noise field $f = 1..15$, placement hashing $f = 0$) gets its own 32-bit seed

$$
\sigma_f = l \oplus M\big(h \cdot ((f \cdot \varphi) \lor 1) \bmod 2^{32}\big),
$$

with $M$ the lowbias32 hash and $\varphi = \texttt{0x9E3779B9}$ (`feature_seed`, `crates/lithium-gen/src/terrain/field.rs`). Multiplying by an odd number and $M$ are both bijections on 32-bit words and $M(0) = 0$, so: for $h = 0$, $\sigma_f = l$ (seeds below $2^{32}$ preserve 32-bit compatibility); for $h \ne 0$ each $\sigma_f$ depends on $h$, and two seeds that differ only in $h$ give different seeds for every feature (test `every_seed_bit_matters`). Saves store $S$. Purity is what makes order, threads, cancellation and eviction irrelevant to the result. Tests verify repeated generation determinism (`determinism`, `crates/lithium-gen/src/terrain/tests.rs`), exact fast paths (`fast_paths_are_exact`), cross-chunk border agreement for trees, branches, conifers, boulders and logs, and golden cross-platform chunk hashes (`crates/lithium-gen/tests/golden.rs`, using pure-Rust trigonometry without `powi` or `mul_add`). Every sampled field sits on a global grid (columns and caves on multiples of 4 voxels, `columns.rs` and `caves.rs`), so a 64-voxel box at any alignment matches the real chunks it overlaps (`caves_agree_across_unaligned_boxes`).

## 7a. The stage pipeline's fast paths

The generator is a list of stages (`crates/lithium-gen/src/pipeline.rs`); the fast paths of section 7 are a contract between the stages and the pipeline. For a box of level $L$ with voxel edge $v_L$, minimum $y_{lo}$ and maximum $y_{hi}$ (metres), the bounds phase accumulates

$$
h_{\min} = \min_s h^{(s)}_{\min}, \qquad t = \max\big(h_{\max}, w_{\max}\big), \qquad a = \max_s a^{(s)}, \qquad d = \max_s d^{(s)},
$$

where $h^{(s)}_{\min}$ are the lowest surface samples (the height grid, sinkhole floors, lake beds), $w_{\max}$ the highest water surface, $a^{(s)}$ how far above the surface stage $s$ writes (flora 1 m, scatter its tallest column) and $d^{(s)}$ how deep below the surface stage $s$ writes layers (strata 2 m). With $\beta$ = "some stage placed a feature in the box" (trees, props, a game's `require_fill`) and $c$ = "a stage carves this box",

$$
\text{Empty} \iff \lnot\beta \land y_{lo} > t + a + v_L, \qquad
\text{Uniform}(m) \iff \lnot\beta \land \lnot c \land y_{hi} < h_{\min} - \max(d, 2 v_L) \land m = \text{deep fill}.
$$

A stage that writes outside $[h_{\min} - d, t + a]$ without raising $a$ or $d$ or setting $\beta$ would be cut off by a fast path: the contract is that every stage widens the bounds to cover what it writes. The phases run in list order, so a stage sees the bounds and columns of every stage before it; the default order is the pack's `generator.toml` list (relief first, then strata, biomes, caves and the rest).

## 8. Tests

| Test | File | Pins down |
|---|---|---|
| `rings_then_finer_levels_then_distance` | `crates/lithium-stream/src/requests/tests.rs` | Key order (section 1) |
| `queue_pops_nearest_and_ignores_chunks_outside_the_window` | `requests/tests.rs` | Pop order, pushes outside the window dropped, one request per slot (1.3) |
| `adding_requests_rekeys_the_queue_for_the_current_camera` | `requests/tests.rs` | Re-key only on push (1.3) |
| `the_ring_walk_pops_in_full_sort_order` | `requests/tests.rs` | The ring walk pops exactly the full sort's order (1.3) |
| `streams_every_level_and_follows_the_camera` | `tests/streaming.rs` | Full fill and follow |
| `a_window_move_evicts_before_anything_new_is_inserted` | `tests/streaming.rs` | Eviction order (6) |
| `mixed_inserts_respect_the_frame_budget` | `tests/streaming.rs` | $B_m$ (5) |
| `a_full_pool_stops_streaming_and_never_leaks` | `tests/streaming.rs` | I6, the full mark |
| `a_full_pool_evicts_the_farthest_chunks_for_nearer_ones` | `tests/streaming.rs` | Loaded chunks are never farther than missing ones, before and after a move; the reserve takes an edit |
| `edits_survive_eviction_and_save_load` | `tests/streaming.rs` | I5, edited store (level 0 deltas restored as generate + patch, coarse chunks derived) |
| `derived_coarse_chunks_do_not_depend_on_stream_order` | `tests/streaming.rs` | Coarse derivation and stale retry (3): two flight paths, 3 and 1 workers, every chunk equal to live propagation's |
| `toroidal_slots_are_a_bijection` | `crates/lithium-core/src/level.rs` | Slot map (2.1) |
| `recenter_frees_chunks_that_leave`, `recenter_all_floors_negative_positions`, `staggered_steps_catch_up` | `crates/lithium-core/src/world/tests.rs` | Recentre deltas; staggered steps (two coarse levels a call, longest waiting first) end where `recenter_all` does |
| `recenter_matches_scanning_both_windows` | `crates/lithium-core/src/level.rs` | The slab walk equals a scan of both windows, order included (2.2) |
| `patched_tables_match_whole_uploads`, `slot_updates_match_a_full_update` | `crates/lithium-render/src/gpu_world/upload/tests.rs`, `crates/lithium-core/src/raycast/distance.rs` | Patched GPU tables and distance fields equal whole ones, once refined (2.2a) |
| `shifted_fields_bound_the_exact_ones`, `emptied_slots_keep_a_bound` | `crates/lithium-core/src/raycast/distance/bound.rs` | A shifted or emptied field is at most the exact one everywhere and exact after `refine` (2.2a) |
| `defaults_match_architecture` | `crates/lithium-core/src/config.rs` | $R_L$ equals the default trace distances |
| `golden_chunk_hashes`, `config_hash_is_stable` | `crates/lithium-gen/tests/golden.rs` | Golden hashes for the default stage list; the default `generator.toml` builds the same pipeline |
| `pipeline` tests | `crates/lithium-gen/src/pipeline_tests.rs` | Stage insertion, `generator.toml` parsing, material checks, the scatter stage |

## Read next

- [streaming.md](streaming.md): the high-level page
- [world-model-math.md](world-model-math.md): references, pools, any-rule downsampling
- [traversal-math.md](traversal-math.md): the level switch in the DDA
- [editing-math.md](editing-math.md): what the edited store holds and how saves lay it out
- [README.md](README.md): all systems
