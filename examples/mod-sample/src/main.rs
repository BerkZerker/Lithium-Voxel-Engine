//! `cargo run --release -p mod-sample [-- PATH [WIDTHxHEIGHT]]`: build a
//! world with the clay mod, play it for a minute of game time and write a
//! screenshot (default `screenshots/mod_sample.png`, 1920x1080).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, Result};
use glam::UVec2;
use lithium_core::WorldConfig;
use mod_sample::Game;

fn main() -> Result<()> {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,wgpu_core=warn,wgpu_hal=warn,naga=warn"),
    )
    .init();
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(
        args.next()
            .unwrap_or_else(|| "screenshots/mod_sample.png".into()),
    );
    let size = match args.next() {
        Some(s) => {
            let (w, h) = s.split_once('x').context("size is WIDTHxHEIGHT")?;
            UVec2::new(w.parse()?, h.parse()?)
        }
        None => UVec2::new(1920, 1080),
    };
    let mut game = Game::new(1, WorldConfig::default())?;
    if !game.stream_in(Duration::from_secs(60)) {
        log::warn!("the world did not finish streaming in");
    }
    game.play(60.0)?;
    game.stream_in(Duration::from_secs(10));
    game.screenshot(size, 64, &path)?;
    println!("wrote {}", path.display());
    Ok(())
}
