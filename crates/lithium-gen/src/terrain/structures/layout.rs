//! Layouts: the programs that make a structure's primitives (generation.md
//! §16). A [`StructureLayout`] gets a [`LayoutCx`] at a start point and
//! adds footprints, members and primitives in local metres (x and z from
//! the start, y from the floor of the footprint each primitive stands
//! on); the stage then fits the footprints to the ground, places the
//! structure in the world and weathers it. Layouts are pure functions of
//! the start (its hash seeds [`LayoutCx`]'s random numbers), so every
//! chunk that asks builds the same structure.
//!
//! The built-in layouts are in `layouts/`; a game adds its own with
//! [`crate::GeneratorRegistry::register_layout`], or writes one as data
//! with the `jigsaw` layout (pieces joined at sockets, `jigsaw.rs`).

use std::collections::BTreeMap;

use glam::{Vec2, Vec3};

use super::shape::{Class, Prim, Shape, Xf};
use super::site::Probe;
use crate::hash::{next, unit};

/// A structure program (see the module docs). Implementations must be
/// pure: the same [`LayoutCx`] inputs give the same primitives.
pub trait StructureLayout: Send + Sync + std::fmt::Debug {
    /// The palette roles the layout writes (`"wall"`, `"roof"`, ...): a
    /// set using it must name a material chain for each, so a pack is
    /// refused at build time rather than generating holes.
    fn roles(&self) -> Vec<&str>;

    /// Roles the layout writes if the palette has them (overgrowth such
    /// as `"moss"` and `"vine"`); absent ones are skipped.
    fn optional_roles(&self) -> Vec<&str> {
        vec!["moss", "vine", "rubble"]
    }

    /// Add the structure at `cx`'s start; `false` when the start does not
    /// suit it (no span for a bridge, say): the cell then stays empty.
    fn build(&self, cx: &mut LayoutCx<'_>) -> bool;
}

/// How a footprint's floor height follows the ground under it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FloorRule {
    /// The mean of the ground samples (the usual foundation).
    Mean,
    /// The lowest sample (a structure that buries its foot).
    Low,
    /// The highest sample (a structure cut into a slope).
    High,
    /// A fixed height in world metres (a bridge deck chosen by the
    /// layout from its own probes: the site test is skipped).
    Fixed(f32),
    /// This far below the lowest sample: underground, no relief test.
    Below(f32),
}

/// How the ground around a footprint is changed (`adapt`, per footprint).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Adapt {
    /// The ground is left alone (walls reach into it).
    #[default]
    None,
    /// Inside: the ground is the floor; it blends back over the fade.
    Foundation,
    /// Inside: ground above the floor is cut down to it; lower ground is
    /// left (a bench cut into a hill).
    Cut,
    /// Inside: ground is raised to the floor (a mound over a buried
    /// structure); higher ground is left.
    Bury,
}

/// A rectangle the structure stands on, structure-local.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootprintPlan {
    /// Low corner (x, z).
    pub lo: Vec2,
    /// High corner (x, z).
    pub hi: Vec2,
    /// Its floor.
    pub rule: FloorRule,
    /// What it does to the ground.
    pub adapt: Adapt,
}

/// A part of a structure that weathers as one (a building, a pier): the
/// broken skyline cuts its walls between `h0` and `h1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemberPlan {
    /// Footprint whose floor its heights stand on.
    pub anchor: u16,
    /// Lowest height the skyline may fall to (over the floor).
    pub h0: f32,
    /// Its full height (over the floor).
    pub h1: f32,
    /// Factor on the structure's age (some buildings of a town stand,
    /// some are mounds).
    pub age: f32,
}

/// A place for loot (the loot hook; no engine stage generates loot):
/// structure-local, with the table it would draw from.
#[derive(Debug, Clone, PartialEq)]
pub struct LootHook {
    /// Structure-local position (y over the anchor's floor).
    pub at: Vec3,
    /// Its footprint.
    pub anchor: u16,
    /// The loot table's name.
    pub table: String,
}

