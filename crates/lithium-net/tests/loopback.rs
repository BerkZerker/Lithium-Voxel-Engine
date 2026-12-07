//! A server and clients in one process over renet's in-memory link
//! (networking.md §22): handshake refusal, edits in server order, a late
//! join reaching the server's state, a forced desync found and repaired,
//! refused requests. No GPU, no sockets.

use std::path::PathBuf;
use std::time::Duration;

use glam::{DVec3, IVec3};
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_net::{
    Client, ClientConfig, ClientEvent, HeadlessConfig, HeadlessWorld, LocalNet, NetIdentity,
    NetPeer, NetWorld, Server, ServerConfig, ServerLink,
};

/// One frame: 1/60 s, two steps.
const FRAME: Duration = Duration::from_micros(16_667);

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../content/example")
}

fn config(seed: u64) -> HeadlessConfig {
    HeadlessConfig {
        content: Some(example()),
        seed,
        levels: 1,
        window: 5,
        brick_capacity: Some(120_000),
        stream_threads: 2,
        simulate: true,
    }
}

/// A server world streamed in around its spawn, and its server.
fn server(settings: ServerConfig) -> (HeadlessWorld, Server, LocalNet) {
    let _ = env_logger::builder().is_test(true).try_init();
    let mut host = HeadlessWorld::new(config(7)).expect("server world");
    let at = host.anchor;
    assert!(
        host.stream_in(at, Duration::from_secs(120)),
        "server streams in"
    );
    let net = LocalNet::new();
    let server = Server::new(ServerLink::Local(net.clone()), settings);
    (host, server, net)
}

/// A client whose own world starts with another seed (the snapshot
/// switches it).
fn client(net: &LocalNet, name: &str) -> (HeadlessWorld, Client) {
    let w = HeadlessWorld::new(config(99)).expect("client world");
    let c = Client::local(
        net,
        ClientConfig {
            name: name.into(),
            ..Default::default()
        },
    );
    (w, c)
}

struct Game {
    host: HeadlessWorld,
    server: Server,
    net: LocalNet,
    clients: Vec<(HeadlessWorld, Client)>,
}

impl Game {
    fn new() -> Self {
        Self::with(ServerConfig::default())
    }

    fn with(config: ServerConfig) -> Self {
        let (host, server, net) = server(config);
        Self {
            host,
            server,
            net,
            clients: Vec::new(),
        }
    }

    /// One frame of everyone, the server held below `stop_at`.
    fn frame(&mut self, stop_at: Option<u64>) {
        self.host
            .serve(&mut self.server, FRAME, stop_at)
            .expect("server frame");
        for (w, c) in &mut self.clients {
            w.play(c, FRAME);
        }
    }

    fn frames(&mut self, n: u32) {
        for _ in 0..n {
            self.frame(None);
        }
    }

    /// Connect a client and run until it plays.
    fn join(&mut self, name: &str) -> usize {
        let (w, c) = client(&self.net, name);
        self.clients.push((w, c));
        let i = self.clients.len() - 1;
        for _ in 0..2000 {
            self.frame(None);
            if self.clients[i].1.is_playing() {
                return i;
            }
        }
        panic!("{name} did not join: {:?}", self.clients[i].1.state());
    }

    /// Hold the server at its next step `s` that is a multiple of 120
    /// past now plus `ahead` steps, run every client up to it, and
    /// return it.
    fn settle_at(&mut self, ahead: u64) -> u64 {
        let s = (self.host.world.clock.step + ahead).div_ceil(120) * 120 + 1;
        for _ in 0..5000 {
            self.frame(Some(s));
            let done = self.host.world.clock.step == s
                && self.clients.iter().all(|(w, _)| w.world.clock.step == s);
            if done {
                return s;
            }
        }
        panic!(
            "not all at step {s}: server {}, clients {:?}",
            self.host.world.clock.step,
            self.clients
                .iter()
                .map(|(w, _)| w.world.clock.step)
                .collect::<Vec<_>>()
        );
    }

    /// A material of the pack by name.
    fn material(&self, name: &str) -> u8 {
        self.host
            .world
            .materials
            .id_of(name)
            .unwrap_or_else(|| panic!("the example pack has {name}"))
    }

