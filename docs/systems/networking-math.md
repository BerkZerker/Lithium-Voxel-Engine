# Networking: the maths

The protocol, the timing rules, the quantisation, the bandwidth and
capacity estimates, and the cross-platform physics limits behind
[networking.md](networking.md). Rates and capacities below are analytical
estimates, not measurements.

## Contents

1. [Notation](#1-notation)
2. [Protocol](#2-protocol)
3. [Timing](#3-timing)
4. [Quantisation](#4-quantisation)
5. [Bandwidth](#5-bandwidth)
6. [Capacity estimates](#6-capacity-estimates)
7. [What the server simulates](#7-what-the-server-simulates)
8. [Cross-platform physics determinism](#8-cross-platform-physics-determinism)
9. [Desync detection](#9-desync-detection)
10. [Tests](#10-tests)

## 1. Notation

$\Delta t = 1/120$ s is one step. $S$ is a step number (the world clock,
`WorldClock::step`). $F$ is the server's frontier, $C$ a client's clock.
$K = 120$ is the checkpoint period in steps. $R$ is a round trip in
seconds, $r = \lceil R / \Delta t \rceil$ in steps. $N$ is the number of
connected players.

## 2. Protocol

**Channels** (renet, both directions): 0 reliable ordered (every message
below) and 1 unreliable (configured, carries nothing). renet slices a
reliable message into 1,200-byte pieces and resends unacknowledged ones
after 300 ms. Channel 0 holds at most 256 MiB unacknowledged per client
(`RELIABLE_MEMORY`); each side may send 64 KiB per update
(`BYTES_PER_UPDATE`). The server sends a join snapshot in 64 KiB parts
only while `channel_available_memory` has room.

**Encoding.** Little endian. Each message starts with a one-byte tag.
`str` is a `u16` length and UTF-8; `bytes` a `u32` length and the bytes;
`IVec3` three `i32`. Commands use the recording codec's binary form of a
command (`lithium_core::command::codec::encode_command`: `u8` kind, then
the kind's fields), so the wire and `--record` agree on every command.

| Tag | Message | Direction | Fields |
|---|---|---|---|
| 1 | `Info` | S→C | `u32` protocol, `u64` seed, `str` server name |
| 2 | `Reject` | S→C | `str` reason |
| 3 | `Welcome` | S→C | `u16` client id, `u64` player serial (`u64::MAX`: none), `u64` snapshot step, `u32` snapshot length |
| 4 | `SnapshotPart` | S→C | `u32` offset, `bytes` part |
| 5 | `Commands` | S→C | `u32` count, per entry: `u64` step, `bytes` command (its own `u16` origin, `u32` seq, `u8` kind and fields) |
| 6 | `Frontier` | S→C | `u64` step |
| 7 | `Checkpoint` | S→C | `u64` step, `u8` settle water (0 or 1), `u32` count, per changed chunk: `IVec3`, `u64` hash; `u32` count, per repair this client asked for: `IVec3`, `u8` 0 unedited / 1 record, then `bytes` the save's level 0 chunk record with its structure pages |
| 8 | `Refused` | S→C | `u32` seq, `str` reason |
| 64 | `Hello` | C→S | `u32` protocol, identity (below), `str` name |
| 65 | `Request` | C→S | `u32` seq, `u8` kind (0 command, 1 undo, 2 redo, 3 stroke begin, 4 stroke end, 5 cut and hold), the command (a cut for 5), `u8` undoable (kind 0 only) |
| 66 | `NeedRepair` | C→S | `u64` step, `u32` count, `IVec3` each |

**Identity** (`NetIdentity`, compared field by field): `u32` generator
version, `u64` pipeline hash for the server's seed, `str` pack name,
`str` pack version, `u32` material table version, `u32` command table
version, `u32` pattern table hash, `u32` rule table version, `u32` tick
rate. The protocol version is `PROTOCOL_VERSION` (currently 5); the renet
`protocol_id` is the same number hashed with the engine version, so
builds that cannot talk never connect.

## 3. Timing

**Stamping.** The server applies a request at its clock $S$; the command
is logged at $S$ and runs at the head of step $S$ on every client. After
its steps the server sends $F$ = its clock. Invariant: every command with
step $< F$ has been sent before `Frontier(F)`.

**The client's limit.** A client may run step $S$ only if $S < F$ and
$S$ is not a checkpoint it has not finished:
$$ \text{limit} = \min(F,\ S_\text{next checkpoint}) .$$
The session's pacer keeps its backlog while the limit holds it; when
the limit rises, the backlog runs (up to the pacer's one-second cap).

**Lag and catch-up.** A client wants to run $L = r + 2$ steps behind $F$
(the jitter buffer: 2 steps, 17 ms beyond a round trip). If after its
paced steps $F - C > L + 12$, it runs up to $\min(F - C - L, 120)$ extra
steps that frame (catch-up at most one second a frame). With no
messages, it stops at $F$ and the world pauses on that client.

**Checkpoints.** $S$ is a checkpoint iff $S \bmod K = 0$. With the tick
rate dividing 120 (`SimConfig::tps_valid`), every checkpoint starts a
tick, so a save there holds no half-run period (`Session::finish_period`
runs no step). The checkpoint state of step $S$ is the world just
before step $S$ runs with every command stamped $S$ applied.

- Server: with `step_limit = S` its steps stop at $S$; it applies the
  requests that arrived, captures (digests, snapshots, repairs) and then
  runs step $S$ at once, so nothing else is stamped $S$.
- Client: with `step_limit = S`, once $F > S$ it calls
  `Session::apply_due` (all commands stamped $S$), then settles water if
  the checkpoint says so, compares digests, installs repairs stamped $S$,
  and lifts the limit.

**Prediction lead.** The server's clock is about $F + r/2$ now, and an
input sent now arrives at about $F + r$. The client predicts its player
to step
$$ P = F + r + 1 $$
from its confirmed step $C$, replaying its unapplied inputs, each from
the step $P_i$ it was sent at (the server applies it at about $P_i$ when
the estimate holds). Steps replayed per frame: $P - C \approx 2r + 3$;
at a 50 ms round trip, $r = 6$, 15 walker steps of about 3 µs
(characters-math §5): 45 µs a frame.

**Visual correction.** When a new prediction's position differs from
the last drawn one by $\delta$, the camera keeps the difference as an
offset that decays as $e^{-t/0.1\,\text{s}}$, snapped above 1 m.

## 4. Quantisation

| Quantity | Wire form | Step | Source |
|---|---|---|---|
| Player input look | `u16` of $2^{-16}$ turns | 0.0055° | `PlayerInput::quantised` |
| Player correction position | `i64` per axis, $2^{-12}$ m | 0.24 mm | the entity hash's precision (characters-math §3) |
| Player correction yaw | `i32` of $2^{-16}$ rad | | as the hash |
| Player correction velocity | `i32` per axis, $2^{-10}$ m/s | 1 mm/s | as the hash's vertical speed |
| Commands | as recorded (fixed point, `command::fixed`) | 1/4096 m | fixed-point command codec |
| Chunk hash | `u64` (`StableHasher`) | | `World::chunk_hash` |

A correction applied on a machine that agrees with the server moves the
player by less than $2^{-13}$ m, so on one architecture corrections are
no-ops to the hash's precision, and they replay.

## 5. Bandwidth

Per message, UDP and IP add 28 bytes and renet and netcode about 30 a
packet; renet packs every message of an update into packets of up to
1,200 bytes.

| Item | Bytes | Rate | Per client |
|---|---|---|---|
| A command entry header | 18 (step 8, length 4, origin 2, seq 4) | | |
| A brush edit | 18 + about 30 | when painting, at most 20 a second (`PAINT_INTERVAL`, 50 ms) | up to 1 KB/s per painting player |
| A player input | 18 + 1 (kind) + 2 (handler) + 4 (length) + 17 (serial 8, flags 1, axes 2, angles 4, glider stick 2) = 42 | keys at once, look and the glider stick at most 20 a second | up to 0.8 KB/s per moving player |
| A player correction | 18 + 7 + about 100 (the entity record, floats as bits) = 125 | once a second per player | 125 B/s per player |
| Frontier | 9 | once per server update (60-120 a second) | 0.5-1.1 KB/s |
| Packet overhead | about 58 | one packet per server update with data | 3.5-7 KB/s |
| Checkpoint | 13 + 20 per changed chunk | once a second | about 0.1-2 KB/s (a big fire changes tens of chunks a second) |
| Join snapshot | the save: the edited chunks' deltas, objects, players and simulation records | once | sent in 64 KiB parts as the channel has room |
| Repair | the chunk's save record (its delta from the generator, structure pages) | only on a mismatch | |

Downstream per client with $N_m$ moving players of $N$:
$$ B_\text{down} \approx 5\ \text{KB/s} + 0.8\,N_m + 0.13\,N\ \text{KB/s} .$$
The server sends that to every client:
$$ B_\text{server} \approx N\,B_\text{down} = O(N^2) .$$

| Players $N$ (all moving) | Per client down | Server up |
|---|---|---|
| 4 | 8.7 KB/s | 35 KB/s (0.28 Mbit/s) |
| 8 | 12 KB/s | 100 KB/s (0.8 Mbit/s) |
| 16 | 20 KB/s | 320 KB/s (2.6 Mbit/s) |
| 32 | 35 KB/s | 1.1 MB/s (9 Mbit/s) |
| 64 | 64 KB/s | 4.1 MB/s (33 Mbit/s) |

Upstream per client: its inputs and requests, about 1-2 KB/s.

Every client receives every player's inputs, so the server's upload grows
with $N^2$.

## 6. Capacity estimates

Estimates from reasoning, for a server that simulates one window (§7):

| Resource | Estimate | Reasoning |
|---|---|---|
| Server RAM | 0.3-1 GB | a one-level 31-chunk window (124 m) of the default world: tens of thousands of chunks, most uniform; the brick pool for one level is a fraction of a client's, which holds several levels |
| Server CPU, idle world | under 10 % of a core | the tick at 20 TPS on a quiet window (fire and water asleep), physics on few objects |
| Server CPU, busy world | one core or more | a big live fire's tick can reach 16-64 ms, i.e. 30-130 % of a core at 20 TPS |
| Server CPU per player | about 0.04 % of a core | the walker, $120 \times 3\,\mu s$ = 0.36 ms a second, plus request validation and encoding (tens of µs a second) |
| Server bandwidth | §5's table | quadratic in $N$ without interest management |
| Players per server | about 32 | bandwidth (9 Mbit/s up at 32 players fits a 100 Mbit/s link but a home upload of 10-20 Mbit/s only just) and one shared window (players must stay within about 60 m of the median to edit) |
| Clients per netcode server | 1,024 | renetcode's `NETCODE_MAX_CLIENTS` |

## 7. What the server simulates

The server runs the full world in its level 0 window: generation, the
tick simulation and physics. The save and the repairs therefore come
directly from an authoritative world, and for a listen server it is the
host's own world anyway.

| Cost | Estimate |
|---|---|
| CPU while players cluster | low: they share one window |
| CPU for a player far from the others | a whole client's simulation: generation as they move (a few ms of a core per new chunk) and the tick (1-10 % of a core quiet, more in fires). The dedicated server does not do this: its window follows the median of its players' positions and a command outside it is refused |
| RAM | 0.3-1 GB for the window |
| Trust | full: the server's world is the truth |

The server talks to its world through `NetHost`, so a server over a
different kind of world implements that trait.

## 8. Cross-platform physics determinism

Clients run their own object physics from the deterministic command
stream. It is deterministic on one CPU architecture (the same binary on
the same CPU gives the same bits on 1 and N threads) but not across x86
and ARM:

1. **glam's SIMD types round differently per architecture.** glam 0.34
   implements `Quat` and `Vec4` with SSE2 on x86 and NEON on aarch64. The
   NEON quaternion product uses `vfmaq_f32`, a fused multiply-add rounded
   once, where SSE2 rounds the product and the sum separately; the NEON
   4-wide dot product is a horizontal add (`vaddvq_f32`) where SSE2 adds
   $(x+z)+(y+w)$. The object physics uses `Quat`, so an object's rotation
   can differ in the last bit after one step, and contacts amplify that.
2. **The platform's maths library.** Rust's `f32::sin`, `cos`, `exp` call
   the system libm (glibc on Linux, Apple's on macOS), which may differ in
   the last bit. The object physics calls none of them; the walker
   (`lithium-entity/src/walker.rs`) calls `sin`, `cos` and `exp`.
3. **What is already safe**: `+ - * /` and `sqrt` are correctly rounded
   IEEE 754 on both; rustc never contracts `a * b + c` into an FMA unless
   `mul_add` is written (`.cargo/config.toml`); no `target-cpu=native`;
   the solver merges in a fixed order (thread-count independent);
   denormals are not flushed on either by default.

What keeps a machine's world correct despite this: the authority issues
`Stamp { serial, pose }` and `Despawn`, so the voxels an object turns into
are the same everywhere ([networking.md §12](networking.md#12-objects-and-physics));
`lithium.player_state` corrections pull a drifted player back; per-chunk
content hashes ignore object poses, so a difference in flight is not
reported as a desync. Between x86 and ARM an object in flight may sit a
little differently until it is stamped.

## 9. Desync detection

At checkpoint $S$ the server sends $H_S = \{(c, h_c)\}$ for every level 0
chunk $c$ changed since checkpoint $S - K$ (from `World::changed_chunks`;
only changed chunks are hashed, `ServerHashes`).
The client keeps the server's last known hash of every chunk the server
reported, $\hat h_c$ (the joiner starts from the snapshot's edited
chunks). At its checkpoint $S$ it compares every $c$ in
$$ D = \operatorname{keys}(H_S) \cup \text{changed}_\text{client}(S - K, S] $$
with its own $h'_c$:
$$ h'_c = \begin{cases} \text{chunk\_hash}(c) & c \text{ live or stored} \\ \bot & \text{otherwise (never loaded: unedited here)} \end{cases} $$
against $\hat h_c$ ($\bot$ if the server never reported it: unedited
there). Unedited on both sides counts as equal, so the generator's hash
is never computed. $D$ also holds the client's stale set $Z$. For each
$c \in D$ not already asked for:
$$ h'_c = \hat h_c \Rightarrow c \notin Z; \qquad h'_c = \bot \ne \hat h_c \Rightarrow c \in Z; \qquad \bot \ne h'_c \ne \hat h_c \Rightarrow \text{ask for } c , $$
at most 64 chunks a request (the rest wait a checkpoint). So a chunk the
server changed out of this client's window is fetched once it loads
(`ClientHashes`).

Cost per checkpoint: server, one `chunk_hash` per changed chunk (a pack
and a pass over its mixed bricks, about 0.1 ms for a busy chunk:
estimate); client, the same for its changed chunks and the reported
ones it holds.

## 10. Tests

| Test | Pins |
|---|---|
| `every_message_round_trips`, `junk_is_an_error_never_a_panic` | every message round-trips; a truncated or unknown message is an error, never a panic |
| `identity_mismatch_names_the_field` | each identity field difference is reported by name |
| `prediction_corrects_a_misprediction` | §3's prediction lead and the replay of unapplied inputs |
| `forced_desync_is_detected_and_repaired` | §9's comparison and repair |
| `an_unsecured_login_survives_a_long_world_load` | the 120 s unsecured timeout |
| integration ([networking.md §22](networking.md#22-tests)) | the whole loop over renet's in-memory link |
