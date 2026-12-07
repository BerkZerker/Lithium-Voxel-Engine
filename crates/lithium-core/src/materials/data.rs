//! The material table as data ("Content packs"): a content pack's
//! `materials.toml`, the only source of a game's table (the engine has no
//! built-in table).
//!
//! One `[[material]]` entry per material; **the order defines the ids**,
//! so the first entry must be `air` (id 0). Names are the stable
//! identity. Looks are written as authored (sRGB albedo, an optional
//! linear `shade`); an entry registered from code as a linear
//! [`GpuMaterial`] is written with `albedo_linear`. Unknown fields are
//! errors. Missing look fields take the defaults of [`Look::srgb`];
//! missing physics fields (and a missing `[physics]` table) take
//! [`MaterialPhysics::default`]'s. `variation` scales the renderer's
//! per-voxel colour variation (1 by default, +-8 % value; the default
//! pack gives grass, flowers and leaves 2-2.5 for richer organic
//! variation). `transmission` (0..=1, opaque materials only) is the share
//! of the sun a face turned away from it lets through, tinted by
//! `transmission_tint` (the albedo's encoding; white by default): backlit
//! leaves. An opaque material flagged `foliage` and `tree` without a
//! `transmission` of its own takes the pack's `look.toml` `[foliage]
//! tree_transmission` in the renderer; its own value, 0 too, wins
//! ([`MaterialRegistry::own_transmission`]).
//!
//! Translucent materials carry the flag `"translucent"` and the optics
//! `tint` (transmittance of one voxel, in the albedo's encoding: sRGB
//! with `albedo`, linear with `albedo_linear`), `absorption` (per metre),
//! `ior` and `reflectance` (defaults to `((ior - 1) / (ior + 1))^2`),
//! `scattering` (per metre) and `body` (the colour it scatters, in the
//! albedo's encoding), and for liquids the `foam` colour and the
//! `shallow` bed gain; the optics are refused on an opaque material.
//! `flows = true` under `[physics]` makes a material a liquid to physics
//! and the water simulation (water only by default), with
//! `foam_threshold` (particle speed in cm/s) and `foam_half_life` (ticks)
//! driving its foam; `porous = n` makes ground absorb `n` fill units of
//! the liquid per clock step per wet face into the water's ground store
//! (sand and limestone in the default pack). `friction` (at least 0) and
//! `restitution` (0..=1) under `[physics]` are the material's object
//! contact coefficients; without them the physics settings'
//! apply. `fracture_cell_m` (metres, 0 off) and `fracture_weak` (`(0,
//! 1]`, 1 by default) give brittle rock Voronoi fracture cells, and
//! `mortar = true` marks a joint material that falls as particles out of
//! a loose wall; `replaceable = true` marks ground cover (grass
//! blades, flowers) a placement builds over as if it were air;
//! `foliage_reach = n` (steps through foliage, 0 by default) makes
//! foliage fall as leaves once no wood (a `tree` material that is not
//! `foliage`) lies within `n` steps; `attached = true` makes a
//! material a fixture that pops off (is removed) when the solid it
//! touches is gone, as a torch does (`crate::fixture`); `tool_class`
//! (`wood`, `stone`, `soil`, `foliage`, `crystal`, `liquid`) is what a
//! tool's strength table reads for it (by default its debris class's,
//! [`ToolClass::of_debris`]: trees name `wood`); `toughness = n` (1 to
//! 255, 1 by default) is the wear points a voxel takes from a hits tool
//! before it breaks:
//!
//! ```toml
//! [[material]]
//! name = "amber_glass"
//! albedo = [0.8, 0.6, 0.2]
//! flags = ["translucent"]
//! tint = [0.9, 0.6, 0.2]
//! ior = 1.5
//! physics = { drain = 2.0, density = 2500.0, debris = "shatter" }
//! ```
//!
//! ```toml
//! [[material]]
//! name = "brick"
//! albedo = [0.6, 0.2, 0.1]
//! physics = { drain = 3.0, density = 1900.0 }
//! ```

use serde::Deserialize;
use thiserror::Error;

use super::*;
use crate::destruct::material::{DebrisMode, Grain, ToolClass};