    /// The feet of client `i`'s player on the server.
    fn feet(&self, i: usize) -> DVec3 {
        let id = self.clients[i].1.player().expect("a player");
        self.host
            .players()
            .and_then(|s| s.entities.transform(id))
            .expect("the player on the server")
            .position
    }
}

/// A sphere edit `d` from `feet` with `material`, replacing.
fn ball(feet: DVec3, d: DVec3, radius: f32, material: u8) -> CommandKind {
    CommandKind::Edit(
        FixedEdit::from_edit(&Edit::Sphere {
            center: feet + d,
            radius,
            material,
        })
        .replacing(),
    )
}

/// The level 0 chunks around `p` (3 x 3 x 3).
fn chunks_around(p: DVec3) -> Vec<IVec3> {
    let c = (p * 16.0).floor().as_ivec3() >> 6;
    let mut out = Vec::new();
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                out.push(c + IVec3::new(x, y, z));
            }
        }
    }
    out
}

fn hashes(w: &World, cs: &[IVec3]) -> Vec<Option<u64>> {
    cs.iter().map(|&c| w.chunk_hash(0, c)).collect()
}

/// A peer whose identity names another pack version.
struct Stranger(HeadlessWorld);

impl NetWorld for Stranger {
    fn parts(&mut self) -> (&mut World, &mut lithium_core::Session) {
        self.0.parts()
    }
}

impl NetPeer for Stranger {
    fn identity_for(&mut self, seed: u64) -> Result<NetIdentity, String> {
        let mut id = self.0.identity_for(seed)?;
        id.pack_version.push_str("-modified");
        Ok(id)
    }

    fn load_snapshot(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.0.load_snapshot(bytes)
    }
}

#[test]
fn handshake_rejects_a_mismatch() {
    let mut g = Game::new();
    let (w, mut c) = client(&g.net, "stranger");
    let mut s = Stranger(w);
    let mut rejected = None;
    for _ in 0..200 {
        g.host
            .serve(&mut g.server, FRAME, None)
            .expect("server frame");
        c.poll(&mut s);
        c.flush();
        for e in c.take_events() {
            if let ClientEvent::Rejected(why) = e {
                rejected = Some(why);
            }
        }
        if rejected.is_some() {
            break;
        }
    }
    let why = rejected.expect("the server refuses the client");
    assert!(why.contains("content pack version"), "{why}");
    assert!(!c.is_playing());
    // A matching client is welcomed.
    let i = g.join("friend");
    assert!(g.clients[i].1.is_playing());
    assert_eq!(
        g.clients[i].0.seed, g.host.seed,
        "the snapshot switched the seed"
    );
}

#[test]
fn edits_replicate_in_server_order() {
    let mut g = Game::new();
    let a = g.join("a");
    let b = g.join("b");
    for (w, _) in &mut g.clients {
        w.world.log.start();
    }
    let (stone, dirt) = (g.material("stone"), g.material("dirt"));
    let feet = g.feet(a);
    // Overlapping balls of two materials from both clients, sent in the
    // same frames: the server's order decides every voxel.
    for k in 0..6 {
        let d = DVec3::new(1.5 + 0.2 * k as f64, 1.0, 0.5);
        g.clients[a].1.command(ball(feet, d, 0.6, stone), true);
        g.clients[b]
            .1
            .command(ball(feet, d + DVec3::X * 0.3, 0.6, dirt), true);
        g.frames(2);
    }
    // Client a undoes its last ball (its server-side history).
    g.clients[a].1.request(lithium_net::Request::Undo);
    let s = g.settle_at(10);
    let cs = chunks_around(feet + DVec3::new(2.0, 1.0, 0.5));
    let want = hashes(&g.host.world, &cs);
    for (w, c) in &g.clients {
        assert_eq!(hashes(&w.world, &cs), want, "{c:?} at step {s}");
    }
    // Both clients applied the same commands at the same steps in the
    // same order, from both origins.
    let la = &g.clients[a].0.world.log.entries;
    let lb = &g.clients[b].0.world.log.entries;
    assert_eq!(la, lb);
    let edits = la
        .iter()
        .filter(|(_, c)| matches!(c.kind, CommandKind::Edit(_)))
        .count();
    assert_eq!(edits, 12, "every ball arrived once");
    assert!(want.iter().any(|h| h.is_some()));
    assert!(!g.host.world.edited_level0_chunks().is_empty());
    let origins: std::collections::BTreeSet<u16> = la.iter().map(|(_, c)| c.origin.0).collect();
    assert!(origins.len() >= 2, "{origins:?}");
    assert!(
        la.iter()
            .any(|(_, c)| matches!(c.kind, CommandKind::Restore(_)))
    );
    assert_eq!(g.clients[a].1.stats().refused, 0);
}

