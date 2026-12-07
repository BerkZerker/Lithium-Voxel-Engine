# Editing: the maths

Coverage tests and why they are conservative, the propagation range arithmetic, undo memory per edit, the save record layout and size, the paint cadence, and the walking sweep with its known flaws.

The high-level page is [editing.md](editing.md).

## 0. Notation and constants

All brush maths happens in **level 0 voxel units**: a point $\mathbf x$ in metres is $16\mathbf x$ in voxel units (`VOXELS_PER_METER = 16`, `crates/lithium-core/src/consts.rs`). Voxel $\mathbf v \in \mathbb Z^3$ covers $[\mathbf v, \mathbf v + 1)$ and has centre $\mathbf v + \tfrac12$.

| Symbol | Meaning | Where |
|---|---|---|
| $S$ | brush shape (a set in voxel units) | `Edit` (`crates/lithium-core/src/edit.rs`) |
| $\mathbf b$ | min voxel of a level 0 brick, a multiple of 8 | |
| $P(\mathbf b)$ | the brick's 512 voxel centres, $\mathbf b + \tfrac12 + \{0..7\}^3$ | |
| $\mathbf l, \mathbf h$ | $\mathbf l = \mathbf b + \tfrac12$, $\mathbf h = \mathbf l + 7$: corners of the hull of $P(\mathbf b)$ | `Edit::coverage` |
| $B = [\mathbf l, \mathbf h]$ | the convex hull of $P(\mathbf b)$, an axis-aligned box | |
| $\mathbf g$ | global brick coordinate at some level, $\mathbf g = \lfloor \mathbf v / 8 \rfloor$ | |

A voxel is in the edit iff its centre is in $S$ (`Edit::contains_voxel`):

$$
\mathbf v \in E(S) \iff \mathbf v + \tfrac12 \in S .
$$

## 1. Coverage tests

For each brick the classifier returns one of

$$
\text{Inside} \Rightarrow P(\mathbf b) \subseteq S, \qquad
\text{Outside} \Rightarrow P(\mathbf b) \cap S = \varnothing, \qquad
\text{Partial} \text{ otherwise (no claim).}
$$

Correctness needs only the two implications. A Partial verdict is always safe, because a Partial brick is tested voxel by voxel with the exact centre test (`apply_edit_tracked`). So each test may be *conservative* (return Partial when the truth is Inside or Outside) but must never be *wrong*.

The key fact used throughout: $P(\mathbf b) \subset B$, and the 8 corners of $B$ are themselves voxel centres. So "all of $B$ inside" implies "all centres inside", "none of $B$ inside" implies "no centre inside", and for a convex $S$, "all 8 corners inside" implies "all of $B$ inside".

### 1.1 Sphere

Centre $\mathbf c$, radius $r$ (both voxel units).

- Nearest point of $B$ to $\mathbf c$: $\mathbf n = \operatorname{clamp}(\mathbf c, \mathbf l, \mathbf h)$ per axis. If $\lVert \mathbf n - \mathbf c\rVert^2 > r^2$, no point of $B$ is within $r$: **Outside**. Exact for $B$, conservative for $P(\mathbf b)$ (the nearest point of $B$ need not be a centre).
- Farthest point of $B$ from $\mathbf c$: the corner $\mathbf f$ with $f_i = h_i$ if $c_i < (l_i + h_i)/2$, else $l_i$. If $\lVert \mathbf f - \mathbf c\rVert^2 \le r^2$, every point of $B$ is within $r$: **Inside**. Since $\mathbf f$ is a voxel centre, this is exact: Inside is returned iff all centres are inside.

### 1.2 Box

Half-open box $[\mathbf m, \mathbf M)$ in voxel units.

- **Inside** iff $\mathbf l \in S$ and $\mathbf h \in S$: an axis-aligned box contains the axis-aligned box $B$ iff it contains its two extreme corners. Exact.
- **Outside** if $h_i < m_i$ or $l_i \ge M_i$ for some axis $i$: every centre then fails the same axis. Exact for axis-aligned shapes (if no axis separates, some centre lies inside).

### 1.3 Cylinder

Unit axis $\mathbf a$, centre $\mathbf c$, radius $r$, half-height $h_c$. For a point $\mathbf x$ let the axial coordinate and radial distance be

$$
t(\mathbf x) = (\mathbf x - \mathbf c)\cdot\mathbf a, \qquad \rho(\mathbf x) = \big\lVert (\mathbf x - \mathbf c) - t(\mathbf x)\,\mathbf a \big\rVert .
$$

Both are 1-Lipschitz: $t$ is a projection onto a unit vector, and $\rho$ is the distance to a line. Let $\mathbf q = (\mathbf l + \mathbf h)/2$ and $R = 3.5\sqrt3 \approx 6.062$, the half diagonal of $B$ (`BRICK_CENTRES_RADIUS`). Every $\mathbf x \in B$ has $\lVert \mathbf x - \mathbf q\rVert \le R$, hence

$$
\lvert t(\mathbf x)\rvert \ge \lvert t(\mathbf q)\rvert - R, \qquad \rho(\mathbf x) \ge \rho(\mathbf q) - R .
$$

- If $\lvert t(\mathbf q)\rvert > h_c + R$ or $\rho(\mathbf q) > r + R$, every point of $B$ fails: **Outside**. Conservative twice over: the bounding sphere of $B$ is larger than $B$, and $B$ is larger than $P(\mathbf b)$.
- The cylinder is convex, so if all 8 corners of $B$ are inside, $B$ is inside: **Inside**. The corners are centres, so this is exact.

Test: `cylinder_matches_brute_force_and_coverage_is_sound` checks every brick's verdict against its 512 centres.

### 1.4 How many bricks a brush visits

The span (`Edit::span`) is the brick range of the shape's bounds clipped to the level 0 window:

