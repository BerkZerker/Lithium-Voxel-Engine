//! Demo scenes: named set-ups run on the offscreen scene once the world has
//! streamed in (a glowing sphere, a tower of boxes, floating wood...),
//! for screenshots, benchmarks and checks without a window.
//!
//! A demo is a [`Demo`] in a [`DemoRegistry`]. The reference client
//! registers the engine's demos ([`DemoRegistry::engine`]: `glow`,
//! `stack`, `drop`, `objects`, `flotsam`) and then the game's
//! ([`crate::Game::demos`]). `--demo NAME[=ARG]` runs any registered demo.
//! Requested demos run in registration order.

mod glow;

pub(crate) use glow::place_glow_sphere;

use anyhow::{Context, Result, bail};
use lithium_content::ContentPack;
use lithium_core::{Session, World};
use lithium_render::Camera;

use crate::cli::RenderArgs;
use crate::scene::Scene;

/// What a demo builds in: the session's world, camera, simulation and
/// content pack, once the world has streamed in.
pub struct DemoScene<'a> {
    /// The world (edit and spawn commands go through its command path).
    pub world: &'a mut World,
    /// The camera the frames are rendered from; a demo may move it.
    pub camera: &'a mut Camera,
    /// The session (to simulate time).
    pub session: &'a mut Session,
    /// The content pack (materials by name, the torch, tools ...).
    pub pack: &'a ContentPack,
}

/// What a demo is run with.
pub struct DemoCtx<'a> {
    /// The command line (camera given or not, `--demo-seconds`, ...).
    pub(crate) args: &'a RenderArgs,
    /// The request's argument (`--demo NAME=ARG`, or a flag's value).
    pub(crate) arg: Option<&'a str>,
}

impl DemoCtx<'_> {
    /// The request's argument (`--demo NAME=ARG`, or a flag's value).
    pub fn arg(&self) -> Option<&str> {
        self.arg
    }

    /// Whether the command line placed the camera (`--camera`): a demo
    /// that frames its scene leaves the camera alone then.
    pub fn camera_given(&self) -> bool {
        self.args.camera.is_some()
    }

    /// `--demo-seconds`: how long a simulated demo runs.
    pub fn seconds(&self) -> f32 {
        self.args.demo_seconds
    }

    /// The argument parsed as `T`, or `default` without one.
    pub fn parse<T: std::str::FromStr>(&self, name: &str, default: Option<T>) -> Result<T>
    where
        T::Err: std::error::Error + Send + Sync + 'static,
    {
        match (self.arg, default) {
            (Some(a), _) => a
                .parse()
                .with_context(|| format!("--demo {name}={a}: not a valid argument")),
            (None, Some(d)) => Ok(d),
            (None, None) => bail!("--demo {name} needs an argument (--demo {name}=N)"),
        }
    }
}

/// One demo scene.
pub trait Demo {
    /// The name `--demo` selects it by.
    fn name(&self) -> &'static str;
    /// One line for `--demo`'s error message: what it builds.
    fn about(&self) -> &'static str;
    /// Whether the scene is built at the world origin (the spawn moves
    /// there before streaming).
    fn at_origin(&self) -> bool {
        false
    }
    /// Build the scene (edit and spawn commands, simulated time, the
    /// camera when none was given).
    fn run(&self, scene: &mut DemoScene<'_>, ctx: &DemoCtx<'_>) -> Result<()>;
}

/// The registered demos, in the order they run.
#[derive(Default)]
pub struct DemoRegistry {
    demos: Vec<Box<dyn Demo>>,
}

/// A demo the command line asked for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DemoRequest {
    /// The demo's name.
    pub name: String,
    /// Its argument, if any.
    pub arg: Option<String>,
}

impl DemoRegistry {
    /// The engine's demos: `glow`, `objects`, `stack`, `drop`, `flotsam`.
    pub fn engine() -> Self {
        let mut r = Self::default();
        r.register(Box::new(Glow));
        r.register(Box::new(Stack));
        r.register(Box::new(Drop));
        r.register(Box::new(Objects));
        r.register(Box::new(Flotsam));
        r
    }

    /// The reference client's demos: the engine's, then the running
    /// game's ([`crate::Game::demos`]).
    pub(crate) fn reference() -> Self {
        let mut r = Self::engine();
        (crate::game().demos)(&mut r);
        r
    }

    /// Add a demo; a later one with the same name replaces it in place.
    pub fn register(&mut self, demo: Box<dyn Demo>) {
        match self.demos.iter().position(|d| d.name() == demo.name()) {
            Some(i) => self.demos[i] = demo,
            None => self.demos.push(demo),
        }
    }

    /// The demo called `name`.
    pub fn get(&self, name: &str) -> Option<&dyn Demo> {
        self.demos
            .iter()
            .find(|d| d.name() == name)
            .map(|d| d.as_ref())
    }

