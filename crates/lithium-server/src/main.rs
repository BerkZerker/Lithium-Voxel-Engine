//! `lithium-server`: Lithium's dedicated server (docs/systems/networking.md
//! §3). A headless world (no GPU, no window) at the 120 Hz step that
//! clients join with `lithium --join ADDRESS`; it saves every
//! `--save-every` seconds and when stopped (Ctrl+C).
//!
//! ```text
//! cargo run --release -p lithium-server -- --port 7700 --save saves/server.lith
//! cargo run --release -p lithium-server -- --load saves/server.lith --save saves/server.lith
//! ```

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use clap::Parser;
use lithium_net::{
    DEFAULT_PORT, DefaultPolicy, HeadlessConfig, HeadlessWorld, HostKey, Server, ServerConfig,
    ServerEventKind, ServerLink,
};

/// Lithium's dedicated server.
#[derive(Debug, Parser)]
#[command(name = "lithium-server", version, about)]
struct Args {
    /// UDP port to listen on.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
    /// Address to listen on (all interfaces by default).
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// The world's seed (random when not given and not loading).
    #[arg(long)]
    seed: Option<u64>,
    /// The content pack's directory (the built-in pack by default).
    #[arg(long)]
    content: Option<PathBuf>,
    /// Continue the world saved in this file.
    #[arg(long)]
    load: Option<PathBuf>,
    /// Save the world to this file every `--save-every` seconds and when
    /// stopped.
    #[arg(long)]
    save: Option<PathBuf>,
    /// Seconds between saves.
    #[arg(long, default_value_t = 300.0)]
    save_every: f32,
    /// Most players at once (up to 1,024).
    #[arg(long, default_value_t = 32)]
    max_players: usize,
    /// The name clients see.
    #[arg(long, default_value = "Lithium server")]
    name: String,
    /// The world window the server simulates, chunks a side (4 m each).
    #[arg(long, default_value_t = 31)]
    window: u32,
    /// Let clients set the time of day.
    #[arg(long)]
    allow_time: bool,
    /// Let clients set the weather (`/weather`).
    #[arg(long)]
    allow_weather: bool,
    /// Chunks generated at once (0: as many as the work pool's back tier
    /// has threads).
    #[arg(long, default_value_t = 2)]
    stream_threads: usize,
    /// Worker threads of each tier of the engine's work pool
    /// (`lithium_core::work`; default: the machine's cores less two).
    #[arg(long)]
    sim_threads: Option<usize>,
    /// Run without the tick simulation (no fire, water or growth).
    #[arg(long)]
    no_sim: bool,
    /// Secure connections only: the address players reach this server at
    /// (public, with the port forwarded; or LAN); repeatable. Joiners
    /// need an invite (`--invites`).
    #[arg(long, value_name = "ADDR")]
    public_address: Vec<SocketAddr>,
    /// With `--public-address`: write this many invites at start, one
    /// file per player, into `--invite-dir`.
    #[arg(long, default_value_t = 0)]
    invites: u32,
    /// Hours an invite stays valid.
    #[arg(long, default_value_t = 24.0)]
    invite_hours: f64,
    /// Where invites are written.
    #[arg(long, default_value = "invites")]
    invite_dir: std::path::PathBuf,
    /// The server's private key (made on first use; keep it secret).
    #[arg(long, default_value = "server.key")]
    host_key: std::path::PathBuf,
    /// Stop after this many seconds (scripted checks).
    #[arg(long)]
    exit_after: Option<f32>,
}

/// A seed from the clock (a server started without `--seed`).
fn random_seed() -> u64 {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (t.as_nanos() as u64 ^ (std::process::id() as u64) << 32) % 1_000_000_000
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    let seed = args.seed.unwrap_or_else(random_seed);
    if let Some(n) = args.sim_threads {
        lithium_core::work::configure(lithium_core::work::PoolConfig {
            front_threads: n,
            back_threads: n,
            ..Default::default()
        })
        .context("starting the work pool")?;
    }
    let mut host = HeadlessWorld::new(HeadlessConfig {
        content: args.content.clone(),
        seed,
        levels: 1,
        window: args.window.max(3),
        brick_capacity: None,
        stream_threads: args.stream_threads,
        simulate: !args.no_sim,
    })
    .context("making the world")?;
    if let Some(path) = &args.load {
        host.load_file(path)
            .with_context(|| format!("loading {}", path.display()))?;
        log::info!("loaded {} (seed {})", path.display(), host.seed);
    }
    let at = host.anchor;
    if !host.stream_in(at, Duration::from_secs(300)) {
        log::warn!("the world did not finish streaming in; continuing");
    }
    if let Some(path) = &args.save {
        let steps = (args.save_every.max(10.0) * 120.0) as u64;
        host.autosave = Some((path.clone(), steps));
    }
    let addr = SocketAddr::new(args.bind, args.port);
    let link = if args.public_address.is_empty() {
        ServerLink::udp(addr, args.max_players).context("opening the port")?
    } else {
        let key = HostKey::load_or_create(&args.host_key).context("the host key")?;
        let valid = Duration::from_secs_f64(args.invite_hours.clamp(0.01, 720.0) * 3600.0);
        if args.invites > 0 {
            std::fs::create_dir_all(&args.invite_dir)?;
        }
        for i in 0..args.invites {
            let text = key.invite(&args.public_address, valid)?;
            let path = args.invite_dir.join(format!("invite-{}.txt", i + 1));
            std::fs::write(&path, format!("{text}\n"))?;
            log::info!("wrote {}", path.display());
        }
        ServerLink::udp_secure(addr, args.max_players, args.public_address.clone(), &key)
            .context("opening the port")?
    };
    let policy = DefaultPolicy {
        allow_time: args.allow_time,
        allow_weather: args.allow_weather,
        ..Default::default()
    };
    let config = ServerConfig {
        name: args.name.clone(),
        carry: host.pack.carry,
        ..Default::default()
    };
    let mut server = Server::with_policy(link, config, Box::new(policy));
    log::info!(
        "serving seed {} on {} (pack {} {})",
        host.seed,
        server
            .local_addr()
            .map_or_else(|| addr.to_string(), |a| a.to_string()),
        host.pack.id.name,
        host.pack.id.version
    );
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        // The handler's thread only waits for the signal (networking.md
        // §20: no worker threads of networking's own).
        ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst))
            .context("installing the Ctrl+C handler")?;
    }
    let started = Instant::now();
    let mut last = Instant::now();
    let step = Duration::from_secs(1) / 120;
    while !stop.load(Ordering::SeqCst)
        && args
            .exit_after
            .is_none_or(|s| started.elapsed().as_secs_f32() < s)
    {
        let now = Instant::now();
        host.serve(&mut server, now - last, None)?;
        last = now;
        for e in server.take_events() {
            match e {
                ServerEventKind::Joined(id, name) => log::info!("{name} joined ({})", id.0),
                ServerEventKind::Left(id, name, why) => {
                    log::info!("{name} left ({}): {why}", id.0);
                }
                ServerEventKind::Rejected(why) => log::info!("refused a client: {why}"),
            }
        }
        let spent = now.elapsed();
        if spent < step {
            std::thread::sleep(step - spent);
        }
    }
    log::info!("stopping");
    server.shutdown();
    if let Some(path) = &args.save {
        host.save_to(path)
            .with_context(|| format!("saving {}", path.display()))?;
    }
    Ok(())
}