/// Why a material file was refused.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum MaterialFileError {
    /// Not valid TOML, or a field of the wrong type or name.
    #[error("material file: {0}")]
    Parse(String),
    /// Valid TOML that does not make a registry.
    #[error("material file: {0}")]
    Invalid(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    material: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    albedo: Option<[f32; 3]>,
    albedo_linear: Option<[f32; 3]>,
    shade: Option<f32>,
    roughness: Option<f32>,
    variation: Option<f32>,
    metallic: Option<f32>,
    emission: Option<[f32; 3]>,
    #[serde(default)]
    flags: Vec<String>,
    tint: Option<[f32; 3]>,
    absorption: Option<[f32; 3]>,
    ior: Option<f32>,
    reflectance: Option<f32>,
    scattering: Option<[f32; 3]>,
    body: Option<[f32; 3]>,
    foam: Option<[f32; 3]>,
    shallow: Option<f32>,
    transmission: Option<f32>,
    transmission_tint: Option<[f32; 3]>,
    physics: Option<PhysicsEntry>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PhysicsEntry {
    drain: Option<f32>,
    halo: Option<f32>,
    brittleness: Option<f32>,
    decay_per_m: Option<f32>,
    noise: Option<f32>,
    grain: Option<[f32; 2]>,
    density: Option<f32>,
    debris: Option<String>,
    tool_class: Option<String>,
    chunk: Option<[f32; 2]>,
    chunk_fraction: Option<f32>,
    repose_deg: Option<f32>,
    cohesion_m: Option<f32>,
    supports: Option<bool>,
    flows: Option<bool>,
    foam_threshold: Option<u16>,
    foam_half_life: Option<u16>,
    porous: Option<u16>,
    cantilever_pieces: Option<u8>,
    span_pieces: Option<u8>,
    transmits: Option<bool>,
    conducts: Option<bool>,
    friction: Option<f32>,
    restitution: Option<f32>,
    fracture_cell_m: Option<f32>,
    fracture_weak: Option<f32>,
    mortar: Option<bool>,
    replaceable: Option<bool>,
    foliage_reach: Option<u8>,
    attached: Option<bool>,
    toughness: Option<u8>,
}

const FLAG_NAMES: [(u32, &str); 13] = [
    (FLAG_EMISSIVE, "emissive"),
    (FLAG_FOLIAGE, "foliage"),
    (FLAG_LIQUID, "liquid"),
    (FLAG_BLADE, "blade"),
    (FLAG_TRANSLUCENT, "translucent"),
    (FLAG_TREE, "tree"),
    (FLAG_FLUTTER, "flutter"),
    (FLAG_FLUTTER_B, "flutter_b"),
    (FLAG_FLICKER, "flicker"),
    (FLAG_FLAME, "flame"),
    (FLAG_FIRE, "fire"),
    (FLAG_SHIMMER, "shimmer"),
    (FLAG_HUE_SHIFT, "hue_shift"),
];

fn debris_name(d: DebrisMode) -> &'static str {
    match d {
        DebrisMode::Rigid => "rigid",
        DebrisMode::Granular => "granular",
        DebrisMode::Shatter => "shatter",
        DebrisMode::Vanish => "vanish",
        DebrisMode::Inert => "inert",
    }
}

fn invalid(name: &str, what: &str) -> MaterialFileError {
    MaterialFileError::Invalid(format!("{name:?}: {what}"))
}

fn parse_flags(name: &str, flags: &[String]) -> Result<u32, MaterialFileError> {
    let mut bits = 0;
    for f in flags {
        if let Some((b, _)) = FLAG_NAMES.iter().find(|(_, n)| n == f) {
            bits |= b;
        } else if let Some(n) = f.strip_prefix("bit").and_then(|n| n.parse::<u32>().ok())
            && n < 32
        {
            bits |= 1 << n;
        } else {
            return Err(invalid(name, &format!("unknown flag {f:?}")));
        }
    }
    Ok(bits)
}