$$
\mathbf v_{\min} = \max(\lfloor 16\,\mathbf x_{\min} \rfloor, 64\,\mathbf o_0), \quad
\mathbf v_{\max} = \min(\lfloor 16\,\mathbf x_{\max} \rfloor, 64(\mathbf o_0 + \mathbf d) - 1), \quad
\mathbf g \in [\mathbf v_{\min} \gg 3,\ \mathbf v_{\max} \gg 3].
$$

A sphere of radius $\rho$ metres spans about $(4\rho + 1)^3$ bricks. Computed for this page with a script that replicates the sphere test above (50 random centres per radius; not a measurement of the engine):

| radius | bricks in span | not Outside (snapshotted) | Inside | Partial |
|---|---|---|---|---|
| 0.5 m | 27 | 18.3 | 0.1 | 18.2 |
| 1 m | 125 | 76.7 | 9.4 | 67.3 |
| 2 m | 729 | 418.5 | 154.4 | 264.1 |
| 4 m | 4,913 | 2,708.6 | 1,651.5 | 1,057.1 |
| 8 m | 35,937 | 19,348.8 | 15,117.8 | 4,231.0 |

Partial bricks cost 512 centre tests each; Inside bricks cost one fill. The Inside share grows with the radius (surface over volume), which is why large brushes are cheap per voxel.

Every written brick is then diffed once against its old content for the journal (`journal::diff_mask`): eight voxels at a time as one word $x = a \oplus b$, whose non-zero bytes give the mask's bits. With $L = \texttt{0x7F7F\dots}$ and $H = \texttt{0x8080\dots}$, $t = (((x \wedge L) + L) \vee x) \wedge H$ sets each byte's high bit exactly when the byte is not zero (the addition cannot carry across bytes: each byte of $x \wedge L$ is at most $\texttt{0x7F}$); $((t \gg 7) \cdot \texttt{0x0102040810204080}) \gg 56$ gathers the eight bits, byte $j$'s bit landing on bit $56 + j$. The partial products $2^{8i + 56 - 7k}$ land on distinct bits ($8i - 7k = 8i' - 7k'$ forces $i = i'$, $k = k'$ over $0..7$), so nothing carries into the top byte. The water mask is the same test of $x = a \oplus \text{splat}(w)$, negated (`masks_match_a_voxel_by_voxel_comparison`).

## 2. Propagation range arithmetic

### 2.1 Which coarse brick sits above a fine one

A level-$L$ voxel is $2^L$ level 0 voxels on an edge, so a level-$L$ brick of global coordinate $\mathbf G$ covers level 0 voxels $[8\cdot 2^L \mathbf G,\ 8\cdot 2^L(\mathbf G+1))$. The coarse brick above level 0 brick $\mathbf g$ at level $L$ is therefore

$$
\mathbf G_L(\mathbf g) = \lfloor \mathbf g / 2^L \rfloor = \mathbf g \gg L
$$

(arithmetic shift, floor for negatives). For a brush whose changed level 0 bricks lie in $[\mathbf g_{\min}, \mathbf g_{\max}]$, the coarse bricks that may change are

$$
[\mathbf g_{\min} \gg L,\ \mathbf g_{\max} \gg L], \qquad L = 1, \dots, n_{\text{levels}} - 1
$$

(`coarse_brick_ranges`, `crates/lithium-core/src/propagate.rs`). Per axis the count is at most $\lceil n_0 / 2^L \rceil + 1$ for $n_0$ level 0 bricks.

### 2.2 Sources of a coarse brick

Coarse brick $\mathbf G$ at level $L$ is the any-rule downsample of the eight level $L-1$ bricks $2\mathbf G + \{0,1\}^3$. Those all lie in one fine chunk, because $2\mathbf G$ is even and a chunk is 8 bricks wide:

$$
\text{fine chunk} = (2\mathbf G) \gg 3 = \mathbf G \gg 2, \qquad
\text{base brick in it} = (2\mathbf G) \mathbin{\&} 7, \qquad
\text{coarse chunk} = \mathbf G \gg 3
$$

(`World::coarse_source` and the loop in `propagate_levels`, `propagate.rs`). The classification:

| Condition | Source |
|---|---|
| coarse chunk outside its window | `Outside`: nothing is written at this level |
| fine chunk `UNLOADED`, or outside its window | `Skip` |
| coarse chunk `UNLOADED`, world with a chunk base | `Derived`: nothing; the streamer derives it when it loads (§4.2) |
| coarse chunk `UNLOADED`, world without a chunk base | `WholeChunk`: rebuild it from its 8 fine chunks with `downsample_region` |
| otherwise | `Brick`: rebuild this one brick |

### 2.3 The worklist

```
propagate_changed(changed_0):            # level 0 bricks that changed
    changed = changed_0
    for L in 1 .. n_levels:
        coarse = sort_dedup({ g >> 1 : g in changed })      # parents at level L
        changed = []
        for G in coarse:
            match coarse_source(L, G):
                Skip, Derived -> nothing
                Outside    -> nothing
                WholeChunk -> downsample_region(L-1, chunk); changed.push(G)
                Brick      -> b = any_rule(8 fine bricks)
                              if edit_brick(L, G, b) changed: changed.push(G)
```

(`propagate_levels` in `propagate.rs`). Note `g >> 1` per step equals `g >> L` overall, matching 2.1. The loop stops climbing as soon as a level changes nothing, so a small edit that is invisible at level 2 costs nothing at level 3. Work per level is $O(\lvert\text{changed}_L\rvert \log \lvert\text{changed}_L\rvert)$ for the sort plus 8 brick reads and up to 512 any-rule evaluations per coarse brick. When a level has many bricks and none needs a whole-chunk rebuild, the bricks are computed in parallel from the level below and then written in key order, so the result does not depend on thread timing.

### 2.4 Snapshots across a whole-chunk rebuild

