//! `lithium gen-stages`: the generator's catalogue (for a generator suite).
//! Prints every stage kind a `generator.toml` may name with its parameters
//! (key, type, unit, default, range) as TOML, then checks the content
//! pack's `generator.toml` against it and says whether it builds.

use anyhow::{Context as _, Result};
use serde::Serialize;

/// Arguments for `gen-stages`.
#[derive(Debug, clap::Args)]
pub(crate) struct GenStagesArgs {
    /// Content pack whose `generator.toml` to check (default as for the
    /// renderer).
    #[arg(long)]
    pub content: Option<std::path::PathBuf>,
    /// Only the kinds and what each adds, without their parameters.
    #[arg(long)]
    pub brief: bool,
}

/// The printed catalogue: one `[[stage]]` table per kind.
#[derive(Serialize)]
struct Catalog {
    stage: Vec<lithium_gen::StageInfo>,
}

/// Run `gen-stages` (see the module docs).
pub(crate) fn run(args: &GenStagesArgs) -> Result<()> {
    let registry = lithium_gen::GeneratorRegistry::new();
    let stage = registry.catalog();
    if args.brief {
        for s in &stage {
            println!("{:<11} {}", s.kind, s.summary);
        }
    } else {
        let text =
            toml::to_string_pretty(&Catalog { stage }).context("writing the catalogue as TOML")?;
        println!("{text}");
    }
    let pack = lithium_content::ContentPack::find(args.content.as_deref())?;
    let dir = pack.dir().map_or_else(
        || "the built-in pack".to_owned(),
        |d| d.display().to_string(),
    );
    match pack.pipeline(lithium_gen::REFERENCE_SEED, &registry) {
        Ok(p) => println!(
            "# {dir}: generator.toml builds: {}",
            p.stage_names().join(", ")
        ),
        Err(e) => println!("# {dir}: generator.toml is refused: {e:#}"),
    }
    Ok(())
}