    /// The registered names, in the order the demos run.
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.demos.iter().map(|d| d.name())
    }

    /// Every registered name with its line, for messages.
    pub(crate) fn describe(&self) -> String {
        self.demos
            .iter()
            .map(|d| format!("{} ({})", d.name(), d.about()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Check that every request names a registered demo.
    pub(crate) fn check(&self, requests: &[DemoRequest]) -> Result<()> {
        for r in requests {
            if self.get(&r.name).is_none() {
                bail!(
                    "--demo {}: no such demo; registered: {}",
                    r.name,
                    self.describe()
                );
            }
        }
        Ok(())
    }

    /// Whether a requested demo builds at the world origin.
    pub(crate) fn at_origin(&self, requests: &[DemoRequest]) -> bool {
        requests
            .iter()
            .any(|r| self.get(&r.name).is_some_and(|d| d.at_origin()))
    }

    /// Run the requested demos in registration order.
    pub(crate) fn run(
        &self,
        scene: &mut Scene,
        args: &RenderArgs,
        requests: &[DemoRequest],
    ) -> Result<()> {
        for demo in &self.demos {
            for r in requests.iter().filter(|r| r.name == demo.name()) {
                let ctx = DemoCtx {
                    args,
                    arg: r.arg.as_deref(),
                };
                let mut s = DemoScene {
                    world: &mut scene.world,
                    camera: &mut scene.camera,
                    session: &mut scene.session,
                    pack: &scene.pack,
                };
                demo.run(&mut s, &ctx)
                    .with_context(|| format!("demo {}", demo.name()))?;
            }
        }
        Ok(())
    }
}

/// The demos `args` asks for: every `--demo NAME[=ARG]`.
pub(crate) fn requests(args: &RenderArgs) -> Vec<DemoRequest> {
    args.demo
        .iter()
        .map(|d| match d.split_once('=') {
            Some((n, a)) => DemoRequest {
                name: n.to_owned(),
                arg: Some(a.to_owned()),
            },
            None => DemoRequest {
                name: d.clone(),
                arg: None,
            },
        })
        .collect()
}

/// `glow` (`--demo glow`): a 1 m sphere of the pack's `glow` 5 m ahead.
struct Glow;

impl Demo for Glow {
    fn name(&self) -> &'static str {
        "glow"
    }
    fn about(&self) -> &'static str {
        "a glowing sphere 5 m ahead"
    }
    fn run(&self, s: &mut DemoScene<'_>, _: &DemoCtx<'_>) -> Result<()> {
        place_glow_sphere(s.world, s.camera);
        Ok(())
    }
}

/// `stack=N` (`--demo stack=N`): a tower of N stone boxes, simulated.
struct Stack;

impl Demo for Stack {
    fn name(&self) -> &'static str {
        "stack"
    }
    fn about(&self) -> &'static str {
        "=N: a tower of N 0.5 m stone boxes 6 m ahead"
    }
    fn run(&self, s: &mut DemoScene<'_>, ctx: &DemoCtx<'_>) -> Result<()> {
        let n = ctx.parse::<u32>(self.name(), None)?;
        crate::objects::demo_stack(s.world, s.camera, s.session, n, ctx.seconds());
        crate::record::print_step_hashes(s.session);
        Ok(())
    }
}

/// `drop=D` (`--demo drop=D`): a stone block 10 m above the surface D m
/// ahead, not simulated.
struct Drop;

impl Demo for Drop {
    fn name(&self) -> &'static str {
        "drop"
    }
    fn about(&self) -> &'static str {
        "=D: a 1 m stone block 10 m above the surface D m ahead"
    }
    fn run(&self, s: &mut DemoScene<'_>, ctx: &DemoCtx<'_>) -> Result<()> {
        let d = ctx.parse::<f32>(self.name(), None)?;
        if !d.is_finite() {
            bail!("--demo drop={d}: not a finite distance");
        }
        crate::objects::demo_drop(s.world, s.camera, d);
        Ok(())
    }
}

/// `objects=N` (`--demo objects=N`): N balls cut out of the terrain and
/// tossed, simulated; they stay where the simulation left them while
/// rendering, so frames and benchmarks are reproducible.
struct Objects;

impl Demo for Objects {
    fn name(&self) -> &'static str {
        "objects"
    }
    fn about(&self) -> &'static str {
        "=N: N balls cut out of the terrain and tossed"
    }
    fn run(&self, s: &mut DemoScene<'_>, ctx: &DemoCtx<'_>) -> Result<()> {
        let n = ctx.parse::<u32>(self.name(), None)?;
        crate::objects::demo_objects(s.world, s.camera, s.session, n, ctx.seconds());
        crate::record::print_step_hashes(s.session);
        Ok(())
    }
}

/// `flotsam=N` (`--demo flotsam=N`): N pieces of wood set on the water,
/// simulated: floats on the sea's waves.
struct Flotsam;

impl Demo for Flotsam {
    fn name(&self) -> &'static str {
        "flotsam"
    }
    fn about(&self) -> &'static str {
        "=N: N pieces of wood on the water 4-20 m ahead"
    }
    fn run(&self, s: &mut DemoScene<'_>, ctx: &DemoCtx<'_>) -> Result<()> {
        let n = ctx.parse::<u32>(self.name(), None)?;
        crate::objects::demo_flotsam(s.world, s.camera, s.session, n, ctx.seconds());
        crate::record::print_step_hashes(s.session);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