With a chunk base, an unloaded coarse chunk is `Derived`: its marker is kept (undo derives the chunk again if it has loaded since, `World::derive_coarse_now`) and nothing above it is rebuilt, so no level above needs a snapshot. In worlds without a chunk base:

The undo snapshot (`EditHistory::apply`, `crates/lithium-core/src/history.rs`) iterates the full ranges of 2.1 and classifies every coarse brick *before* the edit. Suppose the level 1 chunk above the edit is `UNLOADED` while its level 0 children are loaded. Then

- at level 1 the snapshot records a `WholeChunk` marker;
- the edit rebuilds that level 1 chunk whole, pushes its bricks into `changed`, and the level 2 bricks above it are rewritten.

At level 2 the fine chunk (level 1) is `UNLOADED` at snapshot time, so plain `coarse_source` would return `Skip`. The snapshot therefore carries the set $W_{L-1}$ of chunks marked `WholeChunk` at the level below and classifies brick $G$ at level $L$ with `coarse_source_if(L, G, (G >> 2) \in W_{L-1})`, which treats a fine chunk in $W_{L-1}$ as loaded. The level 2 bricks are then snapshotted as ordinary brick values (the generator's, not a downsample), and undo, finest level first, rebuilds level 1 from the restored level 0 and then writes the level 2 bricks back exactly. Test: `undo_after_whole_chunk_rebuild_restores_coarser_levels`.

### 2.5 Atomic undo and redo

Undo and redo issue the entry as a `Command::Restore`; `World::apply_restore` (`crates/lithium-core/src/command/restore.rs`) writes nothing until `restore_preflight` has bounded what the step can allocate. With $B$ the brick snapshots in loaded chunks, $C$ the chunk snapshots and $R$ the objects to recreate:

$$
n_{\text{brick}} = \#\{b \in B : b\ \text{mixed}\} + \sum_{c \in C} \begin{cases} m_c & \text{stored copy} \\ 512 & \text{rebuild marker} \end{cases} + \sum_{r \in R} m_r,
\qquad
n_{\text{chunk}} = \#\{\text{chunks of } B\} + \lvert C\rvert + \lvert R\rvert ,
$$

and requires $n_{\text{brick}} \le$ free bricks, $n_{\text{chunk}} \le$ free chunks and $N_{\text{objects}} - \lvert\text{removed}\rvert + \lvert R\rvert \le$ `MAX_OBJECTS`. Frees are ignored, so the bound is conservative. `insert_packed` allocates the new chunk before releasing the slot's old one, so no step can leave an `UNLOADED` hole.

## 3. Undo memory

### 3.1 Per snapshot

A brick snapshot is a `BrickPatch { level, chunk, brick, value, structure, wear }` with `BrickValue = Empty | Uniform(u8) | Mixed(Box<Brick>)`, an optional 512-byte structure page and the brick's wear entries (`crates/lithium-core/src/command.rs`). Its accounted size (`brick_snap_bytes`, `history.rs`) is

$$
m_{\text{snap}} = s + \begin{cases} 576 & \text{Mixed} \\ 0 & \text{Empty or Uniform} \end{cases} + \begin{cases} 512 & \text{a structure page} \\ 0 & \text{none} \end{cases}
$$

with $s$ = `size_of::<BrickPatch>()`, a few tens of bytes, and 576 the asserted `Brick` size. Natural terrain has no structure page.

### 3.2 Per edit

For a sphere of radius 2 m, section 1.4 gives about 418.5 level 0 snapshots, and 2.1 gives $5^3 = 125$, $3^3 = 27$ and $2^3 = 8$ coarse bricks at levels 1-3 when they are all loaded and in window, so about $K \approx 578$ snapshots. With $x$ of them mixed:

$$
M(x) = sK + 576x, \qquad M(K) \approx 576K \approx 333\ \text{KB} + sK .
$$

The bound is reached only if every snapshotted brick is mixed. Bricks above and below the surface are empty or uniform and cost only $s$, so a typical edit on ground sits well under it.

### 3.3 Strokes and the cap

Within one stroke a key is snapshotted only the first time (`seen_bricks`, `history.rs`), so a stroke's memory is bounded by the *union* of the touched bricks, not by the number of dabs. The history holds

$$
\text{bytes} = \sum_{\text{undo}} M_e + \sum_{\text{redo}} M_e + M_{\text{open}} \le \text{cap} = 2^{28}\ \text{B (256 MiB)}
$$

except that the newest undo entry is always kept (`enforce_cap`, `history.rs`). Undo and redo produce an inverse entry of about the same size (`swap` snapshots the same keys), so undoing does not shrink the total much.

## 4. Save file layout

There is one save format (`SAVE_VERSION` in `crates/lithium-core/src/save.rs`); any other version is refused. The full layout, field by field, is in the module docs of `save.rs` and in [simulation.md §12](simulation.md#12-saves-eviction-and-freezing); this section gives the sizes of the parts that scale with the edits.

The header holds magic, version, voxels per metre, level dims, seed, the generator version and terrain hash (`GeneratorPipeline::stable_hash`, every stage's name and parameters), the content pack's name and version, two `u32` registry versions (recorded, not compared: names map the ids), the clock, the day cycle, the camera, the material name table, the simulation header (rule table by name, water record, heat field), and the wind and sea settings by name.

All integers little endian (module docs of `crates/lithium-core/src/save.rs`).

| Field | Bytes |
|---|---|
| magic `LITHSAVE`, version (`u32`), voxels per metre (must equal 16) | 16 |
| level count $n$ (`u32`) and per level dims x, y, z (`u32`) | $4 + 12n$ |
| seed (`u64`), identity, clock, day, camera, tables, simulation header, wind, sea | varies |
| chunk count $c$ (`u32`), per chunk its delta record (§4.3) and its structure pages | $4 + \sum_j r_j$ |
| object count $k$ (`u32`) | 4 |
| per object: serial `u64`, position 3 x `f64`, rotation 4 x `f32`, velocity 3 x `f32`, angular velocity 3 x `f32`, voxel origin 3 x `i32`, flags `u8`, still steps `u32` and rest steps `u32`, then its bricks: 512 brick refs (`u32`), mixed count $m$ (`u32`), $512m$ material bytes; further-chunk count `u8` (each further chunk adds its own offset and bricks); its structure pages: `u16` count, per page `u16` brick and 512 bytes | $93 + 2052 + 512m + 1 + 2 + 514p$ |
| contact warm starts: count $w$ (`u32`), per contact in key order: owner serial `u64`, other serial `u64` ($2^{64}-1$: the world), sample `u32`, normal 3 x `f32`, normal impulse `f32`, friction impulse 3 x `f32` | $4 + 48w$ |
| placement records: next serial `u64`, count `u32`, per record serial `u64`, pattern name (`u16` + UTF-8), anchor 3 x `i64`, yaw `u16`, extent 3 x `i32`, materials 4 x `u8`, seed `u32`, overlap `u8`, pieces `u32` | $12 + \sum (61 + \lvert\text{name}\rvert)$ |
| applied serial counter (`u64`), falling foliage, pending journal, simulation records, named sections | varies |
| end magic `LITHEND\0` | 8 |

So the size of a save is

$$
\lvert F\rvert = H + \sum_{\text{chunks}} r_j + \sum_{\text{objects}} (2148 + 512\,m_o + 514\,p_o) + W + J ,
$$

with $H$ the header, $W$ the warm starts and $J$ the journal, records and sections. A brick costs 512 bytes on disk instead of 576 in memory, because the 64-byte occupancy mask is rebuilt on load (`Brick::rebuild_occupancy`, called from `read_bricks`). Brick references are written raw; a pool ref indexes the chunk's own mixed list (0..m), so the file is independent of pool indices.

Why only edits: a full dump of the default window would hold every brick and chunk table of every level, hundreds of megabytes ([ARCHITECTURE §9](../../ARCHITECTURE.md#9-application-lithium-app)). An edit save scales with the edited chunks only.

**Validation on load** (`read_bricks` in `save.rs`; `World::read_save` in `save/load.rs`): the chunk count $c$ must satisfy $91\,c \le \lvert F\rvert$ (`MIN_DELTA_RECORD_BYTES`, the smallest delta record), so a corrupt count is refused before anything is reserved; an object's mixed count at most 512; every pool ref below the mixed count; a uniform ref of material 0 rejected (it would break the occupancy invariant); a mixed brick of all air rejected (pool bricks are mixed by invariant); uniform refs canonicalised to their low byte; object count at most `MAX_OBJECTS`, finite transforms and at least one solid voxel (`measure`); one chunk table per object and the objects' $\sum m_o$ bricks fit the empty pools; end magic present. Only then does `World::apply_save` reset the world and install, so a failed load changes nothing.

**Order.** Chunk records are sorted by the key $(\ell, z, y, x)$ over the union of live and stored edited chunks (level 0 only), and object records by serial, so the file is a function of the world's content only (`save_byte_identical`). `EditedChunks` keeps both sets in `BTreeSet`/`BTreeMap` with that key.

**Atomic write.** The file is written to `path.with_extension("tmp")` and renamed over the target (`World::save`).

### 4.1 Level 0 deltas in the edited store

Saves write the same deltas (§4.3).

A stored level 0 chunk $c$ is $\Delta_c = (T, (e_b)_{b \in T}, h, \ldots)$ against a base chunk $G_c$: the generator's level 0 chunk for the world's identity (`DeltaBase::Generated`), or all air (`DeltaBase::Air`, a world without a generator and loaded saves). With $V_b$ the voxels of brick $b$ and $B_b$ its base copy (the content before the first real write, which is $G_c$'s brick $b$ because untouched bricks of a live chunk are $G_c$'s):

- $T$ is the touched mask: bricks a real write reached since $c$ was generated or restored, minus the bricks with $V_b = B_b$ at stash. Every other brick equals $G_c$'s, so restoring is $G_c$ with $T$ overwritten, byte for byte.
- $e_b$ is `Empty` if $V_b$ is all air, `Uniform(m)` if all $m$; otherwise, with $n = |\{v : V_b[v] \ne B_b[v]\}|$, `Sparse` ($64 + n$ bytes: the mask and the $n$ materials in voxel order) when $B_b$ is known and $n \le 448$, else `Full` (512 bytes). 448 is where $64 + n = 512$.
- $h$ is `packed_hash` of the whole chunk at stash. The state hash folds $h$ for a stored chunk and the live chunk's own hash otherwise, so it is the same live or stored and needs no regeneration; restore checks it in debug builds.

A stored chunk costs its table of $|T|$ entries plus $\sum_b \text{payload}(e_b)$ plus structure pages, against the chunk table and $576\,m_c$ bytes of bricks for the whole chunk ($m_c$ mixed bricks). A thin change such as a layer of snow touches many bricks but differs in few voxels of each, so its sparse entries are a small fraction of the whole chunk. While a chunk is live, its touch table and the copies of its touched mixed bricks (576 B each) are held beside it.

A restore with the generator's chunk at hand rebuilds $T$ exactly: for a `Generated` delta, $T$ minus the bricks whose restored content equals $G_c$'s; for an `Air` delta, every brick whose restored content differs from $G_c$'s. Without it (no generator), every brick is marked touched with an unknown base and is stored by its content.

### 4.2 Coarse chunks derived from level 0

With $G_L$ the generator's level $L$ content and $D_0$ the current level 0 content, let $T_0$ be the level 0 bricks with $D_0[b] \ne G_0[b]$: a stored delta's $T$ (its bricks against air for an `Air` delta), a live chunk's touched bricks that differ from their base copies. For $L \ge 1$, with $\operatorname{down}$ the any-rule and its liquid rule ([world-model-math.md §7](world-model-math.md#7-downsample-rules)):

$$
C_L = \{\, b \gg 1 : b \in T_{L-1} \,\}, \qquad
d_L(B) = \operatorname{down}\big(D_{L-1}[2B + \mathbf k],\ \mathbf k \in \{0,1\}^3\big),
$$

$$
T_L = \{\, B \in C_L : d_L(B) \ne G_L[B] \,\}, \qquad
D_L[B] = \begin{cases} d_L(B) & B \in T_L \\ G_L[B] & \text{otherwise.} \end{cases}
$$

$D_L$ is a function of $G$ and $D_0$ alone, so it is the same whatever order chunks were loaded or stored in (`CoarseDerive::derive`, `crates/lithium-core/src/edited/derive.rs`).

**It equals live propagation with everything loaded,** by induction on $L$ given $D^{\text{live}}_{L-1} = D_{L-1}$. Live propagation (§2.3) rebuilds $B$ whenever one of its children changed and climbs on from $B$ only if $B$ changed. A brick never rebuilt holds $G_L[B]$, and none of its children ever changed, so $B \notin C_L$ and $D_L[B] = G_L[B]$. A brick rebuilt at least once holds $\operatorname{down}$ of its children as they are now (every later change of a child rebuilt it again), which is $d_L(B)$; if $B \in C_L$, $D_L[B]$ is $d_L(B)$ when it differs from $G_L[B]$ and $G_L[B] = d_L(B)$ otherwise, the same. The one case left, a brick rebuilt once but with no child in $T_{L-1}$ now, needs a child changed and later written back to exactly its generated content: live propagation keeps $\operatorname{down}$ of the generated children there, which can differ from $G_L[B]$ (the grass-blade seam), and the derivation keeps $G_L[B]$. Both describe unedited terrain.

**Cost.** Deriving level $L$ chunk $K$ generates $K$, each edited level 0 chunk under it ($E$), and each chunk at levels $1..L-1$ that holds a brick of some $C_k$: at most $|E| + \sum_{k=1}^{L-1} \min(|E|, 8^{L-k}) + 1$ generations. A level 3 chunk over 100 edited chunks needs at most $100 + 64 + 8 + 1 = 173$. Which coarse chunks to derive is one lookup in a count of edited level 0 chunks per coarse chunk, kept per coarse level as level 0 chunks enter or leave the union of the live and stored sets (`EditedChunks::has_edits_under`); collecting the inputs takes one range of the live set and one of the stored set per z slab of level 0 chunks under $K$ ($2^L$ slabs, rather than $4^L$ rows), only then. The snapshot shares each stored delta's voxels (`Arc`, no copy) and hashes the fingerprint in the same pass.

**Staleness.** The snapshot carries a fingerprint: a hash, in key order, of each edited level 0 chunk's coordinate and its content hash $h$ (stored) or its touched mask and touched bricks (live). The streamer compares it again at insertion (`World::coarse_fingerprint`); a difference means the inputs changed while the worker ran (equal inputs give equal fingerprints; unequal inputs collide with probability about $2^{-64}$).

**The upward rebuild at insertion** (`World::insert_derived`) recomputes, in the loaded chunk $P$ at level $L+1$ above the inserted chunk $K$, each brick above a brick of $T_L \cap K$, and climbs on from the ones that change. It is skipped when it would write nothing: $P$ holds $D_{L+1}$ of the inputs with fingerprint $f_P$ (it was inserted by a derivation and nothing wrote, replaced or unloaded it since: `EditedChunks` keeps $f_P$ per such chunk and forgets it on any store into the chunk, `install`, eviction or window move), $f_P$ equals $P$'s fingerprint now, and $K$'s snapshot fingerprint equals $K$'s now. Then $K = D_L$ and $P = D_{L+1}$ of the same level 0 state, and for each rebuilt brick $B$ above $T_L \cap K$, $B \in C_{L+1}$ and $P[B] = D_{L+1}[B]$, which is $d_{L+1}(B)$, or $G_{L+1}[B] = d_{L+1}(B)$ when they agree: the rebuild's value. So nothing changes and nothing climbs. On a flight back the coarser windows reach an edited place first, so every chunk under it meets a loaded chunk above it; skipping no-op rebuilds avoids redundant downsampling on the main thread. Test: `coarsest_first_streaming_skips_only_rebuilds_that_write_nothing` (`edited/tests_derive.rs`: coarsest first gives the same chunks with rebuilds skipped; an edit made while a level 1 chunk is away still reaches the level 2 chunk above it when the level 1 chunk loads).

### 4.3 Delta saves

A chunk whose delta is empty (a `Generated` delta with $T = \emptyset$ and no structure pages, for example a carve that was filled back with the generator's material) is not written: loading it would give the generator's chunk anyway.

A save writes each edited level 0 chunk $c$ (live or stored) as one record: its coordinate, its base (`Generated` or `Air`), $T$, each $e_b$ ($1$ byte of form; $+1$ for `Uniform`; $+64+n$ for `Sparse`; $+512$ for `Full`), $h$, the kind and the mixed brick count, then the structure pages ($2 + 514$ bytes each). A record is $89 + |T| + \sum_b \text{payload}(e_b) + 2$ bytes plus pages; no coarse chunk is written. Loading needs no generation: $h$, the kind and the mixed count are in the record.

**One form per content.** For content $V$ and the generator's chunk $G_c$ the canonical delta is $T^\ast = \{b : V_b \ne G_c[b]\}$ with each $e_b$ encoded against $G_c[b]$ (§4.1's rule with $B_b = G_c[b]$). The store's delta is $T^\ast$ whenever every base copy is known, because a known copy is $G_c[b]$ and untouched bricks equal $G_c$'s (`ChunkDelta::is_exact`). A brick of unknown base (a chunk installed whole, written while unloaded) or an `Air` delta in a world with a chunk base is not, so the save generates $G_c$ once and encodes $V$ against it (`World::save_delta`). The bytes are then a function of the edited content alone, live or stored, whatever the history (tests `every_delta_form_round_trips_through_a_save`, `unknown_bases_save_as_known_ones`, `a_restored_chunk_is_not_written`). A world without a chunk base writes `Air` deltas: $T = \{b : V_b \text{ not all air}\}$, by content.

**Renumbered materials.** A content pack may renumber materials between save and load (the name tables map them). An `Air` delta's $h$ is recomputed at load from its own bricks. A `Generated` delta's $h$ covers $G_c$'s voxels too, so it is marked stale and `World::resolve_stale_hashes` regenerates $G_c$, applies the delta and hashes the result: the streamer calls it on every update after installing its generator (the app switches generators after `apply_save` when the save's seed differs), and so does `World::set_chunk_base`. Until then the state hash would read the saved $h$; nothing hashes in between in the app (test `renumbered_materials_rehash_on_the_generator`).

### 4.4 A chunk repair (networking)

A repair of loaded chunk $c$ to a target delta $D$ (or the generator's
chunk) builds the target $V^\ast = G_c$ patched by $D$ and writes exactly
the bricks $\{b : V^\ast_b \ne V_b \lor P^\ast_b \ne P_b\}$ ($P$ the
structure pages) through the store funnel, then propagates the brick
range they span. Its chunk hash afterwards is $D$'s $h$. An equal chunk
writes nothing (tests in `edited/repair.rs`).

## 5. The walking sweep

### 5.1 Body and voxel range

The sweep is `lithium_core::sweep::sweep_aabb` (`crates/lithium-core/src/sweep.rs`) and the walker (`lithium_entity::Walker`, `crates/lithium-entity/src/walker.rs`, at the fixed 1/120 s step) calls it; a cell is solid when its level 0 voxel is not air, foliage or a flowing material, *or* an object voxel covers its centre (the objects part is on [objects-physics-math.md](objects-physics-math.md#boxes-against-objects)). The player box has feet $\mathbf f$, width $W = 0.6$ m, height $H = 1.8$ m (`player.toml`'s `width_m` and `height_m`):

$$
\text{box} = [\mathbf f - (W/2, 0, W/2),\ \mathbf f + (W/2, H, W/2)] .
$$

The corners are kept relative to a level 0 anchor voxel $\mathbf a$ (the chunk under the feet, `Aabb::standing_at`, moved along by whole chunks after each move by `Aabb::reanchored`), so every quantity below is in metres from $\mathbf a / 16$ and stays small. Its level 0 voxel range is $[\mathbf a + \lfloor 16\,\mathbf{min} \rfloor,\ \mathbf a + \lceil 16\,\mathbf{max} \rceil - 1]$ (`Aabb::voxels`, `sweep.rs`), and a blocking layer $j^*$ places the face at $(j^*_i - a_i)/16 - \varepsilon$. Relative to the anchor the $f32$ spacing near the box is at most $2^{-21}$ m (corners below 8 m), far below $\varepsilon$. A layer of the leading face holds at most $11 \times 30 = 330$ voxels.

### 5.2 One axis

`move_axis` (`sweep.rs`) moves the box by $\Delta$ along axis $i$. For $\Delta > 0$ it tests the layers

$$
j = \text{hi}_i + 1,\ \dots,\ \lceil 16(\text{max}_i + \Delta) \rceil - 1
$$

nearest first, each over the box's range on the other two axes. At the first solid layer $j^*$ it places the face at $j^*/16 - \varepsilon$ with $\varepsilon = 10^{-4}$ m (`SKIN`) and reports blocked; otherwise it moves the full $\Delta$. $\Delta < 0$ is symmetric. Because every layer the face crosses is tested, this is an exact swept test for an axis-aligned move against the voxel grid, at a cost of (layers crossed) x (face voxels). Axes are resolved x, z, then y (`sweep_aabb`), so diagonal moves are a staircase of axis moves.

Vertical: $v_y \leftarrow \max(v_y - g\,\Delta t, -50)$ with $g = 20$ m/s²; a jump sets $v_y = 6.5$ m/s, a peak height of $v^2/2g \approx 1.06$ m. Horizontal speed is 4.5 m/s, 9 m/s sprinting. The walker moves the box once per fixed step, $\Delta t = 1/120$ s, so a sprinting move is at most 0.075 m.

### 5.3 Step-up

When a horizontal move is blocked and the player is on the ground (the walker then passes `step_height` = 0.5 m), `step_up` (`sweep.rs`) tries $k = 1..8$ voxels:

```
base = floor(16 * min_y)
for k in 1..=8:
    raised = box lifted so that min_y = (base + k)/16 + ε
    if not free(raised): continue
    moved = raised; blocked = move_axis(moved, Δ)   # the swept test of 5.2
    if not blocked: box = moved; return stepped
```

Testing only the two *endpoint* boxes (`free(raised)` and `free(raised + Δ)`) would miss thin walls between them: along the move axis, `raised` occupies $[a, a + W]$ and the destination $[a + \Delta, a + \Delta + W]$, so a wall occupying $[w, w + \tau]$ is missed by both when $a + W \le w$ and $w + \tau \le a + \Delta$, which is possible iff

$$
\tau \le \lvert\Delta\rvert - W .
$$

A move shorter than the box width $W$ cannot skip a wall, and the walker's 0.075 m steps are far below $W = 0.6$ m. `sweep_aabb` takes any $\Delta$, though, and a caller with a long move (a low frame rate, a fast box) would skip walls up to $\lvert\Delta\rvert - W$ thick under an endpoint test. Running `move_axis` on the raised box and accepting the step only if it is unblocked tests every intermediate layer, so the result does not depend on the move's length.

### 5.3a Step-down

`step_up` only runs while the walker is on the ground (`step_height` is 0 in the air). Walking down a voxel slope, the box leaves each step's edge with only gravity's first step of fall, $v_y \Delta t = g\,\Delta t^2 \approx 1.4$ mm at 120 steps/s, less than one voxel, so `landed` is false for that step: the box floats a hair above the lower floor, inside the floor's voxel row, and the next horizontal move is blocked by that row with no step allowed. Without a fix the walker would stall, slide, land, step, and stall again at the next edge; on a diagonal the edges of both axes alternate and the stalls come twice as often.

`snap_down` (`crates/lithium-entity/src/walker.rs`) prevents it: when the walker was on the ground, is not in liquid, did not jump and did not land this step, the box is swept down from where the move ended by

$$
s = \frac{n + \tfrac12}{16} + \varepsilon \approx 0.53\ \text{m}, \qquad n = \lfloor 16\,\text{step\_m} \rfloor = 8,
$$

with no step and the same object test. If that sweep is blocked (a floor within one step), its box is kept, the walker stays on the ground and $v_y$ is zeroed; otherwise the first sweep's box is restored and the walker falls. The first sweep's horizontal contacts are kept either way, so pushing objects is unchanged. Test `walking_diagonally_up_and_down_a_slope_never_stalls` (`lithium-entity/src/player/tests.rs`): diagonal staircases, walked up then down, never stall, never drop while climbing, and never leave the ground while descending.

### 5.4 Unloaded neighbours

`World::sample_solid` reads an `UNLOADED` chunk as air (`get_voxel` returns 0). Checking only the level 0 chunk under the feet would allow a box near a chunk border or moving quickly to enter an unstreamed neighbour and fall through terrain. `region_loaded` (`sweep.rs`) takes the box $B$ and the step's reach $\mathbf d = (\Delta_x, v_y\Delta t, \Delta_z)$, plus the same reach lifted by the step height, and the sweep returns `SweepError::Unloaded`, so the walker holds still (no move, no velocity change), unless every level 0 chunk overlapping $B \cup (B + \mathbf d)$ is loaded: chunk range $\lfloor 16\min(B, B+\mathbf d) / 64\rfloor$ to $\lfloor (\lceil 16\max(B, B+\mathbf d)\rceil - 1)/64\rfloor$ per axis (test `unloaded_terrain_below_holds_the_player_still`).

## 6. Paint cadence and radius steps

A dab at time $t$ with brush centre $\mathbf c$ is applied iff it is the first of the stroke, or

$$
t - t_{\text{last}} \ge 50\ \text{ms} \quad\text{and}\quad \lVert \mathbf c - \mathbf c_{\text{last}} \rVert \ge \max\!\left(\tfrac{r}{4},\ \tfrac{1}{16}\ \text{m}\right)
$$

(`EditTool::update`, `crates/lithium-app/src/editing.rs`), so at most 20 dabs per second. The radius after $n$ wheel steps is $r_n = \operatorname{clamp}(r_0 \cdot 1.2^{n}, 0.1, 8)$ m (`Brush::scroll`, `crates/lithium-app/src/brush.rs`); the full range is $\ln 80 / \ln 1.2 \approx 24$ steps.

## 7. Tests

| Test | File | Pins down |
|---|---|---|
| `sphere_affects_exactly_the_voxels_inside` | `crates/lithium-core/src/edit.rs` | Centre test, interior bricks stored uniform, pools return to empty |
| `box_edit_and_clipping` | `edit.rs` | Box membership, window clipping |
| `cylinder_matches_brute_force_and_coverage_is_sound` | `edit.rs` | 1.3 soundness |
| `region_loaded_check` | `edit.rs` | `edit_region_loaded` |
| `brick_propagation_matches_whole_chunk_rebuild` | `crates/lithium-core/src/propagate.rs` | 2.3 equals whole-chunk downsampling |
| `undo_restores_voxels_and_pools_and_redo_reapplies` | `crates/lithium-core/src/history/tests.rs` | Snapshot and `swap` |
| `command_quantisation` | `crates/lithium-core/src/command/tests.rs` | Section 8: rounding, idempotence, on-grid brushes keep their voxels, pose units |
| `commands_on_unloaded_terrain_are_refused_not_treated_as_air`, `a_restore_needing_level0_terrain_is_refused_whole` | `command/tests.rs` | Refusal covers the whole brush; nothing changes |
| `applied_commands_are_logged_while_recording`, `undo_is_a_command` | `command/tests.rs` | The log; undo and redo are `Restore` commands that replay to the same voxels |
| `serials_are_assigned_by_the_authority_and_carried_by_commands`, `a_cut_carries_its_serial_and_launch_velocity` | `command/tests.rs` | Serials and launch state |
| `memory_cap_drops_oldest`, `the_newest_entry_survives_a_tiny_cap` | `history/tests.rs` | 3.3 |
| `a_stroke_snapshots_each_brick_once_and_undoes_as_one_step` | `history/tests.rs` | Stroke deduplication |
| `undo_skips_coarse_chunks_that_left_their_window` | `history/tests.rs` | Window limit of undo |
| `save_load_round_trip`, `uniform_and_empty_edited_chunks_load_as_sentinels`, `corrupt_brick_refs_are_rejected_or_normalised` | `crates/lithium-core/src/save/tests.rs` | Section 4 |
| `edited_chunks_survive_leaving_the_window`, `put_chunk_outside_the_window_stores_it` | `crates/lithium-core/src/edited/tests.rs` | Edited store |
| `stash_then_restore_gives_the_same_chunks`, `a_brick_written_back_to_its_base_is_dropped`, `without_a_base_chunks_are_stored_against_air`, `a_whole_chunk_compacts_after_one_restore`; `every_form_round_trips` | `edited/tests_delta.rs`; `edited/delta.rs` | 4.1 |
| `a_derived_coarse_chunk_equals_live_propagation`, `derivation_is_independent_of_residency_and_stream_order`, `a_crater_stays_visible_from_400_m`, `coarsest_first_streaming_skips_only_rebuilds_that_write_nothing` | `edited/tests_derive.rs` | 4.2 |
| `every_delta_form_round_trips_through_a_save`, `unknown_bases_save_as_known_ones`, `renumbered_materials_rehash_on_the_generator`, `a_restored_chunk_is_not_written` | `edited/tests_save.rs`; `save/tests.rs` | 4.3 |
| `falls_lands_steps_up_and_stops_at_walls`, `start_inside_terrain_pushes_up` | `crates/lithium-entity/src/player/tests.rs` | 5.2, 5.3 |

Additional regression tests: `undo_after_whole_chunk_rebuild_restores_coarser_levels` (`history/tests.rs`), `only_real_changes_mark_chunks_edited` (`world/tests.rs`), `undo_at_a_full_pool_changes_nothing`, and `redo_of_a_cut_at_the_object_cap_changes_nothing`.

## 8. Command quantisation

Commands carry integers (`crates/lithium-core/src/command/fixed.rs`). With $u = 16$ voxels per metre and a fixed-point quantum of $1/256$ voxel,

$$
q = 256\,u = 4096 \ \text{units per metre},\qquad
\hat x = \operatorname{round}(q\,x) \in \mathbb Z_{32},\qquad
x' = \hat x / q ,
$$

for every brush coordinate and length (`fixed_dvec` / `dvec_m` for positions from `f64` metres, `fixed_m` / `metres` for lengths), so $\lvert x' - x\rvert \le 1/8192$ m. Positions (brush centres and corners, gust centres) are `i64`: $\pm 2^{63}/q$ is far past the world's edge, and every point inside it ($\lvert x \rvert \le 1.34 \times 10^8$ m, $q x < 2^{40}$) converts exactly in `f64` (whereas `i32` ended at $\pm 524$ km). Lengths stay `i32` (up to 524 km). Radii and half heights are at least one unit. A cylinder axis $\mathbf a$ is stored as $\operatorname{round}(2^{20}\,\mathbf a/\lVert\mathbf a\rVert)$ and renormalised when applied. Object positions use the same quantum in `i64` (`FixedPose`), quaternion components $\operatorname{round}(2^{30} q_i)$ renormalised on use, velocities and angular velocities $1/4096$ m/s and rad/s.

Determinism: `to_edit` computes $x' = \hat x / 4096$ in `f32`. Integer-to-float conversion and division by a power of two are exact while $\lvert\hat x\rvert < 2^{24}$ (4096 m) and correctly rounded beyond, and every later step (`contains_voxel`, `coverage`) uses only `+ - * /` and comparisons, which IEEE 754 defines exactly, with no fused multiply-add (Rust never contracts). So every machine derives the same voxel set from the same command. Rounding is idempotent: `from_edit(to_edit(c)) = c` (`command_quantisation`).

A brush on the grid ($q\,x \in \mathbb Z$ for every value) survives the round trip unchanged, so its voxel set is unchanged. A brush off the grid moves by at most $1/8192$ m, which changes a voxel only if its centre lay within that distance of the surface.

## 9. The fill rule

For a brush of material $m \ne 0$ with voxel set $S$ (the centre test), a replace writes $v \mapsto m$ for every $v \in S$. A fill writes only where the old material $o(v)$ is open:

$$
v \mapsto \begin{cases} m & v \in S \ \text{and}\ \bigl(o(v) = 0 \ \lor\ (\lnot\operatorname{flows}(m) \land (\operatorname{cover}(o(v)) \lor \operatorname{flows}(o(v))))\bigr) \\ o(v) & \text{otherwise,} \end{cases}
$$

where $\operatorname{cover}$ is `MaterialRegistry::replaceable` (grass blades, flowers, saplings; the building framework's placements use the same predicate, so both paths agree). A placed liquid writes into air only. The predicate depends only on the two bytes and the material table, which the world's registry closes at the first step, so a 256-entry table built once per edit (`Writable`, `edit.rs`) gives the same voxel set on every machine. A fill of $m$ over its own liquid writes nothing ($o(v) = m$ is skipped like every unchanged voxel); a remove ($m = 0$) writes $S$ in either mode. The water's mass stays exact because every liquid voxel a fill overwrites is a journal change the water core displaces.

**The connected fill.** Let $W = \{v \in S : \text{the fill may write } v,\ o(v) \ne m\}$, clipped to the edit's span in the level 0 window, and let $s$ be the start voxel. The connected fill writes $C(s)$, the connected component of $s$ in $W$ under face adjacency ($\lVert u - v\rVert_1 = 1$), or nothing when $s \notin W$. $C(s)$ is a set defined by $W$ and $s$ alone, so the depth-first walk that finds it (`connected_reach`) gives the same voxels in any visiting order, and $W$ depends only on the shape's centre test, the bytes and the material table, as above. A placed liquid has $W$ = the air in $S$, so water never crosses a solid voxel to reach air on the other side. Cost: one read per voxel of $W$ plus six neighbour tests, at most $|S|$ (about 17,000 voxels for the 1 m brush, 8.8 million for the 8 m one).

## Read next

- [editing.md](editing.md): the high-level page
- [world-model-math.md](world-model-math.md): brick references and the any-rule
- [streaming-math.md](streaming-math.md): edited store memory and restore order
- [objects-physics-math.md](objects-physics-math.md): what a cut object does next
- [destruction-math.md](destruction-math.md): the force fill that writes arbitrary voxel sets
- [README.md](README.md): all systems