/// What a layout produced, structure-local.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// The primitives in the order they are drawn (later ones win).
    pub prims: Vec<Prim>,
    /// The footprints.
    pub footprints: Vec<FootprintPlan>,
    /// The members.
    pub members: Vec<MemberPlan>,
    /// Loot hooks.
    pub loot: Vec<LootHook>,
}

/// A palette role resolved for one set (an index of its roles), or
/// none when the palette lacks an optional role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Role(pub u8);

impl Role {
    /// An optional role the palette does not name: nothing is written.
    pub const NONE: Role = Role(u8::MAX);
}

/// A member index ([`LayoutCx::member`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member(pub u16);

/// A footprint index ([`LayoutCx::footprint`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor(pub u16);

/// What a layout builds with (see the module docs).
pub struct LayoutCx<'a> {
    /// World position (x, z) of the local origin.
    pub start: Vec2,
    /// Ground at the start, world metres.
    pub ground: f32,
    /// Quarter turns of the local frame in the world.
    pub rot: u8,
    /// Farthest a part may reach from the start (`max_extent_m`).
    pub extent: f32,
    /// The set's `loot` table name (empty: none).
    pub loot_table: &'a str,
    rng: u32,
    params: &'a BTreeMap<String, i32>,
    roles: &'a [String],
    probe: &'a Probe<'a>,
    frame: Xf,
    pub(crate) plan: Plan,
}

impl<'a> LayoutCx<'a> {
    /// A context for a start at `start` (ground `ground`) with seed `seed`.
    #[allow(clippy::too_many_arguments)] // the inputs of a pure layout, named
    pub(crate) fn new(
        start: Vec2,
        ground: f32,
        rot: u8,
        extent: f32,
        seed: u32,
        params: &'a BTreeMap<String, i32>,
        roles: &'a [String],
        probe: &'a Probe<'a>,
        loot_table: &'a str,
    ) -> Self {
        Self {
            start,
            ground,
            rot,
            extent,
            loot_table,
            rng: seed,
            params,
            roles,
            probe,
            frame: Xf::ID,
            plan: Plan::default(),
        }
    }

    /// A random number in `[0, 1)` (the layout's own stream).
    pub fn unit(&mut self) -> f32 {
        self.rng = next(self.rng);
        unit(self.rng)
    }

    /// A random number in `[lo, hi)`.
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    /// A random whole number in `lo..=hi`.
    pub fn int(&mut self, lo: i32, hi: i32) -> i32 {
        lo + ((hi - lo + 1) as f32 * self.unit())
            .floor()
            .min((hi - lo) as f32) as i32
    }

    /// `true` with probability `p`.
    pub fn chance(&mut self, p: f32) -> bool {
        self.unit() < p
    }

    /// A fresh 32-bit hash from the stream (a primitive's own seed).
    pub fn hash(&mut self) -> u32 {
        self.rng = next(self.rng);
        self.rng
    }

    /// The set's layout parameter `key` (`[stage.set.params]`), or
    /// `default`.
    pub fn param(&self, key: &str, default: i32) -> i32 {
        self.params.get(key).copied().unwrap_or(default)
    }

    /// A length parameter in centimetres, as metres.
    pub fn param_m(&self, key: &str, default_cm: i32) -> f32 {
        self.param(key, default_cm) as f32 / 100.0
    }

    /// A random length between the parameters `<key>_min_cm` and
    /// `<key>_max_cm`, metres.
    pub fn param_range(&mut self, key: &str, min_cm: i32, max_cm: i32) -> f32 {
        let lo = self.param(&format!("{key}_min_cm"), min_cm) as f32 / 100.0;
        let hi = self.param(&format!("{key}_max_cm"), max_cm) as f32 / 100.0;
        self.range(lo, hi.max(lo))
    }

    /// The palette role `name` (required roles are checked when the
    /// stage is built; an optional one the palette lacks is
    /// [`Role::NONE`]).
    pub fn role(&self, name: &str) -> Role {
        self.roles
            .iter()
            .position(|r| r == name)
            .map_or(Role::NONE, |i| Role(i as u8))
    }

    /// The current frame (local to the structure).
    pub fn frame(&self) -> Xf {
        self.frame
    }