fn physics_of(name: &str, p: &PhysicsEntry) -> Result<MaterialPhysics, MaterialFileError> {
    let d = MaterialPhysics::default();
    let debris = match p.debris.as_deref() {
        None => d.debris,
        Some(s) => *DebrisMode::ALL
            .iter()
            .find(|m| debris_name(**m) == s)
            .ok_or_else(|| invalid(name, &format!("unknown debris {s:?}")))?,
    };
    let tool = match p.tool_class.as_deref() {
        None => None,
        Some(s) => Some(
            ToolClass::from_name(s)
                .ok_or_else(|| invalid(name, &format!("unknown tool_class {s:?}")))?,
        ),
    };
    let chunk = p.chunk.map_or(d.chunk, |[a, b]| (a, b));
    if p.friction.is_some_and(|f| !(f >= 0.0 && f.is_finite())) {
        return Err(invalid(name, "friction must be finite and at least 0"));
    }
    if p.restitution.is_some_and(|r| !(0.0..=1.0).contains(&r)) {
        return Err(invalid(name, "restitution must be in 0..=1"));
    }
    if p.fracture_cell_m
        .is_some_and(|c| !(c >= 0.0 && c.is_finite()))
    {
        return Err(invalid(
            name,
            "fracture_cell_m must be finite and at least 0",
        ));
    }
    if p.toughness == Some(0) {
        return Err(invalid(name, "toughness must be at least 1"));
    }
    if p.fracture_weak.is_some_and(|w| !(w > 0.0 && w <= 1.0)) {
        return Err(invalid(name, "fracture_weak must be in (0, 1]"));
    }
    Ok(MaterialPhysics {
        drain: p.drain.unwrap_or(d.drain),
        halo: p.halo.unwrap_or(d.halo),
        brittleness: p.brittleness.unwrap_or(d.brittleness),
        decay_per_m: p.decay_per_m.unwrap_or(d.decay_per_m),
        noise: p.noise.unwrap_or(d.noise),
        grain: p
            .grain
            .map_or(Grain::None, |[along, across]| Grain::Inferred {
                along,
                across,
            }),
        density: p.density.unwrap_or(d.density),
        debris,
        tool,
        chunk,
        chunk_fraction: p.chunk_fraction.unwrap_or(d.chunk_fraction),
        repose_deg: p.repose_deg.unwrap_or(d.repose_deg),
        cohesion_m: p.cohesion_m.unwrap_or(d.cohesion_m),
        supports: p.supports.unwrap_or(d.supports),
        flows: p.flows.unwrap_or(d.flows),
        foam_threshold: p.foam_threshold.unwrap_or(d.foam_threshold),
        foam_half_life: p.foam_half_life.unwrap_or(d.foam_half_life),
        porous: p.porous.unwrap_or(d.porous),
        cantilever_pieces: p.cantilever_pieces.or(d.cantilever_pieces),
        span_pieces: p.span_pieces.or(d.span_pieces),
        transmits: p.transmits.unwrap_or(d.transmits),
        conducts: p.conducts.unwrap_or(d.conducts),
        friction: p.friction,
        restitution: p.restitution,
        fracture_cell_m: p.fracture_cell_m.unwrap_or(d.fracture_cell_m),
        fracture_weak: p.fracture_weak.unwrap_or(d.fracture_weak),
        mortar: p.mortar.unwrap_or(d.mortar),
        replaceable: p.replaceable.unwrap_or(d.replaceable),
        foliage_reach: p.foliage_reach.unwrap_or(d.foliage_reach),
        attached: p.attached.unwrap_or(d.attached),
        toughness: p.toughness.unwrap_or(d.toughness),
    })
}