/// Edit prediction: a client's dig shows in its world at once, before the
/// server has it, and once the server's command is applied every world
/// agrees; a prediction never reaches the change set the checkpoints
/// hash.
#[test]
fn predicted_edits_show_at_once_and_end_in_the_server_state() {
    let mut g = Game::new();
    let a = g.join("a");
    let feet = g.feet(a);
    let cs = chunks_around(feet + DVec3::new(2.0, 1.0, 0.5));
    let stone = g.material("stone");
    let before = hashes(&g.clients[a].0.world, &cs);
    let (w, c) = &mut g.clients[a];
    let seq = c.request_predicted(
        &mut w.world,
        lithium_net::Request::Command {
            kind: ball(feet, DVec3::new(2.0, 1.0, 0.5), 0.6, stone),
            undoable: true,
        },
    );
    assert!(seq > 0);
    assert_eq!(c.edits.pending(), 1);
    assert_ne!(
        hashes(&w.world, &cs),
        before,
        "shown before the server has it"
    );
    assert_eq!(
        hashes(&g.host.world, &cs),
        before,
        "the server has not applied it"
    );
    let s = g.settle_at(10);
    let (w, c) = &g.clients[a];
    assert_eq!(c.edits.pending(), 0, "applied from the server's stream");
    assert_eq!(hashes(&w.world, &cs), hashes(&g.host.world, &cs), "at {s}");
    assert_ne!(hashes(&w.world, &cs), before);
    assert_eq!(c.stats().refused, 0);
}

#[test]
fn late_join_reaches_the_same_state() {
    let mut g = Game::new();
    let a = g.join("a");
    let (stone, ember) = (g.material("stone"), g.material("ember"));
    let feet = g.feet(a);
    g.clients[a]
        .1
        .command(ball(feet, DVec3::new(2.0, 0.5, 0.0), 0.8, stone), true);
    g.clients[a]
        .1
        .command(ball(feet, DVec3::new(-1.5, 0.2, 1.0), 0.15, ember), true);
    // Walk a little (inside the window's centre chunk).
    let input = lithium_entity::PlayerInput {
        forward: 1,
        yaw: 0.3,
        ..Default::default()
    };
    {
        let (w, c) = &mut g.clients[a];
        assert!(c.send_input(&w.world, &input));
    }
    g.frames(10);
    {
        let (w, c) = &mut g.clients[a];
        assert!(c.send_input(&w.world, &lithium_entity::PlayerInput::default()));
    }
    g.frames(300);
    let b = g.join("b");
    g.frames(200);
    let s = g.settle_at(10);
    let want = g.host.world.state_hash();
    let edited = g.host.world.edited_level0_chunks();
    assert!(!edited.is_empty());
    assert_eq!(g.clients[b].0.world.edited_level0_chunks(), edited);
    // Both players exist everywhere, and a's walked.
    for w in [&g.host, &g.clients[a].0, &g.clients[b].0] {
        assert_eq!(w.players().map(|p| p.entities.len()), Some(2));
    }
    assert!(g.feet(a).distance(feet) > 0.3, "a walked");
    assert_eq!(g.clients[a].0.world.state_hash(), want, "a at step {s}");
    assert_eq!(g.clients[b].0.world.state_hash(), want, "b at step {s}");
    assert_eq!(g.clients[b].1.stats().repairs_requested, 0);
}

