//! The water flags on the core (`docs/systems/water.md` "Consumers"):
//! `--water-steps` and `--water-set fluid.NAME=VALUE` set the core's fluid
//! settings ([`FluidParams`]) over the pack's `[water.fluid]` table
//! (`WaterArgs::apply` puts them in the world's `WaterConfig`, which the
//! core starts from), and `--water-report` runs the core's reference dam
//! break (on the defaults and the flags: the pack's table is not read, so
//! the reference hash compares across packs).

use anyhow::{Result, anyhow, bail};
use lithium_sim::Simulation;
use lithium_sim::water::core::FluidParams;
use lithium_sim::water::reference::v2;

use crate::water::WaterArgs;

/// The prefix of a `--water-set` entry that names a core setting.
pub(crate) const FLUID: &str = "fluid.";

/// Ticks of the reference dam break after the dam opens (30 s at 20
/// ticks per second).
const REPORT_TICKS: u64 = 600;

impl WaterArgs {
    /// `base` with `--water-steps` (the core's water steps per second)
    /// and the `fluid.` entries of `--water-set`.
    pub(crate) fn fluid_params(&self, base: FluidParams) -> Result<FluidParams> {
        let mut p = base;
        if let Some(s) = self.water_steps {
            p.set("steps_per_second", &s.to_string())
                .map_err(|e| anyhow!("--water-steps {s}: {e}"))?;
        }
        for a in &self.water_set {
            let Some(rest) = a.strip_prefix(FLUID) else {
                continue;
            };
            let Some((name, value)) = rest.split_once('=') else {
                bail!("--water-set {a:?}: expected fluid.NAME=VALUE");
            };
            p.set(name.trim(), value)
                .map_err(|e| anyhow!("--water-set {a:?}: {e}"))?;
        }
        Ok(p)
    }

    /// Refuse a `fluid.` entry when `sim` moves no liquid (its settings
    /// reached the core through the world's `WaterConfig`).
    pub(crate) fn check_core(&self, sim: &mut Simulation) -> Result<()> {
        let liquid = sim.water().liquid();
        if sim.water_core_mut().fluids_mut().of_mut(liquid).is_none()
            && let Some(a) = self.water_set.iter().find(|a| a.starts_with(FLUID))
        {
            bail!("--water-set {a:?}: the pack has no flowing liquid");
        }
        Ok(())
    }
}

/// `--water-report`: the core's reference dam break on 1, 2, 4 and 8
/// threads.
pub(crate) fn report(args: &WaterArgs) -> Result<()> {
    let params = args.fluid_params(FluidParams::default())?;
    println!(
        "water report: the water core's reference dam break (a 12 m stone box, its 1.5 x 2 m reservoir), {REPORT_TICKS} ticks after the dam opens, {} water steps/s, CFL {:.2}",
        params.steps_per_second,
        params.cfl_per_mille as f64 / 1000.0
    );
    let mut first = None;
    for threads in [1, 2, 4, 8] {
        let r = v2::dam_break(&params, threads, REPORT_TICKS)?;
        let rest = r.rest_tick.map_or("still moving".to_string(), |t| {
            format!("at rest from tick {t} ({:.2} s)", t as f64 / 20.0)
        });
        println!(
            "  {threads} threads: hash {:#018x}, {} bodies, {} steps of {} substeps, {rest}, {:.1} ms ({:.3} ms a tick, slowest {:.2})",
            r.hash,
            r.bodies,
            r.steps,
            r.substeps,
            r.ms,
            r.ms / REPORT_TICKS as f64,
            r.max_ms
        );
        if r.mass.0 != r.mass.1 {
            bail!(
                "the dam break's water changed: {} to {}",
                r.mass.0,
                r.mass.1
            );
        }
        match first {
            None => first = Some(r.hash),
            Some(h) if h != r.hash => bail!("the dam break differs between thread counts"),
            Some(_) => {}
        }
    }
    if params == FluidParams::default() {
        println!("  the defaults: hashes must match across platforms and thread counts");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use lithium_sim::water::WaterConfig;

    use super::*;

    fn args(flags: &[&str]) -> WaterArgs {
        crate::Cli::parse_from(std::iter::once("lithium").chain(flags.iter().copied()))
            .render
            .water
    }

    #[test]
    fn the_water_flags_reach_the_cores_settings() {
        let a = args(&[
            "--water-steps",
            "60",
            "--water-set",
            "blast_reach_cm=150",
            "--water-set",
            "fluid.cfl_per_mille=500",
            "--water-set",
            "fluid.critical_cap=false",
        ]);
        let c = a.apply(WaterConfig::default()).expect("the [water] fields");
        let flagged = a
            .fluid_params(FluidParams::default())
            .expect("the fluid fields");
        assert_eq!(
            c,
            WaterConfig {
                blast_reach_cm: 150,
                fluid: flagged,
                ..WaterConfig::default()
            }
        );
        // Keys of a solver that does not exist are unknown keys like any other.
        for bad in ["no_such_key=1", "core=\"v2\""] {
            assert!(
                args(&["--water-set", bad])
                    .apply(WaterConfig::default())
                    .is_err(),
                "{bad}"
            );
        }
        let p = a
            .fluid_params(FluidParams::default())
            .expect("the fluid fields");
        assert_eq!(p.steps_per_second, 60);
        assert_eq!(p.cfl_per_mille, 500);
        assert!(!p.critical_cap);
        assert_eq!(
            p,
            FluidParams {
                steps_per_second: 60,
                cfl_per_mille: 500,
                critical_cap: false,
                ..FluidParams::default()
            }
        );
    }

    /// A pack's `[water.fluid]` table reaches the world's settings and a
    /// flag overrides one of its keys.
    #[test]
    fn a_flag_overrides_the_packs_fluid_table() {
        let pack: WaterConfig = toml::from_str("[fluid]\nrest_reach = 64\ncfl_per_mille = 600\n")
            .expect("a pack table");
        assert_eq!(pack.fluid.rest_reach, 64);
        let c = args(&["--water-set", "fluid.rest_reach=256"])
            .apply(pack)
            .expect("the flags");
        assert_eq!(c.fluid.rest_reach, 256);
        assert_eq!(c.fluid.cfl_per_mille, 600);
        let c = args(&[]).apply(pack).expect("no flags");
        assert_eq!(c, pack);
    }

    #[test]
    fn bad_fluid_settings_are_refused() {
        let unknown = args(&["--water-set", "fluid.cell_voxels=8"]);
        assert!(unknown.fluid_params(FluidParams::default()).is_err());
        // 240 steps a second are more than a clock step.
        let fast = args(&["--water-steps", "240"]);
        assert!(fast.fluid_params(FluidParams::default()).is_err());
        let no_value = args(&["--water-set", "fluid.film"]);
        assert!(no_value.fluid_params(FluidParams::default()).is_err());
    }
}
