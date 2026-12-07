//! Slots and counting: which materials sound, and how many of each a
//! brick holds (see the parent module).

use lithium_core::MaterialRegistry;
use lithium_core::consts::BRICK_VOXELS;
use lithium_core::materials::{
    FLAG_BLADE, FLAG_EMISSIVE, FLAG_FOLIAGE, FLAG_LIQUID, FLAG_TRANSLUCENT,
};

use super::{BrickCounts, MAX_SLOTS};
use crate::category::AmbienceRegistry;

/// Where a slot's members come from.
#[derive(Debug, Clone, PartialEq)]
pub enum SlotKind {
    /// Every voxel of the member materials.
    Materials,
    /// Liquid voxels with open air (or foliage) above.
    SurfaceWater,
    /// Dry solid voxels (not liquid, not foliage) with open air above.
    Ground,
}

/// One slot.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    /// Name (the category's, or `surface_water` / `ground`).
    pub name: String,
    /// What it counts.
    pub kind: SlotKind,
}

/// The slots and the material table (see the module docs).
#[derive(Debug, Clone)]
pub struct SlotTable {
    /// The slots in order.
    pub slots: Vec<Slot>,
    /// Bit `s` set: material counts in [`SlotKind::Materials`] slot `s`.
    pub(crate) lut: [u32; 256],
    /// Liquid materials.
    pub(crate) liquid: [bool; 256],
    /// Dry solid materials (ground candidates).
    pub(crate) dry: [bool; 256],
    /// Materials that count as open air above a surface (air, foliage).
    pub(crate) open: [bool; 256],
    surface_water: usize,
    ground: usize,
}

/// Flag names as `sounds.toml` writes them.
pub fn flag_bit(name: &str) -> Option<u32> {
    Some(match name {
        "foliage" => FLAG_FOLIAGE,
        "blade" => FLAG_BLADE,
        "liquid" => FLAG_LIQUID,
        "emissive" => FLAG_EMISSIVE,
        "translucent" => FLAG_TRANSLUCENT,
        _ => return None,
    })
}

impl SlotTable {
    /// The slots of `registry`'s categories that count materials, resolved
    /// against `materials` (unknown names and flags are skipped with a
    /// warning), plus `extra` named material sets (event triggers) and
    /// the two surface slots. Slots past [`MAX_SLOTS`] are dropped with a
    /// warning.
    pub fn build(
        materials: &MaterialRegistry,
        registry: &AmbienceRegistry,
        extra: &[(String, Vec<String>)],
    ) -> Self {
        let mut slots = Vec::new();
        let mut lut = [0u32; 256];
        let mut add = |name: &str, members: &dyn Fn(u8) -> bool, slots: &mut Vec<Slot>| {
            if slots.len() + 2 >= MAX_SLOTS {
                log::warn!("sound map: more than {MAX_SLOTS} slots; {name:?} is not counted");
                return;
            }
            let s = slots.len();
            for m in 1..=255u8 {
                if members(m) {
                    lut[m as usize] |= 1 << s;
                }
            }
            slots.push(Slot {
                name: name.to_string(),
                kind: SlotKind::Materials,
            });
        };
        let flags_of = |m: u8| materials.get(m).flags;
        let ids = |names: &[String], what: &str| -> Vec<u8> {
            names
                .iter()
                .filter_map(|n| {
                    let id = materials.id_of(n);
                    if id.is_none() {
                        log::warn!("sounds: {what}: no material {n:?} in this pack");
                    }
                    id
                })
                .collect()
        };
        for c in registry.categories() {
            let d = &c.def;
            if d.source.is_some() || (d.materials.is_empty() && d.flags.is_empty()) {
                continue;
            }
            let list = ids(&d.materials, &c.name);
            let need = d
                .flags
                .iter()
                .filter_map(|f| flag_bit(f))
                .fold(0, |a, b| a | b);
            let deny = d
                .not_flags
                .iter()
                .filter_map(|f| flag_bit(f))
                .fold(0, |a, b| a | b);
            let by_flags = !d.flags.is_empty();
            add(
                &c.name,
                &|m| {
                    let f = flags_of(m);
                    list.contains(&m) || (by_flags && f & need == need && f & deny == 0)
                },
                &mut slots,
            );
        }
        for (name, names) in extra {
            let list = ids(names, name);
            add(name, &|m| list.contains(&m), &mut slots);
        }
        let surface_water = slots.len();
        slots.push(Slot {
            name: "surface_water".into(),
            kind: SlotKind::SurfaceWater,
        });
        let ground = slots.len();
        slots.push(Slot {
            name: "ground".into(),
            kind: SlotKind::Ground,
        });
        let mut liquid = [false; 256];
        let mut dry = [false; 256];
        let mut open = [false; 256];
        open[0] = true;
        for m in 1..=255u8 {
            let f = flags_of(m);
            let solid = materials.solid(m);
            liquid[m as usize] = f & FLAG_LIQUID != 0 || materials.flows(m);
            open[m as usize] = f & FLAG_FOLIAGE != 0 || !solid && !liquid[m as usize];
            dry[m as usize] = solid && !liquid[m as usize] && f & FLAG_FOLIAGE == 0;
        }
        Self {
            slots,
            lut,
            liquid,
            dry,
            open,
            surface_water,
            ground,
        }
    }