/// Moving water travels in the join snapshot (the save's columns and
/// streams, format 25): a client joining while poured water still falls
/// and spreads reaches the server's state, water included.
#[test]
fn moving_water_travels_in_the_join_snapshot() {
    let mut g = Game::new();
    let a = g.join("a");
    let water = g.material("water");
    let feet = g.feet(a);
    g.clients[a]
        .1
        .command(ball(feet, DVec3::new(0.0, 2.5, 3.0), 0.7, water), true);
    g.frames(12);
    let b = g.join("b");
    g.frames(120);
    let s = g.settle_at(10);
    let want = content_state(
        &g.host.world,
        &[&g.clients[a].0.world, &g.clients[b].0.world],
    );
    for i in [a, b] {
        let w = &g.clients[i].0.world;
        assert_eq!(
            content_state(w, &[&g.host.world]),
            want,
            "client {i} at step {s}"
        );
    }
    assert_eq!(g.clients[b].1.stats().repairs_requested, 0);
}

/// What two worlds must agree on to go on alike: the clock, the
/// simulation's and the players' hashes and the content of every chunk
/// either has edited (a world loaded from a save does not count a chunk
/// edited back to its generated content as edited; `World::state_hash`
/// does, so it differs there while nothing else does).
fn content_state(w: &World, others: &[&World]) -> (u64, u64, u64, Vec<(IVec3, Option<u64>)>) {
    let mut cs: std::collections::BTreeSet<(i32, i32, i32)> = std::collections::BTreeSet::new();
    for x in std::iter::once(w).chain(others.iter().copied()) {
        cs.extend(x.edited_level0_chunks().iter().map(|c| (c.z, c.y, c.x)));
    }
    let chunks = cs
        .into_iter()
        .map(|(z, y, x)| {
            let c = IVec3::new(x, y, z);
            (c, w.chunk_hash(0, c))
        })
        .collect();
    (w.clock.step, w.sim_hash, w.entity_hash, chunks)
}

#[test]
fn forced_desync_is_detected_and_repaired() {
    let mut g = Game::new();
    let a = g.join("a");
    let stone = g.material("stone");
    let feet = g.feet(a);
    g.frames(10);
    // Change a's world behind the network's back.
    let cs = chunks_around(feet);
    {
        let w = &mut g.clients[a].0.world;
        let at = feet + DVec3::new(0.5, -0.5, 0.5);
        w.apply_edit(&Edit::Sphere {
            center: at,
            radius: 0.5,
            material: stone,
        })
        .expect("a local edit");
    }
    assert_ne!(
        hashes(&g.clients[a].0.world, &cs),
        hashes(&g.host.world, &cs)
    );
    // Two checkpoints: one finds it, the next repairs it.
    g.frames(260);
    let s = g.settle_at(0);
    assert!(g.clients[a].1.stats().repairs_requested > 0);
    assert!(g.clients[a].1.stats().repairs_installed > 0);
    assert_eq!(
        hashes(&g.clients[a].0.world, &cs),
        hashes(&g.host.world, &cs),
        "repaired by step {s}"
    );
}

#[test]
fn refused_requests() {
    let mut g = Game::new();
    let a = g.join("a");
    let stone = g.material("stone");
    let feet = g.feet(a);
    let c = &mut g.clients[a].1;
    let stamp = c.command(
        CommandKind::Stamp {
            serial: 1,
            pose: lithium_core::FixedPose::new(DVec3::ZERO, glam::Quat::IDENTITY),
        },
        false,
    );
    let shed = c.command(CommandKind::Shed { serial: 1 }, false);
    let far = c.command(ball(feet, DVec3::new(500.0, 0.0, 0.0), 0.5, stone), true);
    let big = c.command(ball(feet, DVec3::new(2.0, 0.0, 0.0), 20.0, stone), true);
    g.frames(20);
    let refused: Vec<u32> = g.clients[a]
        .1
        .take_events()
        .into_iter()
        .filter_map(|e| match e {
            ClientEvent::Refused(seq, _) => Some(seq),
            _ => None,
        })
        .collect();
    for seq in [stamp, shed, far, big] {
        assert!(refused.contains(&seq), "{seq} in {refused:?}");
    }
}