    /// Run `f` with primitives, footprints and probes in the frame `xf`
    /// placed in the current one (a piece's frame).
    pub fn in_frame<R>(&mut self, xf: Xf, f: impl FnOnce(&mut Self) -> R) -> R {
        let saved = self.frame;
        self.frame = xf.then(&saved);
        let r = f(self);
        self.frame = saved;
        r
    }

    /// The world position (x, z) of frame-local point `(x, z)`.
    pub fn world_xz(&self, x: f32, z: f32) -> Vec2 {
        let s = self.frame.apply(Vec3::new(x, 0.0, z));
        let w = Xf::turn(self.rot, s);
        self.start + Vec2::new(w.x, w.z)
    }

    /// The ground at frame-local `(x, z)` (world metres) and whether the
    /// column holds water.
    pub fn ground_at(&self, x: f32, z: f32) -> (f32, bool) {
        let w = self.world_xz(x, z);
        let (g, water) = self.probe.at(w.x, w.y);
        (g, water.is_some())
    }

    /// Add a footprint: the frame-local rectangle `lo..hi` (x, z).
    pub fn footprint(&mut self, lo: Vec2, hi: Vec2, rule: FloorRule, adapt: Adapt) -> Anchor {
        let a = self.frame.apply(Vec3::new(lo.x, 0.0, lo.y));
        let b = self.frame.apply(Vec3::new(hi.x, 0.0, hi.y));
        self.plan.footprints.push(FootprintPlan {
            lo: Vec2::new(a.x.min(b.x), a.z.min(b.z)),
            hi: Vec2::new(a.x.max(b.x), a.z.max(b.z)),
            rule,
            adapt,
        });
        Anchor(self.plan.footprints.len() as u16 - 1)
    }

    /// Add a member standing on `anchor`, its skyline between `h0` and
    /// `h1` over the floor, weathering `age` times the structure's age.
    pub fn member(&mut self, anchor: Anchor, h0: f32, h1: f32, age: f32) -> Member {
        self.plan.members.push(MemberPlan {
            anchor: anchor.0,
            h0,
            h1: h1.max(h0 + 0.01),
            age,
        });
        Member(self.plan.members.len() as u16 - 1)
    }

    /// Add a primitive of `shape` filling the frame-local box `lo..hi`
    /// (heights over the member's floor). Nothing for [`Role::NONE`]
    /// (unless it carves).
    pub fn add(
        &mut self,
        shape: Shape,
        lo: Vec3,
        hi: Vec3,
        role: Role,
        class: Class,
        member: Member,
    ) {
        if role == Role::NONE && class != Class::Carve {
            return;
        }
        let anchor = self.plan.members[member.0 as usize].anchor;
        self.plan.prims.push(Prim {
            shape,
            lo: lo.min(hi),
            hi: lo.max(hi),
            xf: self.frame,
            role: role.0,
            class,
            member: member.0,
            anchor,
            breach: false,
        });
    }

    /// [`LayoutCx::add`] of a box.
    pub fn block(&mut self, lo: Vec3, hi: Vec3, role: Role, class: Class, member: Member) {
        self.add(Shape::Box, lo, hi, role, class, member);
    }

    /// Mark the primitives added since `from` as buried: they leave a
    /// natural cave's air alone, so caves break through them.
    pub fn breach_from(&mut self, from: usize) {
        for p in &mut self.plan.prims[from..] {
            p.breach = true;
        }
    }

    /// The number of primitives so far (for [`LayoutCx::breach_from`]).
    pub fn prim_count(&self) -> usize {
        self.plan.prims.len()
    }

    /// Record a loot hook at frame-local `at` on `anchor`, drawing from
    /// the set's loot table (nothing when the set names none).
    pub fn loot(&mut self, at: Vec3, anchor: Anchor) {
        if self.loot_table.is_empty() {
            return;
        }
        let at = self.frame.apply(at);
        self.plan.loot.push(LootHook {
            at,
            anchor: anchor.0,
            table: self.loot_table.to_owned(),
        });
    }
}
