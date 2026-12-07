//! The data layout (`layout = "jigsaw"`): a structure written in
//! `generator.toml` as pieces of primitives joined at sockets, so a game
//! adds structures without Rust (extending.md "A structure"). Each
//! placed piece weathers as one member; all pieces stand on one
//! footprint around them.

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use super::layout::{Adapt, FloorRule, LayoutCx, StructureLayout};
use super::shape::{Class, Dir, Shape, Xf};
use super::sockets::{Limits, PieceDef, Pool, Socket, assemble};

/// A primitive of a data piece. Lengths in centimetres.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrimConfig {
    /// `box`, `arcade`, `cylinder`, `vault`, `gable`, `stairs` or
    /// `mound`.
    pub shape: String,
    /// Low corner of its box (x, y, z), piece-local.
    pub lo_cm: [i32; 3],
    /// High corner of its box (x, y, z).
    pub hi_cm: [i32; 3],
    /// Palette role.
    pub role: String,
    /// `wall`, `roof`, `floor`, `thin`, `rubble`, `solid` or `carve`.
    pub class: String,
    /// Arcade: distance between openings.
    pub pitch_cm: u32,
    /// Arcade: opening width.
    pub width_cm: u32,
    /// Arcade: bottom of the openings over the box's floor.
    pub sill_cm: u32,
    /// Arcade: spring line over the box's floor.
    pub spring_cm: u32,
    /// Arcade: arch rise.
    pub rise_cm: u32,
    /// Cylinder and vault: inner radius.
    pub inner_cm: u32,
    /// Gable: shell thickness.
    pub thick_cm: u32,
    /// Stairs: number of steps.
    pub steps: u32,
}

impl Default for PrimConfig {
    fn default() -> Self {
        Self {
            shape: "box".into(),
            lo_cm: [0; 3],
            hi_cm: [100; 3],
            role: String::new(),
            class: "wall".into(),
            pitch_cm: 400,
            width_cm: 150,
            sill_cm: 100,
            spring_cm: 220,
            rise_cm: 75,
            inner_cm: 0,
            thick_cm: 0,
            steps: 8,
        }
    }
}

/// A socket of a data piece.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SocketConfig {
    /// Piece-local position (x, y, z), centimetres.
    pub at_cm: [i32; 3],
    /// Outward direction: `+x`, `+z`, `-x` or `-z`.
    pub dir: String,
    /// The pool new pieces are drawn from.
    pub pool: String,
}

impl Default for SocketConfig {
    fn default() -> Self {
        Self {
            at_cm: [0; 3],
            dir: "+x".into(),
            pool: String::new(),
        }
    }
}

/// A data piece (`[[stage.set.jigsaw.piece]]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PieceConfig {
    /// Its name (pools name it).
    pub name: String,
    /// Low corner of its box (overlap test), centimetres.
    pub lo_cm: [i32; 3],
    /// High corner of its box.
    pub hi_cm: [i32; 3],
    /// The skyline's range over the floor, centimetres (`[h0, h1]`).
    pub skyline_cm: [i32; 2],
    /// Sockets; the first is its entry.
    #[serde(rename = "socket")]
    pub sockets: Vec<SocketConfig>,
    /// Its primitives, drawn in order.
    #[serde(rename = "prim")]
    pub prims: Vec<PrimConfig>,
}

impl Default for PieceConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            lo_cm: [-200, 0, -200],
            hi_cm: [200, 300, 200],
            skyline_cm: [0, 300],
            sockets: Vec::new(),
            prims: Vec::new(),
        }
    }
}

/// A data pool (`[[stage.set.jigsaw.pool]]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PoolConfig {
    /// Its name (sockets name it).
    pub name: String,
    /// Its pieces.
    pub pieces: Vec<String>,
    /// Their weights (missing: 1).
    pub weights: Vec<u32>,
    /// The piece placed when none fits (empty: none).
    pub fallback: String,
}