    /// The slot named `name`.
    pub fn slot(&self, name: &str) -> Option<usize> {
        self.slots.iter().position(|s| s.name == name)
    }

    /// The surface water slot.
    pub fn surface_water(&self) -> usize {
        self.surface_water
    }

    /// The dry ground slot.
    pub fn ground(&self) -> usize {
        self.ground
    }

    /// Bit mask of the material slots material `m` counts in.
    pub fn mask(&self, m: u8) -> u32 {
        self.lut[m as usize]
    }
}

/// A brick's contents as counting sees them.
#[derive(Debug, Clone, Copy)]
pub enum BrickData<'a> {
    /// Air.
    Empty,
    /// One material throughout.
    Uniform(u8),
    /// Voxels, index `x + y*8 + z*64`.
    Voxels(&'a [u8; BRICK_VOXELS]),
}

impl BrickData<'_> {
    #[inline]
    fn at(&self, i: usize) -> u8 {
        match self {
            BrickData::Empty => 0,
            BrickData::Uniform(m) => *m,
            BrickData::Voxels(v) => v[i],
        }
    }
}

/// Count brick `b` (with `above` the brick on top of it) into `out`.
pub fn count_brick(t: &SlotTable, b: BrickData<'_>, above: BrickData<'_>, out: &mut BrickCounts) {
    *out = [0; MAX_SLOTS];
    let top_open = |i: usize| t.open[above.at(i) as usize];
    match b {
        BrickData::Empty => {}
        BrickData::Uniform(m) => {
            let mut mask = t.lut[m as usize];
            while mask != 0 {
                let s = mask.trailing_zeros() as usize;
                out[s] = BRICK_VOXELS as u16;
                mask &= mask - 1;
            }
            let surf = if t.liquid[m as usize] {
                Some(t.surface_water)
            } else if t.dry[m as usize] {
                Some(t.ground)
            } else {
                None
            };
            if let Some(s) = surf {
                // Only the top layer can be a surface.
                out[s] = (0..64)
                    .filter(|&xz| top_open((xz & 7) + (xz >> 3) * 64))
                    .count() as u16;
            }
        }
        BrickData::Voxels(v) => {
            for (i, &m) in v.iter().enumerate() {
                if m == 0 {
                    continue;
                }
                let mut mask = t.lut[m as usize];
                while mask != 0 {
                    let s = mask.trailing_zeros() as usize;
                    out[s] += 1;
                    mask &= mask - 1;
                }
                let (liq, dry) = (t.liquid[m as usize], t.dry[m as usize]);
                if liq || dry {
                    let y = (i >> 3) & 7;
                    let up = if y < 7 {
                        t.open[v[i + 8] as usize]
                    } else {
                        top_open(i - 56)
                    };
                    if up {
                        out[if liq { t.surface_water } else { t.ground }] += 1;
                    }
                }
            }
        }
    }
}
