//! What two machines must agree on to share a world (networking.md §5,
//! readiness constraint 7): the generator and its pipeline for the world's
//! seed, the content pack, the registries that number materials,
//! commands, patterns and rules, and the tick rate.

use lithium_core::hash::StableHasher;
use lithium_core::{SaveIdentity, Session, World};
use lithium_sim::Simulation;

use crate::codec::{DecodeError, In, Out};

/// A machine's world identity, compared field by field in the handshake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetIdentity {
    /// `lithium_gen::GENERATOR_VERSION`.
    pub generator_version: u32,
    /// `GeneratorPipeline::stable_hash` for the server's seed.
    pub terrain_hash: u64,
    /// Content pack name.
    pub pack_name: String,
    /// Content pack version.
    pub pack_version: String,
    /// `MaterialRegistry::version`.
    pub material_version: u32,
    /// `CommandRegistry::version`.
    pub command_version: u32,
    /// A hash of the placement pattern table.
    pub pattern_version: u32,
    /// The simulation's rule table version (0 without a simulation).
    pub rule_version: u32,
    /// Simulation ticks per second (0 without a simulation).
    pub tps: u32,
}

/// A 32-bit stable hash of an `(id, name)` table.
fn table_version(table: &[(u16, String)]) -> u32 {
    let mut h = StableHasher::new();
    for (id, name) in table {
        h.write_u32(*id as u32);
        h.write_bytes(name.as_bytes());
    }
    let v = h.finish();
    (v ^ (v >> 32)) as u32
}

impl NetIdentity {
    /// The identity of `world` run by `session`, made with the generator
    /// version `generator_version`, pipeline hash `terrain_hash` (for the
    /// world's seed) and the content pack `pack_name` `pack_version`.
    pub fn of(
        world: &World,
        session: &Session,
        generator_version: u32,
        terrain_hash: u64,
        pack_name: &str,
        pack_version: &str,
    ) -> Self {
        let sim = session.ticks_as::<Simulation>();
        Self {
            generator_version,
            terrain_hash,
            pack_name: pack_name.into(),
            pack_version: pack_version.into(),
            material_version: world.materials.version(),
            command_version: world.commands.version(),
            pattern_version: table_version(&world.patterns.table()),
            rule_version: sim.map_or(0, |s| table_version(&s.rule_table())),
            tps: sim.map_or(0, |s| s.state().config().tps),
        }
    }

    /// The first difference from `server`'s identity, as a reason a
    /// player can read; `None` when they agree.
    pub fn mismatch(&self, server: &NetIdentity) -> Option<String> {
        let num = |what: &str, mine: u64, theirs: u64| {
            (mine != theirs)
                .then(|| format!("{what}: the server has {theirs}, this game has {mine}"))
        };
        let hex = |what: &str, mine: u64, theirs: u64| {
            (mine != theirs)
                .then(|| format!("{what}: the server has {theirs:#x}, this game has {mine:#x}"))
        };
        num(
            "generator version",
            self.generator_version.into(),
            server.generator_version.into(),
        )
        .or_else(|| {
            (self.pack_name != server.pack_name).then(|| {
                format!(
                    "content pack: the server runs {:?}, this game {:?}",
                    server.pack_name, self.pack_name
                )
            })
        })
        .or_else(|| {
            (self.pack_version != server.pack_version).then(|| {
                format!(
                    "content pack version: the server has {:?}, this game {:?}",
                    server.pack_version, self.pack_version
                )
            })
        })
        .or_else(|| {
            hex(
                "terrain generator settings",
                self.terrain_hash,
                server.terrain_hash,
            )
        })
        .or_else(|| {
            hex(
                "material table",
                self.material_version.into(),
                server.material_version.into(),
            )
        })
        .or_else(|| {
            hex(
                "command table",
                self.command_version.into(),
                server.command_version.into(),
            )
        })
        .or_else(|| {
            hex(
                "placement patterns",
                self.pattern_version.into(),
                server.pattern_version.into(),
            )
        })
        .or_else(|| {
            hex(
                "simulation rules",
                self.rule_version.into(),
                server.rule_version.into(),
            )
        })
        .or_else(|| num("simulation tick rate", self.tps.into(), server.tps.into()))
    }

    /// What a save made by this machine is stamped with.
    pub fn save_identity(&self) -> SaveIdentity {
        SaveIdentity {
            generator_version: self.generator_version,
            terrain_hash: self.terrain_hash,
            pack_name: self.pack_name.clone(),
            pack_version: self.pack_version.clone(),
            material_version: self.material_version,
            command_version: self.command_version,
        }
    }

    pub(crate) fn write(&self, o: &mut Out) {
        o.u32(self.generator_version)
            .u64(self.terrain_hash)
            .str(&self.pack_name)
            .str(&self.pack_version)
            .u32(self.material_version)
            .u32(self.command_version)
            .u32(self.pattern_version)
            .u32(self.rule_version)
            .u32(self.tps);
    }

    pub(crate) fn read(r: &mut In<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            generator_version: r.u32()?,
            terrain_hash: r.u64()?,
            pack_name: r.str()?,
            pack_version: r.str()?,
            material_version: r.u32()?,
            command_version: r.u32()?,
            pattern_version: r.u32()?,
            rule_version: r.u32()?,
            tps: r.u32()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> NetIdentity {
        NetIdentity {
            generator_version: 34,
            terrain_hash: 0xabc,
            pack_name: "default".into(),
            pack_version: "0.4".into(),
            material_version: 1,
            command_version: 2,
            pattern_version: 3,
            rule_version: 4,
            tps: 20,
        }
    }

    #[test]
    fn identity_mismatch_names_the_field() {
        let a = id();
        assert_eq!(a.mismatch(&a), None);
        type Change = fn(&mut NetIdentity);
        let cases: [(Change, &str); 9] = [
            (|i| i.generator_version += 1, "generator version"),
            (|i| i.terrain_hash ^= 1, "terrain generator settings"),
            (|i| i.pack_name = "example".into(), "content pack:"),
            (|i| i.pack_version = "0.5".into(), "content pack version"),
            (|i| i.material_version += 1, "material table"),
            (|i| i.command_version += 1, "command table"),
            (|i| i.pattern_version += 1, "placement patterns"),
            (|i| i.rule_version += 1, "simulation rules"),
            (|i| i.tps = 10, "tick rate"),
        ];
        for (change, name) in cases {
            let mut b = id();
            change(&mut b);
            let why = a.mismatch(&b).expect("differs");
            assert!(why.contains(name), "{why:?} should name {name}");
        }
    }

    #[test]
    fn identity_round_trips() {
        let mut o = Out::default();
        id().write(&mut o);
        let b = o.finish();
        let mut r = In(&b);
        assert_eq!(NetIdentity::read(&mut r).unwrap(), id());
        r.end().unwrap();
        for n in 0..b.len() {
            assert!(NetIdentity::read(&mut In(&b[..n])).is_err());
        }
    }
}