impl MaterialRegistry {
    /// Build a registry from a material file (see the module docs).
    pub fn from_toml(text: &str) -> Result<Self, MaterialFileError> {
        let file: File =
            toml::from_str(text).map_err(|e| MaterialFileError::Parse(e.to_string()))?;
        let entries = file.material;
        if entries.first().map(|e| e.name.as_str()) != Some("air") {
            return Err(MaterialFileError::Invalid(
                "the first material must be \"air\" (id 0)".into(),
            ));
        }
        if entries.len() > 256 {
            return Err(MaterialFileError::Invalid(format!(
                "{} materials (at most 256)",
                entries.len()
            )));
        }
        let air = &entries[0];
        if air.physics.is_some() {
            return Err(invalid("air", "air has no physics"));
        }
        let mut r = MaterialRegistry::empty();
        for (id, e) in entries.iter().enumerate().skip(1) {
            if r.id_of(&e.name).is_some() || e.name.is_empty() {
                return Err(invalid(&e.name, "duplicate or empty name"));
            }
            let flags = parse_flags(&e.name, &e.flags)?;
            let base = Look::srgb([0.0; 3]);
            let translucent = flags & FLAG_TRANSLUCENT != 0;
            let optics = e.tint.is_some()
                || e.absorption.is_some()
                || e.ior.is_some()
                || e.reflectance.is_some()
                || e.scattering.is_some()
                || e.body.is_some()
                || e.foam.is_some()
                || e.shallow.is_some();
            if optics && !translucent {
                return Err(invalid(
                    &e.name,
                    "tint, absorption, ior, reflectance, scattering, body, foam and shallow need the \"translucent\" flag",
                ));
            }
            let ior = e.ior.unwrap_or(base.ior);
            let mut look = Look {
                albedo: e.albedo.unwrap_or([0.0; 3]),
                shade: e.shade.unwrap_or(1.0),
                roughness: e.roughness.unwrap_or(base.roughness),
                metallic: e.metallic.unwrap_or(base.metallic),
                emission: e.emission.unwrap_or([0.0; 3]),
                flags,
                tint: e.tint.unwrap_or(base.tint),
                absorption: e.absorption.unwrap_or(base.absorption),
                ior,
                reflectance: e.reflectance.unwrap_or(if translucent {
                    reflectance_of_ior(ior)
                } else {
                    base.reflectance
                }),
                scattering: e.scattering.unwrap_or(base.scattering),
                body: e.body.unwrap_or(base.body),
                foam: e.foam.unwrap_or(base.foam),
                shallow: e.shallow.unwrap_or(base.shallow),
                variation: e.variation.unwrap_or(1.0),
                transmission: e.transmission.unwrap_or(base.transmission),
                transmission_tint: e.transmission_tint.unwrap_or(base.transmission_tint),
            };
            if !(look.transmission.is_finite() && (0.0..=1.0).contains(&look.transmission)) {
                return Err(invalid(&e.name, "transmission must be in 0..=1"));
            }
            if translucent && (e.transmission.is_some() || e.transmission_tint.is_some()) {
                return Err(invalid(
                    &e.name,
                    "transmission is for opaque materials (a translucent one passes light already)",
                ));
            }
            if !(look.variation.is_finite() && (0.0..=8.0).contains(&look.variation)) {
                return Err(invalid(&e.name, "variation must be in 0..=8"));
            }
            match (e.albedo, e.albedo_linear) {
                (Some(_), None) => {
                    r.set_entry(id, look.gpu());
                    r.looks[id] = Some(look);
                }
                (None, Some(linear)) if e.shade.is_none() => {
                    look.albedo = linear;
                    r.set_entry(
                        id,
                        GpuMaterial {
                            albedo: linear,
                            roughness: look.roughness,
                            emission: look.emission,
                            metallic: look.metallic,
                            tint: look.tint,
                            ior: look.ior,
                            absorption: look.absorption,
                            reflectance: look.reflectance,
                            scattering: look.scattering,
                            flags,
                            body: look.body,
                            variation: look.variation,
                            foam: look.foam,
                            shallow: look.shallow,
                            transmission_tint: look.transmission_tint,
                            transmission: look.transmission,
                        },
                    );
                }
                _ => {
                    return Err(invalid(
                        &e.name,
                        "give exactly one of albedo (sRGB, optional shade) or albedo_linear",
                    ));
                }
            }
            if e.transmission.is_some() {
                r.mark_own_transmission(id);
            }
            r.names[id] = Some(e.name.clone());
            let phys = physics_of(
                &e.name,
                e.physics.as_ref().unwrap_or(&PhysicsEntry::default()),
            )?;
            r.physics[id] = phys;
            r.fixtures |= phys.attached;
        }
        r.next = entries.len();
        Ok(r)
    }
}