/// The same join over real UDP sockets on localhost (netcode's
/// handshake, renet's packets).
#[test]
fn udp_join_on_localhost() {
    let _ = env_logger::builder().is_test(true).try_init();
    let mut host = HeadlessWorld::new(config(7)).expect("server world");
    let at = host.anchor;
    assert!(host.stream_in(at, Duration::from_secs(120)));
    let link = ServerLink::udp("127.0.0.1:0".parse().unwrap(), 4).expect("a port");
    let addr = link.local_addr().expect("bound");
    let mut server = Server::new(link, ServerConfig::default());
    let mut w = HeadlessWorld::new(config(99)).expect("client world");
    let mut c = Client::connect(addr, ClientConfig::default()).expect("a socket");
    for _ in 0..3000 {
        host.serve(&mut server, FRAME, None).expect("server frame");
        w.play(&mut c, FRAME);
        if c.is_playing() && w.world.clock.step > host.world.clock.step.saturating_sub(240) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(c.is_playing(), "{:?}", c.state());
    assert_eq!(w.seed, host.seed);
    assert_eq!(server.playing(), 1);
}

/// Secure connections: a joiner with the host's invite plays; one with an
/// invite another key made is never let.
#[test]
fn secure_join_with_an_invite() {
    let _ = env_logger::builder().is_test(true).try_init();
    let mut host = HeadlessWorld::new(config(7)).expect("server world");
    let at = host.anchor;
    assert!(host.stream_in(at, Duration::from_secs(120)));
    let key = lithium_net::HostKey::random();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("a port");
    let addr = socket.local_addr().expect("bound");
    drop(socket);
    let link = ServerLink::udp_secure(addr, 4, vec![addr], &key).expect("the port");
    let mut server = Server::new(link, ServerConfig::default());
    let invite = key
        .invite(&[addr], Duration::from_secs(60))
        .expect("invite");
    let forged = lithium_net::HostKey::random()
        .invite(&[addr], Duration::from_secs(60))
        .expect("invite");
    let mut w = HeadlessWorld::new(config(99)).expect("client world");
    let mut c = Client::connect_invite(&invite, ClientConfig::default()).expect("a socket");
    let mut w2 = HeadlessWorld::new(config(99)).expect("client world");
    let mut bad = Client::connect_invite(&forged, ClientConfig::default()).expect("a socket");
    for _ in 0..3000 {
        host.serve(&mut server, FRAME, None).expect("server frame");
        w.play(&mut c, FRAME);
        w2.play(&mut bad, FRAME);
        if c.is_playing() && w.world.clock.step > host.world.clock.step.saturating_sub(240) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(c.is_playing(), "{:?}", c.state());
    assert!(!bad.is_playing(), "a forged invite is never let in");
    assert_eq!(server.playing(), 1);
}

/// A world settled at a checkpoint (`snapshot::settle`) and the same
/// world loaded from the snapshot written there step on alike, with water
/// moving (no network: the join's core).
#[test]
fn a_world_and_its_loaded_snapshot_step_alike() {
    let _ = env_logger::builder().is_test(true).try_init();
    let mut host = HeadlessWorld::new(config(7)).expect("server world");
    let at = host.anchor;
    assert!(host.stream_in(at, Duration::from_secs(120)));
    let water = host
        .world
        .materials
        .id_of("water")
        .expect("the example pack has water");
    host.world
        .issue(ball(at, DVec3::new(0.0, 2.5, 3.0), 0.7, water))
        .expect("the pour");
    host.session.advance(&mut host.world, 24);
    lithium_net::snapshot::settle(&mut host.world, &mut host.session);
    let identity = lithium_net::NetHost::identity(&host);
    let bytes = lithium_net::snapshot::write_snapshot(
        &mut host.world,
        &mut host.session,
        host.seed,
        &identity,
        at,
    )
    .expect("the snapshot");
    let mut other = HeadlessWorld::new(config(7)).expect("other");
    other.load_bytes(&bytes).expect("load");
    for _ in 0..120 {
        host.session.advance(&mut host.world, 1);
        other.session.advance(&mut other.world, 1);
        assert_eq!(
            content_state(&other.world, &[&host.world]),
            content_state(&host.world, &[&other.world]),
        );
    }
}

/// A client may send carry orders for its own player only (the policy
/// reads the player's serial at the payload's start, as for its input).
#[test]
fn carry_orders_are_allowed_for_the_senders_player_only() {
    use lithium_entity::{CARRY_OBJECT, CarryOrder, EntityId, carry_payload};
    use lithium_net::policy::{CommandPolicy, DefaultPolicy, Sender};
    let host = HeadlessWorld::new(config(7)).expect("server world");
    let world = &host.world;
    let sender = Sender {
        client: lithium_core::ClientId(1),
        player: Some(EntityId(5)),
        feet: None,
        world,
        carry: &Default::default(),
    };
    let throw = |id, speed_m_s| {
        let payload = carry_payload(EntityId(id), CarryOrder::Release { speed_m_s });
        world
            .commands
            .command(CARRY_OBJECT, payload)
            .expect("the carry command is registered")
    };
    let mut policy = DefaultPolicy::default();
    assert_eq!(policy.check(&sender, &throw(5, 0.0)), Ok(()));
    assert!(policy.check(&sender, &throw(6, 0.0)).is_err());
    // Within the pack's fastest throw.
    let fastest = sender.carry.max_throw_m_s;
    assert_eq!(policy.check(&sender, &throw(5, fastest)), Ok(()));
    assert!(policy.check(&sender, &throw(5, fastest + 1.0)).is_err());
}

/// The weather is the host's unless the server allows clients to set
/// it (`--allow-weather`), as the time of day is.
#[test]
fn only_the_host_sets_the_weather() {
    use lithium_core::wind::{WeatherCommand, WeatherKind};
    use lithium_net::policy::{CommandPolicy, DefaultPolicy, Sender};
    let host = HeadlessWorld::new(config(7)).expect("server world");
    let sender = Sender {
        client: lithium_core::ClientId(1),
        player: None,
        feet: None,
        world: &host.world,
        carry: &Default::default(),
    };
    let storm = CommandKind::SetWeather(WeatherCommand {
        kind: WeatherKind::Storm,
        seconds: 60,
        ramp_s: 10,
    });
    let mut policy = DefaultPolicy::default();
    assert!(policy.check(&sender, &storm).is_err());
    policy.allow_weather = true;
    assert_eq!(policy.check(&sender, &storm), Ok(()));
}

/// A stone ball in front of client `a`'s player, and the cut of its
/// middle (the client's own serial, which the server replaces), as the
/// objects item builds it.
fn stone_to_cut(g: &mut Game, a: usize) -> lithium_core::CutCommand {
    let feet = g.feet(a);
    let stone = g.material("stone");
    let at = DVec3::new(2.0, 1.0, 0.5);
    g.clients[a].1.command(ball(feet, at, 0.6, stone), true);
    g.settle_at(10);
    let region = Edit::Sphere {
        center: feet + at,
        radius: 0.4,
        material: 0,
    };
    let asked = g.clients[a].0.world.allocate_object_serial();
    lithium_core::CutCommand::at_rest(FixedEdit::from_edit(&region), asked)
}

/// Run until client `a` hears the server's answer to its cut `asked`;
/// then until its world passed the cut's step. The serial and step.
fn await_cut(g: &mut Game, a: usize, asked: u64) -> Option<(u64, u64)> {
    let mut named = None;
    for _ in 0..600 {
        g.frame(None);
        for e in g.clients[a].1.take_events() {
            if let ClientEvent::Cut {
                asked: got,
                applied,
            } = e
            {
                assert_eq!(got, asked);
                named = Some(applied);
            }
        }
        if named.is_some() {
            break;
        }
    }
    let applied = named.expect("the server answered the cut");
    if let Some((_, step)) = applied {
        while g.clients[a].0.world.clock.step <= step {
            g.frame(None);
        }
    }
    applied
}

/// What client `a`'s player holds in `w`.
fn holding(g: &Game, a: usize, w: &HeadlessWorld) -> Option<lithium_entity::Holding> {
    let id = g.clients[a].1.player().expect("a player");
    w.session
        .entities_as::<lithium_entity::EntitySystem>()
        .and_then(|e| e.entities.player(id))
        .map(|p| p.holding)
}

/// A client's pick-up of terrain is one request: the server cuts, names
/// the object (networking.md §7 item 2) and has the sender's player hold
/// it in the same step, so it never falls; the client learns the serial
/// from its cut coming back (`ClientEvent::Cut`), and the server and the
/// client agree on the hold and the object.
#[test]
fn a_client_cuts_and_carries_what_the_server_names() {
    use lithium_entity::Holding;
    let mut g = Game::new();
    let a = g.join("a");
    let cut = stone_to_cut(&mut g, a);
    g.clients[a]
        .1
        .request(lithium_net::Request::CutAndHold(cut));
    let (serial, step) = await_cut(&mut g, a, cut.serial).expect("the server applied the cut");
    let held =
        |h: Option<Holding>| matches!(h, Some(Holding::Object { object, .. }) if object == serial);
    assert!(
        held(holding(&g, a, &g.clients[a].0)),
        "held on the client after step {step}"
    );
    let s = g.settle_at(10);
    let pose = |w: &World| w.object(serial).map(|o| (o.state, w.carry_target(serial)));
    let w = &g.clients[a].0;
    assert!(held(holding(&g, a, &g.host)));
    assert_eq!(holding(&g, a, w), holding(&g, a, &g.host), "at step {s}");
    assert!(pose(&g.host.world).is_some_and(|(_, t)| t.is_some()));
    assert_eq!(pose(&w.world), pose(&g.host.world), "at step {s}");
    assert_eq!(g.clients[a].1.stats().refused, 0);
}

/// The server checks carry orders against the pack's `[carry]`: a hold of
/// an object heavier than the pack allows is refused, and a cut and hold
/// of one cuts it and holds nothing, on the server and the client alike.
#[test]
fn a_hold_past_the_packs_limits_is_refused() {
    use lithium_entity::{CARRY_OBJECT, CarryOrder, Holding, carry_payload};
    let mut settings = ServerConfig::default();
    settings.carry.max_mass_kg = 1.0;
    let mut g = Game::with(settings);
    let a = g.join("a");
    let cut = stone_to_cut(&mut g, a);
    let seq = g.clients[a].1.command(CommandKind::Cut(cut), true);
    let (serial, _) = await_cut(&mut g, a, cut.serial).expect("the server applied the cut");
    let mass = g.host.world.object(serial).expect("the cut object").mass;
    assert!(mass > 1.0, "{mass} kg");
    // A modified client asks to hold it anyway.
    let (w, c) = &mut g.clients[a];
    let player = c.player().expect("a player");
    let hold = CarryOrder::Hold {
        object: serial,
        distance_m: 1.5,
    };
    let kind = w
        .world
        .commands
        .command(CARRY_OBJECT, carry_payload(player, hold))
        .expect("the carry command is registered");
    let hold_seq = c.command(kind, false);
    assert_ne!(hold_seq, seq);
    let mut refused = None;
    for _ in 0..600 {
        g.frame(None);
        for e in g.clients[a].1.take_events() {
            if let ClientEvent::Refused(s, why) = e
                && s == hold_seq
            {
                refused = Some(why);
            }
        }
        if refused.is_some() {
            break;
        }
    }
    let why = refused.expect("the hold is refused");
    assert!(why.contains("too heavy"), "{why}");
    // A cut and hold of more stone: cut, not held.
    let again = stone_to_cut(&mut g, a);
    g.clients[a]
        .1
        .request(lithium_net::Request::CutAndHold(again));
    let (other, _) = await_cut(&mut g, a, again.serial).expect("the cut applies");
    let s = g.settle_at(10);
    assert!(g.host.world.object(other).is_some());
    for w in [&g.host, &g.clients[a].0] {
        assert_eq!(holding(&g, a, w), Some(Holding::Nothing), "at step {s}");
    }
    assert_eq!(g.clients[a].1.stats().refused, 1);
}
