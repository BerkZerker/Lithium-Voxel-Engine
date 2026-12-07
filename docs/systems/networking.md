# Networking: multiplayer

Players on several machines share one world: they see each other move,
their digging, building and other world commands replicate, a player
can join a world in progress, the server saves the world, and a client
that falls out of step is found and repaired chunk by chunk. One
player's game can host (a listen server) or a headless dedicated server
can run the world; both are the same server code.

The engine side (`lithium-net`, core and entity support), the dedicated
server (`lithium-server`), and the app's host and join modes (`--host`,
`--join`, the Multiplayer menu screen, `/host`, `/join`, `/leave`,
`/players`, and remote player figures) are tested headless (§22). The
protocol, timing, quantisation and bandwidth arithmetic are on
[networking-math.md](networking-math.md); this page has no equations. The
engine constraints that make the design work are in
[networking-readiness.md](networking-readiness.md).

## Contents

1. [Goals and requirements](#1-goals-and-requirements)
2. [The model: send what a save stores](#2-the-model-send-what-a-save-stores)
3. [Roles: host, dedicated server, client](#3-roles-host-dedicated-server-client)
4. [Transport](#4-transport)
5. [Handshake](#5-handshake)
6. [Time: steps, the frontier and checkpoints](#6-time-steps-the-frontier-and-checkpoints)
7. [Commands: requests, validation, ordering](#7-commands-requests-validation-ordering)
8. [Joining a world in progress](#8-joining-a-world-in-progress)
9. [Players: inputs, prediction, corrections](#9-players-inputs-prediction-corrections)
10. [Remote players' figures](#10-remote-players-figures)
11. [Desync detection and repair](#11-desync-detection-and-repair)
12. [Objects and physics](#12-objects-and-physics)
13. [What the server simulates](#13-what-the-server-simulates)
14. [Saves on the server](#14-saves-on-the-server)
15. [Scale and cost](#15-scale-and-cost)
16. [Single player does not change](#16-single-player-does-not-change)
17. [Extension points](#17-extension-points)
18. [Rejected designs](#18-rejected-designs)
19. [Known limits](#19-known-limits)
20. [Defaults](#20-defaults)
21. [Verification checklist](#21-verification-checklist)
22. [Tests](#22-tests)
23. [Where the code is](#23-where-the-code-is)

## 1. Goals and requirements

- **Hosting, both ways**: either a player hosts a listen server and
  others join, or a headless dedicated server runs the world.
- **Core feature set**: players see each other move; digging, building
  and other world commands replicate; late join; saving on the server;
  detecting a client that fell out of sync and repairing it.
- **Remote players**: drawn as a simple voxel figure without skeletal
  animation.
- **Delta-and-command model**: replicate the same minimal changes that a
  save stores, letting clients perform deterministic world generation
  and simulation from the shared seed.
- **Low server overhead**: keep server bandwidth and state small so many
  players can share a world without heavy server costs.

## 2. The model: send what a save stores

A Lithium save already holds only what cannot be derived: the edited
level 0 chunks as deltas from the generator, the objects, the clock,
the simulation's pending work and the players.
Everything else is regenerated from the seed. The network carries the
same things:

| What | Travels as | When |
|---|---|---|
| Terrain nobody changed | nothing: every machine generates it from the seed (the generator is bit-exact on every platform) | never |
| Player changes to the world | the commands themselves (`CommandKind`, integer and self-describing), in the server's order, stamped with the step they apply at | as they happen |
| What the simulation does (fire, water, lava, falling sand) | nothing: every machine runs the same deterministic simulation on the same commands | never |
| Player movement | the `lithium.player_input` command when the keys or the look change, plus a low-rate correction of each player's state | as it happens; corrections about once a second |
| A late joiner's starting state | a save made in memory at a checkpoint (edited-chunk deltas, objects, players, simulation records), then the command tail | once per join |
| A chunk that diverged | its `ChunkDelta`, the save's own record for a chunk | only on a detected mismatch |

Voxels never travel as state except in a join snapshot and a repair
([networking-readiness.md §6](networking-readiness.md#6-the-bandwidth-argument):
a brush stroke is about 20 bytes as a command and about 155 KB as
resulting bricks).

```
              client                                    server (host or dedicated)
 keys, tools ─► Request ───────reliable ordered──────► validate (policy, reach, rate)
                                                        rewrite serials, apply at step S
                                                        log (step, origin, seq, command)
 replay queue ◄── Commands + Frontier ◄────────────────┘
   │ apply at each step's head (Session replay)
   │ simulation, physics, players run locally
   └► Checkpoint S: compare chunk hashes ◄── Checkpoint (changed chunks' hashes)
         mismatch ─► NeedRepair ───────────────────────► delta at the next checkpoint
         Repair ◄──────────────────────────────────────┘
```

## 3. Roles: host, dedicated server, client

- **Server** (`lithium_net::Server`): the one code path. It owns
  the transport and the connected clients, checks handshakes, validates
  and applies client requests through the command path, broadcasts the
  world's command log, takes join snapshots and checkpoints, and answers
  repair requests. It drives a world through the `NetHost` trait, so it
  does not care what owns the world.
- **Listen server (host)**: the interactive app with `--host [PORT]` (or
  the title menu's Host). The app's own world is the server's world; the
  host plays as usual and its commands are logged and broadcast like
  anyone's. `Scene` implements `NetHost`.
- **Dedicated server**: the `lithium-server` binary (crate
  `crates/lithium-server`, no GPU, no window). It runs the same world
  type headless (`lithium_net::headless::HeadlessWorld`: world,
  streamer, session, simulation, players) at the 120 Hz step and saves
  periodically. `HeadlessWorld` implements `NetHost`.
- **Client** (`lithium_net::Client`): the app with `--join
  ADDR[:PORT]` (or the title menu's Join). Its session becomes a replay
  of the server's stream that may not run past the server's frontier;
  its own commands become requests.

The host's world is the authority: its session issues physics proposals
(stamps and despawns) and the host's own commands apply at once. A
client's session is a replay session (`Session::replay`): it applies the
server's commands at their steps and never issues proposals.

## 4. Transport

**renet 2.0.0 with renet_netcode 2.0.0** (github.com/lucaspoffo/renet).
Its dependencies are lightweight (`bytes`, `log`, `octets`, plus
`renetcode` and `chacha20poly1305` for `renet_netcode`), with no async
runtime and no graphics dependency, avoiding conflicts with the rest of
the workspace.

Why renet:

- **Channels that match the design**: reliable ordered (commands,
  frontier, checkpoints, join snapshots, repairs) and unreliable
  (configured but carrying nothing), with large reliable messages sliced into 1,200-byte pieces and a byte budget per
  update.
- **Synchronous and polled**: the game loop calls `update` and
  `send_packets` once a frame or step; no threads, no runtime.
- **Tests without sockets**: `RenetServer::new_local_client` and
  `process_local_client` connect a server and clients in memory, so the
  headless tests run the real channel code with no network
  (`lithium_net::LocalNet`).
- **UDP with netcode.io** (`renet_netcode`) for real play: connection
  handshake, timeouts, up to 1,024 clients per server, and optional
  encryption with connect tokens.

Considered: **quinn** (QUIC) needs a tokio runtime and is
stream-oriented, more machinery than a game loop needs; **laminar** is
unmaintained; **naia** is an entity-replication framework that would
fight Lithium's own command model; **plain UDP** would mean writing
reliability, slicing and congestion control from scratch. renet's
internals are hidden behind `lithium_net::transport`, so a game can
replace it.

**Two modes.** Without `--public-address` a game connects
**unsecured** (`ServerAuthentication::Unsecure`): fine on a LAN or
between friends, not on the open internet (anyone who can reach the port
can connect, and traffic is not encrypted). The unsecured client logs in
with a zero-key token whose silence timeout is 120 s (rather than
netcode's 15 s default) so a slow world load during the join does not
drop it. With `--public-address ADDR` it is **secure** (`lithium_net::invite`):
the host keeps a private key (`host.key` beside the saves, `server.key`
for `lithium-server`, made on first use) and issues **invites** itself,
with no token service: `/invite [hours]` (or the server's `--invites N`)
writes a netcode connect token for the public addresses, valid a day by
default, as one line of text in a file. The joiner runs `--invite PATH`;
netcode admits only tokens the host's key made, for one of its addresses,
before their expiry, and encrypts the connection with the token's keys.
An invite is a secret while it is valid (it holds the connection keys):
send it to one player privately. Behind a home router the host forwards
the UDP port and names the router's public address.

## 5. Handshake

After the transport connects, the server sends `Info`
(protocol version and world seed). The client answers `Hello` with what
it would need to agree on for that seed: the protocol version, the
generator version and pipeline hash (`GeneratorPipeline::stable_hash`,
which includes the seed), the content pack's name and version, the
material, command and placement-pattern table versions, the
simulation's rule table version and tick rate, and its player name. The
server compares every field with its own (`NetIdentity::mismatch`) and
answers `Reject { reason }` naming the first difference, or `Welcome`.
A rejected client disconnects with the reason shown
([networking-readiness.md](networking-readiness.md#3-the-fifteen-constraints),
constraint 7).

## 6. Time: steps, the frontier and checkpoints

The world advances in integer steps of 1/120 s; the simulation
ticks every sixth step at 20 TPS.

**Networked sessions run the same loop as single player.** In a
window the simulation thread steps the world between the frames' work
on it (ARCHITECTURE §4.5); a session with a `step_limit` stops at it and
keeps its time in the pacer, so a client never passes the frontier and
either side stops at a checkpoint. The frame feeds a client's replay,
applies a host's requests and sends with the world at home; a client's
predicted edits come off the world before it goes back to the thread
and on again at the next frame (`App::net_before_lend`,
`net_after_steps`), so the world's steps never run on a prediction. The
headless server and the tests step in place (`Session::update`).

- **The server's clock runs in real time.** A command it applies is
  stamped with the step it applied at, which is the step that has not
  run yet.
- **The frontier.** After its steps the server sends `Frontier(F)`, its
  clock: every command stamped below F has been sent. A client may run
  every step below F and none at or past it (`Session::step_limit`).
- **The client runs a little behind** (by its round trip and a small
  jitter buffer) and catches up when it falls behind
  ([networking-math.md §3](networking-math.md#3-timing)). A client never
  runs ahead of the server, so it never has to undo the world.
- **Checkpoints**: every 120 steps (one second), at a step S that
  starts a tick, both sides stop just before step S runs with every
  command stamped S applied. That one instant is where everything that
  must happen at the same point on every machine happens: chunk
  digests, join snapshots (with the save's water settle), repairs. The
  server runs step S right after its checkpoint, so no further command
  can be stamped S.

## 7. Commands: requests, validation, ordering

A client never changes its world on its own. Gameplay code
that would call `World::issue` or the `EditHistory` sends a `Request`
instead (the app's `crate::net::Authority`):
`Command { kind, undoable }`, `Undo`, `Redo`, `StrokeBegin`, `StrokeEnd`,
and `CutAndHold(cut)`: the objects item's pick-up of terrain, a cut the
server applies as an undoable `Cut` and then has the sender's player
hold, in the same step, if the policy allows the hold. A cut that may
not be held stays an object and falls, as in single player.

The server, for each request, in arrival order (clients in id order when
several arrive in one poll):

1. **Validates** it with the `CommandPolicy` (`lithium_net::policy`,
   a trait a game replaces): which kinds a client may send (edits,
   cuts, spawns, destroys, gusts, placements, piece removal, its own
   player input and carry orders (`lithium.carry_object`, the objects
   item; both checked against the sender's player serial, and a carry
   order against the pack's `[carry]`, `ServerConfig::carry`: a
   hold names an existing object within reach that the pack lets a player
   carry, no further than the pack holds it; a throw is no faster than
   the pack's fastest); not stamps, despawns, restores, settles, load and
   foliage checks or deposits, which only the authority issues; the time
   of day only with `--allow-time`, the weather only with
   `--allow-weather`), reach (the command's position within
   72 m of the sender's player's eye: the single-player pick distance,
   64 m, plus slack), size (brush radius at most 8 m), and a
   rate limit (a token bucket per client: 60 a second, bursts of 120). A refusal answers `Refused {
   seq, reason }`.
2. **Rewrites the authority's fields**: object serials (`Cut`, `Spawn`,
   the debris block of a `Destroy`) and placement record serials come
   from the server's counters, never the client's. A client learns the
   serial its cut got from that cut coming back in the stream with its
   origin and sequence number (`ClientEvent::Cut { asked, applied }`,
   or `applied: None` when refused): the objects item waits for it and
   for the world to pass the cut's step, then carries what the server
   had its player hold (`a_client_cuts_and_carries_what_the_server_names`).
3. **Applies** it through the client's server-side `EditHistory` (so
   undo is per player and server-owned, constraint 10 of
   [networking-readiness.md](networking-readiness.md#3-the-fifteen-constraints)) or
   `World::issue`, at the server's current step.
4. **Logs** it: every command the world applied while the request ran
   (the command itself, and the load and foliage checks it brought)
   carries the client's id and the request's sequence number as `origin`
   and `seq`.

The server broadcasts the world's log as it grows: its own commands,
clients' commands and physics proposals alike, in the order they
applied. Clients apply them at the same steps, in the same order, so
every world sees the same command stream. A command the server applied
but a client refuses (`CommandError::Unloaded`: its chunks are outside
that client's window) is not lost: the digest check (§11) repairs
those chunks when the client comes near them.

**Brush edits are predicted** (`lithium_net::predict_edits`):
a client's own brush edit shows in its world the moment it is sent. It
is applied through a private `EditHistory` with the world's change
journal, change set and command log paused, so neither the simulation
nor the checkpoints see it. Before the world does anything of its own
(the server's commands, the steps, checkpoints and repairs) every
prediction is undone; afterwards the ones the world has not applied
from the server yet are re-run against the world as it is now (never
from a stale snapshot). A refused edit disappears; an applied one is
dropped once the world stepped past its stamp. Other commands (break
events, cuts, placements, undo) wait for the server. Known
imprecisions: an undone prediction leaves its chunk in the client's
edited set (content equal, so chunk hashes and repairs are unaffected),
and a foliage check it queued runs once on the client's next tick
(on the world as the server has it).

## 8. Joining a world in progress

After `Welcome` the server waits for its next checkpoint S and
there writes a save into memory (`World::save_to_bytes`: the save
format, sections and simulation records included). Saving settles
moving water ([water.md](water.md#saves-and-determinism)); so that the server, the joiner and
every other client agree, the checkpoint message tells existing clients
to settle at S too. The joiner gets `Welcome { step S, length }`, the
save in parts as the channel has room, then the command tail from S
on. It loads the save the way F9 does (`World::read_save_bytes` with
`SaveLayout::Content`: another machine's window sizes are fine, only the
content must fit) and starts its replay at S.

**Moving water travels in the snapshot.** The save
already holds the water core's columns and streams, so nothing moving
is lost. Every load (a join snapshot, the dedicated
server's `--load`, F9, the menu's Load, and the app's `--load`) streams
the window in first and then restores the simulation so water bodies are
found against loaded terrain. Every peer settles exactly once at the
checkpoint (`Simulation::save_data_once`; saves and snapshots written at
that step reuse it). No lazy per-region water is needed: the whole
record is in the snapshot. Tests:
`a_world_and_its_loaded_snapshot_step_alike` (no network, 120 steps of
moving water alike) and `moving_water_travels_in_the_join_snapshot`.
Both compare the clock, the simulation's and the players' hashes and
every edited chunk's content: a world loaded from a save does not count
a chunk edited back to its generated content as edited, so
`World::state_hash` differs there while nothing else does.

The server spawns the joiner's player entity with the
`lithium.spawn_entity` command (so it is in everyone's stream) and the
welcome names its serial. A join is refused while the joiner's queued
tail would pass `ServerConfig::max_backlog` (64 MiB by default).

## 9. Players: inputs, prediction, corrections

Players are entities moved at every step
by the walker from their last `lithium.player_input`. The input is a
command, so it replicates like any other: every machine moves every
player, bit for bit on machines of one architecture.

- **Look changes are rate limited** to 20 a second (keys go at once),
  because a moving mouse changes the look every frame
  ([networking-math.md §5](networking-math.md#5-bandwidth)).
- **The local player is predicted** (`lithium_net::predict`): the client
  moves a private copy of its player from the last confirmed state (its
  replayed world's entity at the client's step) through its inputs the
  server has not applied yet, up to the step the server will reach when
  the newest input arrives. The camera follows the prediction, so the
  player moves at once. Each frame starts again from the confirmed
  state, so a misprediction (the server applied an input later than
  guessed, a push, a teleport) corrects itself; the correction is drawn
  as an offset that decays over 0.1 s (presentation only). The
  prediction never writes the world, so nothing needs rolling back.
  It works even when the simulation runs asynchronously on its worker
  thread: it reads whatever step the confirmed world is at.
- **Corrections** (`lithium.player_state`, an entity command): about
  once a second per player the server issues its own copy of that
  player's full state as a command. On machines that agree it changes
  nothing; on a machine whose walker drifted (e.g. x86 against ARM,
  since the walker uses platform `sin`, `cos` and `exp`) it pulls the
  player back. Quantised to the entity's hash precision.

## 10. Remote players' figures

A remote player is drawn as a simple
voxel figure about 1.74 m tall: two legs of five cubes, a body of four,
two arms of four and a head, 23 cubes (each at most half a metre, the
particle pass's limit), turned to the player's
heading, in two colours picked from the player's serial. They are
**particle points** (`lithium_core::particle::ParticlePoint`) added to
the frame's list by the app (`crate::net::avatars`), drawn and lit by
the existing particle pass. They are presentation only: not objects,
not in the state hash, not traced by the object path, so
`TRACE_OBJECTS` and the object pipelines are untouched and a world
without remote players draws exactly what it drew before. They do not
cast shadows (particle boxes take the sun's shadow but do not throw one).

## 11. Desync detection and repair

At every checkpoint S the server sends the content hashes
(`World::chunk_hash`) of the level 0 chunks that changed since the last
checkpoint, by commands or by the simulation. Changes are found by a
chunk change set in core (`World::changed_chunks`, off unless
networking turns it on), so only changed chunks are hashed. The client
keeps the server's last reported hash of every chunk
(`ClientHashes`, seeded from the join snapshot) and, at its own
checkpoint S, compares those chunks, the ones its own world changed
since the last checkpoint, and its stale chunks against them. A chunk
neither side holds or reported counts as unedited on both. A chunk that
differs and is loaded or stored here is a desync: the client sends
`NeedRepair { coords }`. A chunk the server changed that this client does
not hold (out of its window) becomes *stale* and is asked for only once
it loads, so a client fetches only what it sees. At its next checkpoint
the server answers inside that client's checkpoint message with each
chunk's save record (its delta from the generator and structure pages)
or "unedited". The client installs it at that checkpoint
(`World::repair_chunk`):
the differing bricks are written back through the store funnel as an
unlogged `Restore`, so the renderer, the coarse levels and the
simulation see an ordinary change; a chunk outside its window has its
stored delta replaced.

The same mechanism covers edits a client could not apply because the
chunk was outside its window, and divergence at the edge of two
machines' windows.

What a chunk hash does not see: structure bytes, placement records,
moving water and objects. Those are listed in §19.

## 12. Objects and physics

Every client runs the object physics on
the objects in its world, from their deterministic creation (a `Cut`,
`Spawn` or `Destroy` makes the same objects under the same serials on
every machine). The server decides when an object rests or falls out
of the world and issues `Stamp { serial, pose }` and `Despawn`, which
carry the server's pose, so the voxels an object turns into are the
same everywhere whatever each client's copy did
([networking-readiness.md §9](networking-readiness.md#9-object-sync)).
Clients of one architecture agree bit for bit; between x86 and ARM
an object in flight may sit a little differently until it is stamped.
No object snapshots are sent. Why x86 and ARM can differ is in
[networking-math.md §8](networking-math.md#8-cross-platform-physics-determinism).

## 13. What the server simulates

The server runs the full world in its level 0 window: generation, the
tick simulation and physics. That gives saves and repairs an authoritative
source directly, and it is the listen server's own world anyway. The
dedicated server's window follows the median of its players' positions; a
command outside it is refused (`Unloaded`) and the client is told. Costs
are in [networking-math.md §7](networking-math.md#7-what-the-server-simulates).

The server side talks to its world through `NetHost`, so a server over a
different kind of world implements that trait.

## 14. Saves on the server

The server's save is the ordinary save file, so a
host's F5 and the dedicated server's periodic save (`--save PATH`,
every `--save-every` seconds, default 300, and on shutdown) write the
same thing single player writes, players included. A dedicated server
started with `--load PATH` continues it. Saving happens at a checkpoint,
like a join snapshot, and tells clients to settle water there too.

## 15. Scale and cost

Analytical capacity estimates are in
[networking-math.md §6](networking-math.md#6-capacity-estimates).
In short: the bandwidth per client grows with the number of players,
because every player's inputs go to every client (about 0.6-1 KB/s per
moving player); about 32 players is the practical ceiling, set by
broadcast bandwidth and a single simulated window.

## 16. Single player does not change

- Networking is off unless `--host`, `--join` or the menu turns it on.
  Off, no socket is opened, the core change set stays disabled (one
  untaken branch in the store funnel), `Session::step_limit` is `None`
  and the replay queue is empty: the same steps, frames, cost and state
  hashes.
- Remote figures exist only with remote players (§10).

## 17. Extension points

Documented for games in [extending.md](extending.md) ("Multiplayer"):

| Piece | How a game changes it |
|---|---|
| What a client may do | implement `lithium_net::CommandPolicy` (kinds, reach, size, rate, permissions per player) and pass it to `Server::with_policy` |
| The world behind the server | implement `lithium_net::NetHost` (the app's `Scene`, the headless world, or a game's own) |
| The world behind a client | implement `lithium_net::NetPeer` |
| The transport | `lithium_net::ServerLink` and `ClientLink` wrap renet (UDP or in memory); a game adds a variant (Steam, WebTransport) |
| Settings | `ServerConfig` (port, max clients, checkpoint period, reach, rates, join backlog, corrections) and `ClientConfig` (jitter buffer, look rate) |
| The remote figure | the app's `crate::net::avatars::FIGURE` table of boxes; a game draws its own from `NetPeer` player transforms |
| Game commands | a game's `CommandHandler`s replicate like every command; the policy decides which ones clients may send |

## 18. Rejected designs

| Design | Why not |
|---|---|
| State replication of voxels | [networking-readiness.md §7](networking-readiness.md#7-rejected-models): megabytes a second for a fire |
| The client applies its own command at once and the server's later | two orders on one machine; the simulation would see both. Prediction that never writes the world (players) or rolls back cleanly (brushes) instead |
| Clients run ahead of the server (full-world rollback) | every client would need to roll the whole voxel world back; Lithium's world is too big to snapshot per step. Clients run behind and predict only their player and brush edits |
| Checking the whole state hash | it folds object poses and players, which can differ across architectures ([networking-readiness.md §9.3](networking-readiness.md#93-deterministic-code-that-reads-physics-state), item 3); per-chunk content hashes find voxel divergence and name what to repair |
| Comparing hashes of every edited chunk every second | cost grows with the world's history; only changed chunks are compared |

## 19. Known limits

- One simulated window on the server: players far from the others
  cannot change the world there (commands refused `Unloaded`), and
  simulation the server does not run (fire beside a far player) is
  repaired back to the server's frozen copy.
- The simulation region is each machine's own loaded window, and
  shared budgets are spent nearest each machine's anchors, so two
  machines can disagree where their windows differ; repairs bound it.
- Repairs carry voxels and structure pages, not the simulation's pending
  ticks for a live chunk: a repaired chunk's rules wake again from the
  repair's own changes.
- Not detected by chunk hashes: structure-byte-only differences,
  placement records, moving water (it lives in the simulation, not in
  voxels) and objects in flight.
- A join settles every peer's water once at the join's checkpoint (the save's own settle); the joiner's edited set can lack chunks edited back to their generated content.
- Only brush edits are predicted; no object snapshots; invites are files the host sends by hand (no lobby).
- `--record` and networking are not combined (the log is drained for
  the network).

## 20. Defaults

1. renet 2.0 and renet_netcode 2.0 as the transport; default port 7700.
2. Unsecured connections without `--public-address`; with it, host-issued invites valid 24 h.
3. Checkpoints every 120 steps (1 s).
4. The client's jitter buffer: 2 steps beyond its round trip.
5. Input changes of only the look or the glider stick at most 20 a second.
6. Player corrections once a second per player.
7. Reach 72 m (the 64 m pick distance plus slack), brush radius at most 8 m (the brush's own limit), 60 requests a second per client (bursts of 120).
8. Time-of-day commands from clients refused unless `--allow-time`, weather commands unless `--allow-weather`.
9. Server-side undo history of 16 MiB per player.
10. Brush edits are predicted on the client and reconciled on server arrival.
11. The figure: 23 particle cubes, colours from the serial.
12. Late join refused past a 64 MiB queued tail.
13. Dedicated server: one level, a 31-chunk window, saves every 300 s.

## 21. Verification checklist

End-to-end checks for interactive and multi-machine testing:

1. **Frame checksums with networking off**: capture bench cameras at
   1920x1080 with networking disabled; frames must stay byte-identical
   with no `--bench` regression (including `--demo objects=32 --bench`).
2. **State hash with networking off**: `--record` a short walk with
   edits and verify `--replay` reproduces equal state hashes.
3. **Figure look check**: host locally and join from a second instance
   (`cargo run --release -p lithium-app -- --join 127.0.0.1`), check
   that the remote player renders as an upright 23-cube figure facing
   its look direction without flicker while walking.
4. **Two-machine LAN test**: host on one machine (`--host`) and join
   from a second machine over LAN. Dig, build, place, break a wall into
   debris, and set fire; verify both peers agree. Join late after a few
   minutes of edits and verify convergence. Monitor `RUST_LOG=lithium=debug`
   for repairs (occasional repairs at window edges are expected; a
   steady stream indicates a desync bug).
5. **Cross-architecture drift**: on a mixed x86/ARM LAN session, throw
   objects and walk on slopes to observe drift before stamps and
   corrections.
6. **Dedicated server**: run `cargo run --release -p lithium-server --
   --port 7700 --save saves/server.lith`, join from two clients, play,
   stop with Ctrl+C (saves), restart with `--load`, and rejoin.
7. **Rejection**: join with a mismatched content pack version or
   generator config; verify the disconnect message names the difference.

## 22. Tests

All headless, in the workspace tests (`cargo test -p lithium-net`):

| Test | What it proves |
|---|---|
| `handshake_rejects_a_mismatch` | a client with another generator hash, pack version or protocol is refused with a reason naming the field; a matching one is welcomed |
| `edits_replicate_in_server_order` | two clients' edits arrive at the server interleaved; every world ends with the same chunk hashes and the same order of commands, and the server's log is what each client applied |
| `late_join_reaches_the_same_state` | a client joining after edits, fire and walking reaches the server's state hash at the same step |
| `forced_desync_is_detected_and_repaired` | a client's chunk is changed behind the network's back; the next checkpoint finds it and the repair makes its hash the server's |
| `predicted_edits_show_at_once_and_end_in_the_server_state`, `predict_edits::tests` | a client's dig shows before the server has it, retracts exactly, a refused one disappears, and the world ends in the server's state |
| `prediction_corrects_a_misprediction` | the local player's prediction matches the server when inputs arrive in time and converges when the server applied an input later |
| `refused_requests` | stamps, out-of-reach edits and floods of requests are refused with reasons |
| `a_client_cuts_and_carries_what_the_server_names`, `carry::tests::a_client_carries_what_the_server_cut_and_held` | a client's `CutAndHold` comes back under the server's serial (`ClientEvent::Cut`), held from the cut's step; the server and client agree on the hold and the object |
| `a_hold_past_the_packs_limits_is_refused`, `carry_orders_are_allowed_for_the_senders_player_only` | a hold of an object heavier than the server's `[carry]` allows is refused, a cut and hold of one cuts and holds nothing, a throw past the pack's fastest is refused |
| `secure_join_with_an_invite`, `invite::tests` | a joiner with the host's invite plays over UDP, one with an invite another key made never gets in; invites round-trip, junk is refused |
| `udp_join_on_localhost` | the same join over real UDP sockets on localhost |
| protocol and codec round trips | every message encodes and decodes to itself |

## 23. Where the code is

| Piece | Path |
|---|---|
| Protocol, codec, handshake identity | `crates/lithium-net/src/protocol.rs`, `codec.rs`, `identity.rs` |
| Chunk hashes at checkpoints, join snapshots | `crates/lithium-net/src/digest.rs`, `snapshot.rs` |
| Transport (renet, local and UDP) | `crates/lithium-net/src/transport.rs` |
| Server | `crates/lithium-net/src/server.rs`, `server/requests.rs` (validation, serials, histories) |
| Client | `crates/lithium-net/src/client.rs` |
| Prediction | `crates/lithium-net/src/predict.rs` (the player), `predict_edits.rs` (brush edits) |
| Policy | `crates/lithium-net/src/policy.rs` |
| Headless world (dedicated server, tests) | `crates/lithium-net/src/headless.rs` |
| Core support | `Session::step_limit`, `Session::push_replay` (`crates/lithium-core/src/session.rs`); `World::changed_chunks` (`world/changes.rs`); `World::save_to_bytes`, `read_save_bytes` (`save.rs`, `save/load.rs`); `World::repair_chunk`, chunk record codec (`edited/repair.rs`); command codec (`command/codec/mod.rs`) |
| Player correction command | `crates/lithium-entity/src/correct.rs` (`lithium.player_state`), `EntitySystem::step_detached` (`system.rs`, the prediction's step) |
| App: authority, host, join, figures | `crates/lithium-app/src/net/`, the frame hooks `app/net.rs`; menu `menu/screens.rs` (`multiplayer`), console `console/commands.rs` |
| Dedicated server binary | `crates/lithium-server/src/main.rs` |

## Read next

- [networking-math.md](networking-math.md): the protocol, timing,
  quantisation, bandwidth, capacity and the physics determinism limits.
- [networking-readiness.md](networking-readiness.md): the constraints
  that make this possible, and how objects stay in step (§9).
- [characters.md](characters.md): the player entity and its input.
- [editing.md](editing.md): commands, the log and undo.