/// A set's data layout (`[stage.set.jigsaw]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JigsawConfig {
    /// The start piece.
    pub start: String,
    /// Deepest a piece is from the start.
    pub max_depth: u32,
    /// Most pieces.
    pub max_pieces: u32,
    /// Floor rule: `mean`, `low`, `high` or `below` (underground).
    pub floor: String,
    /// Depth of the floor under the lowest ground for `below`,
    /// centimetres.
    pub depth_cm: u32,
    /// Ground adaptation: `none`, `foundation`, `cut` or `bury`.
    pub adapt: String,
    /// The pools.
    #[serde(rename = "pool")]
    pub pools: Vec<PoolConfig>,
    /// The pieces.
    #[serde(rename = "piece")]
    pub pieces: Vec<PieceConfig>,
}

impl Default for JigsawConfig {
    fn default() -> Self {
        Self {
            start: String::new(),
            max_depth: 6,
            max_pieces: 24,
            floor: "mean".into(),
            depth_cm: 0,
            adapt: "foundation".into(),
            pools: Vec::new(),
            pieces: Vec::new(),
        }
    }
}

/// A primitive resolved.
#[derive(Debug, Clone)]
struct DataPrim {
    shape: Shape,
    lo: Vec3,
    hi: Vec3,
    role: String,
    class: Class,
}

/// The `jigsaw` layout of one set.
#[derive(Debug, Clone)]
pub struct Jigsaw {
    defs: Vec<PieceDef>,
    prims: Vec<Vec<DataPrim>>,
    skylines: Vec<(f32, f32)>,
    pools: Vec<Pool>,
    start: usize,
    limits: (u32, usize),
    floor: FloorRule,
    adapt: Adapt,
    roles: Vec<String>,
}

fn cm3(v: [i32; 3]) -> Vec3 {
    Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32) / 100.0
}

impl Jigsaw {
    /// The layout `c` describes, or why not.
    pub fn new(c: &JigsawConfig) -> Result<Self, String> {
        let piece = |name: &str| {
            c.pieces
                .iter()
                .position(|p| p.name == name)
                .ok_or_else(|| format!("jigsaw names piece {name:?}, which is not listed"))
        };
        let pool = |name: &str| {
            c.pools
                .iter()
                .position(|p| p.name == name)
                .ok_or_else(|| format!("jigsaw names pool {name:?}, which is not listed"))
        };
        let mut defs = Vec::new();
        let mut prims = Vec::new();
        let mut skylines = Vec::new();
        let mut roles: Vec<String> = Vec::new();
        for p in &c.pieces {
            let mut sockets = Vec::new();
            for s in &p.sockets {
                let dir = match s.dir.as_str() {
                    "+x" => Dir(0),
                    "+z" => Dir(1),
                    "-x" => Dir(2),
                    "-z" => Dir(3),
                    d => return Err(format!("piece {:?}: socket dir {d:?}", p.name)),
                };
                sockets.push(Socket {
                    at: cm3(s.at_cm),
                    dir,
                    pool: if s.pool.is_empty() {
                        usize::MAX
                    } else {
                        pool(&s.pool)?
                    },
                });
            }
            let mut list = Vec::new();
            for q in &p.prims {
                let cm = |v: u32| v as f32 / 100.0;
                let shape = match q.shape.as_str() {
                    "box" => Shape::Box,
                    "arcade" => Shape::Arcade {
                        pitch: cm(q.pitch_cm.max(10)),
                        width: cm(q.width_cm),
                        sill: cm(q.sill_cm),
                        spring: cm(q.spring_cm),
                        rise: cm(q.rise_cm),
                    },
                    "cylinder" => Shape::Cylinder {
                        inner: cm(q.inner_cm),
                    },
                    "vault" => Shape::Vault {
                        inner: cm(q.inner_cm),
                    },
                    "gable" => Shape::Gable {
                        thick: cm(q.thick_cm),
                    },
                    "stairs" => Shape::Stairs {
                        steps: q.steps.clamp(1, 255) as u8,
                    },
                    "mound" => Shape::Mound {
                        seed: list.len() as u32,
                    },
                    s => return Err(format!("piece {:?}: shape {s:?}", p.name)),
                };
                let class = match q.class.as_str() {
                    "wall" => Class::Wall,
                    "roof" => Class::Roof,
                    "floor" => Class::Floor,
                    "thin" => Class::Thin,
                    "rubble" => Class::Rubble,
                    "solid" => Class::Solid,
                    "carve" => Class::Carve,
                    s => return Err(format!("piece {:?}: class {s:?}", p.name)),
                };
                if class != Class::Carve && !roles.contains(&q.role) {
                    roles.push(q.role.clone());
                }
                list.push(DataPrim {
                    shape,
                    lo: cm3(q.lo_cm),
                    hi: cm3(q.hi_cm),
                    role: q.role.clone(),
                    class,
                });
            }
            defs.push(PieceDef {
                lo: cm3(p.lo_cm),
                hi: cm3(p.hi_cm),
                sockets,
            });
            prims.push(list);
            skylines.push((
                p.skyline_cm[0] as f32 / 100.0,
                p.skyline_cm[1] as f32 / 100.0,
            ));
        }
        let mut pools = Vec::new();
        for p in &c.pools {
            let mut entries = Vec::new();
            for (i, name) in p.pieces.iter().enumerate() {
                entries.push((piece(name)?, p.weights.get(i).copied().unwrap_or(1)));
            }
            pools.push(Pool {
                entries,
                fallback: if p.fallback.is_empty() {
                    None
                } else {
                    Some(piece(&p.fallback)?)
                },
            });
        }
        let floor = match c.floor.as_str() {
            "mean" => FloorRule::Mean,
            "low" => FloorRule::Low,
            "high" => FloorRule::High,
            "below" => FloorRule::Below(c.depth_cm as f32 / 100.0),
            f => return Err(format!("floor {f:?}")),
        };
        let adapt = match c.adapt.as_str() {
            "none" => Adapt::None,
            "foundation" => Adapt::Foundation,
            "cut" => Adapt::Cut,
            "bury" => Adapt::Bury,
            a => return Err(format!("adapt {a:?}")),
        };
        Ok(Self {
            start: piece(&c.start)?,
            defs,
            prims,
            skylines,
            pools,
            limits: (c.max_depth, c.max_pieces.max(1) as usize),
            floor,
            adapt,
            roles,
        })
    }
}

impl StructureLayout for Jigsaw {
    fn roles(&self) -> Vec<&str> {
        self.roles.iter().map(String::as_str).collect()
    }

    fn build(&self, cx: &mut LayoutCx<'_>) -> bool {
        let placed = assemble(
            cx,
            &self.defs,
            &self.pools,
            self.start,
            Xf::ID,
            Limits {
                depth: self.limits.0,
                pieces: self.limits.1,
                extent: cx.extent,
            },
        );
        let (mut lo, mut hi) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
        for p in &placed {
            let (a, b) = super::sockets::footprint_of(&self.defs[p.piece], &p.xf);
            lo = lo.min(a);
            hi = hi.max(b);
        }
        let anchor = cx.footprint(lo, hi, self.floor, self.adapt);
        let underground = matches!(self.floor, FloorRule::Below(_));
        for p in &placed {
            let (h0, h1) = self.skylines[p.piece];
            let m = cx.member(anchor, h0, h1, 1.0);
            let first = cx.prim_count();
            cx.in_frame(p.xf, |cx| {
                for q in &self.prims[p.piece] {
                    let role = cx.role(&q.role);
                    cx.add(q.shape, q.lo, q.hi, role, q.class, m);
                }
            });
            if underground {
                cx.breach_from(first);
            }
        }
        true
    }
}
