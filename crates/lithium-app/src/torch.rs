//! Torches (`docs/systems/lighting.md` "Torches"): the torch item places
//! one at the crosshair (right click) and Q with it held toggles the
//! hand-held light.
//!
//! A placed torch is the box edits of [`lithium_core::torch::torch_boxes`]
//! issued through the edit history as one stroke: one undo step, saved,
//! recorded and replayed like any brush. The held light is presentation:
//! the renderer's transient emitter ([`lithium_render::TorchLights`]),
//! never world state.

use glam::{IVec3, Vec3};
use lithium_core::sweep::Aabb;
use lithium_core::torch::{TorchPart, TorchSettings, torch_boxes};
use lithium_core::{Edit, FixedEdit, World};
use lithium_render::{Camera, HeldLight, TorchLights};

use crate::editing::EditTool;
use crate::scene::Scene;

/// Torch flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Default, clap::Args)]
pub struct TorchArgs {
    /// Offscreen: place a torch at the crosshair once the world has
    /// streamed in (as the torch item's right click does).
    #[arg(long)]
    pub place_torch: bool,
    /// Start with the held torch light on (offscreen: drawn in every
    /// frame; interactive: Q with the torch item held toggles it).
    #[arg(long)]
    pub held_torch: bool,
}

/// Level 0 voxels per metre.
const VPM: f32 = lithium_core::consts::VOXELS_PER_METER as f32;

/// The torch item's state: the pack's settings and whether the held light
/// is on.
#[derive(Debug, Clone, Default)]
pub(crate) struct TorchTool {
    /// `tools.toml` `[torch]`.
    pub settings: TorchSettings,
    /// The held light is on (Q with the torch item).
    pub held: bool,
    /// The held light's material, as the world last named it (frames
    /// drawn while a long step holds the world keep it).
    flame: std::cell::Cell<Option<u8>>,
}

impl TorchTool {
    /// The tool for the pack's settings, the held light as `held`.
    pub(crate) fn new(settings: &TorchSettings, held: bool) -> Self {
        Self {
            settings: settings.clone(),
            held,
            flame: Default::default(),
        }
    }

    /// Q with the torch item held: carry the light lit, or not.
    pub(crate) fn toggle_held(&mut self, status: &mut String) {
        self.held = !self.held;
        *status = format!("held torch {}", if self.held { "on" } else { "off" });
    }

    /// What the renderer draws this frame: the held light (if on) in
    /// front of `camera`, and the flicker.
    pub(crate) fn lights(&self, scene: &Scene, camera: &Camera) -> TorchLights {
        let s = &self.settings;
        if scene.world.is_home() {
            self.flame.set(scene.world.materials.id_of(&s.flame));
        }
        let held = self
            .held
            .then(|| self.flame.get())
            .flatten()
            .map(|material| {
                let [r, u, f] = s.held_offset_m;
                let right = camera.right();
                let forward = camera.forward();
                let up = right.cross(forward).normalize_or(Vec3::Y);
                let offset = right * r + up * u + forward * f;
                HeldLight {
                    position: camera.position + offset.as_dvec3(),
                    size_m: s.held_size_m,
                    material,
                    range_m: s.held_range_m,
                }
            });
        TorchLights {
            held,
            flame_glow: s.flame_glow,
        }
    }
}

/// Why a torch cannot go at a hit, or the box edits that make it.
///
/// `hit` is the solid level 0 voxel the crosshair is on and `normal` its
/// face. The torch is refused when the face is a ceiling, `hit` is not
/// solid (a coarse-level pick can miss at level 0), any voxel of the torch
/// would be written into something solid (a ceiling too near, a corner, an
/// earlier torch) or into liquid, or a player stands in it. Ground cover
/// (`replaceable`) is written over.
pub(crate) fn plan(
    world: &World,
    s: &TorchSettings,
    hit: IVec3,
    normal: IVec3,
    movers: &[Aabb],
) -> Result<Vec<Edit>, String> {
    let mats = &world.materials;
    let (Some(stick), Some(flame), Some(core)) = (
        mats.id_of(&s.stick),
        mats.id_of(&s.flame),
        mats.id_of(&s.flame_core),
    ) else {
        return Err(format!(
            "the content pack has no {:?}, {:?} or {:?}",
            s.stick, s.flame, s.flame_core
        ));
    };
    let boxes = torch_boxes(s, hit, normal).ok_or("not on a ceiling")?;
    let on = world.get_voxel(0, hit);
    if on == 0 || mats.replaceable(on) || mats.flows(on) {
        return Err("no solid surface there".into());
    }
    for b in &boxes {
        for z in b.min.z..b.max.z {
            for y in b.min.y..b.max.y {
                for x in b.min.x..b.max.x {
                    let m = world.get_voxel(0, IVec3::new(x, y, z));
                    if mats.flows(m) {
                        return Err("not in water".into());
                    }
                    if m != 0 && !mats.replaceable(m) {
                        return Err("no room, something solid is in the way".into());
                    }
                }
            }
        }
        if movers.iter().any(|m| overlaps(m, b.min, b.max)) {
            return Err("you are in the way".into());
        }
    }
    Ok(boxes
        .iter()
        .map(|b| Edit::Box {
            min: b.min.as_dvec3() / VPM as f64,
            max: b.max.as_dvec3() / VPM as f64,
            material: match b.part {
                TorchPart::Stick => stick,
                TorchPart::Flame => flame,
                TorchPart::Core => core,
            },
        })
        .collect())
}

/// Whether voxels `min..max` (exclusive) overlap the player's box.
fn overlaps(m: &Aabb, min: IVec3, max: IVec3) -> bool {
    let vpm = VPM as f64;
    let lo = m.anchor.as_dvec3() + m.min.as_dvec3() * vpm;
    let hi = m.anchor.as_dvec3() + m.max.as_dvec3() * vpm;
    max.as_dvec3().cmpgt(lo).all() && min.as_dvec3().cmplt(hi).all()
}

/// Right click with the torch item: place a torch on the surface under
/// the crosshair (standing on a floor, leaning out of a wall; not on a
/// ceiling or an object).
pub(crate) fn place(scene: &mut Scene, edit: &mut EditTool, tool: &TorchTool) {
    let Some(p) = edit.pick else {
        edit.status = "torch: nothing under the crosshair".into();
        return;
    };
    if p.hit.object.is_some() {
        edit.status = "torch: not on an object".into();
        return;
    }
    let normal = p.normal.round().as_ivec3();
    // The solid voxel the crosshair is on (just behind the hit face).
    let hit = ((p.point - (p.normal * (0.5 / VPM)).as_dvec3()) * VPM as f64)
        .floor()
        .as_ivec3();
    let mut movers = Vec::new();
    crate::building::movers(scene, &mut movers);
    let edits = match plan(&scene.world, &tool.settings, hit, normal, &movers) {
        Ok(e) => e,
        Err(why) => {
            edit.status = format!("torch: {why}");
            return;
        }
    };
    if !edits.iter().all(|e| scene.world.edit_region_loaded(e)) {
        edit.status = "torch: the terrain there is not loaded yet".into();
        return;
    }
    // One stroke: the torch undoes as one step.
    edit.history.begin_stroke();
    let mut result = Ok(());
    let mut applied = 0;
    for e in &edits {
        // A torch takes its voxels as a replace so its stick clears grass
        // blades.
        let fixed = FixedEdit::from_edit(e).replacing();
        if let Err(err) = edit.history.apply_fixed(&mut scene.world, &fixed) {
            result = Err(err);
            break;
        }
        applied += 1;
    }
    edit.history.end_stroke();
    if result.is_err() && applied > 0 {
        // Never leave half a torch standing.
        let _ = edit.history.undo(&mut scene.world);
    }
    edit.status = match result {
        Ok(()) => format!(
            "placed a torch at voxel {hit} ({})",
            if normal == IVec3::Y { "floor" } else { "wall" }
        ),
        Err(err) => format!("torch: {err}"),
    };
}

/// `--place-torch`: a torch at the crosshair of the streamed-in scene.
pub(crate) fn place_offscreen(scene: &mut Scene, tool: &TorchTool) {
    let mut edit = EditTool::default();
    edit.pick = crate::brush::pick(&scene.world, &scene.camera);
    place(scene, &mut edit, tool);
    log::info!("{}", edit.status);
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{DVec3, UVec3};
    use lithium_core::save::SaveMeta;
    use lithium_core::testutil::mat::{STONE, TORCH_FLAME, TORCH_FLAME_CORE, TORCH_WOOD, WATER};
    use lithium_core::{EditHistory, LevelConfig, PackedChunk, WorldConfig};

    /// Stone below y = 0, air above, and a stone pillar `x, z` in 8..24
    /// up to y = 48.
    fn world() -> World {
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        stream_in(&mut w);
        pillar(&mut w);
        w
    }

    /// Load every chunk of the window, from the edited store when it
    /// holds one (what the streamer does).
    fn stream_in(w: &mut World) {
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            if w.restore_stored(0, c).is_some() {
                continue;
            }
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
    }

    fn pillar(w: &mut World) {
        for z in 8..24 {
            for y in 0..48 {
                for x in 8..24 {
                    w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
                }
            }
        }
    }

    /// Place a torch as one undo step.
    fn put(w: &mut World, h: &mut EditHistory, edits: &[Edit]) {
        h.begin_stroke();
        for e in edits {
            h.apply_fixed(w, &FixedEdit::from_edit(e).replacing())
                .unwrap();
        }
        h.end_stroke();
    }

    fn torch(w: &World, hit: IVec3, normal: IVec3) -> Result<Vec<Edit>, String> {
        plan(w, &TorchSettings::default(), hit, normal, &[])
    }

    /// Non-air voxels of the test world (stick, head and terrain).
    fn solid_count(w: &World) -> usize {
        let mut n = 0;
        for z in -40..64 {
            for y in -2..64 {
                for x in -40..64 {
                    n += usize::from(w.get_voxel(0, IVec3::new(x, y, z)) != 0);
                }
            }
        }
        n
    }

    /// The glowing voxels in the whole test world.
    fn glowing(w: &World) -> usize {
        let mut n = 0;
        for z in -40..64 {
            for y in -2..64 {
                for x in -40..64 {
                    let m = w.get_voxel(0, IVec3::new(x, y, z));
                    n += usize::from(m == TORCH_FLAME || m == TORCH_FLAME_CORE);
                }
            }
        }
        n
    }

    /// Every face a torch can go on takes one whole: a floor and the
    /// pillar's four walls, a stick and a lit head each; undo takes it
    /// away completely.
    #[test]
    fn every_face_but_a_ceiling_takes_a_torch_and_undo_removes_it() {
        let mut w = world();
        let mut h = EditHistory::default();
        let clean = solid_count(&w);
        let faces = [
            (IVec3::new(-20, -1, -20), IVec3::Y),
            (IVec3::new(8, 24, 16), IVec3::NEG_X),
            (IVec3::new(23, 24, 16), IVec3::X),
            (IVec3::new(16, 24, 8), IVec3::NEG_Z),
            (IVec3::new(16, 24, 23), IVec3::Z),
        ];
        for (hit, normal) in faces {
            let edits = torch(&w, hit, normal).unwrap_or_else(|e| panic!("{normal}: {e}"));
            let before = w.state_hash();
            put(&mut w, &mut h, &edits);
            assert_ne!(w.state_hash(), before, "{normal}");
            let at = |m: u8| {
                let mut found = false;
                for z in hit.z - 12..hit.z + 12 {
                    for y in hit.y - 12..hit.y + 14 {
                        for x in hit.x - 12..hit.x + 12 {
                            found |= w.get_voxel(0, IVec3::new(x, y, z)) == m;
                        }
                    }
                }
                found
            };
            assert!(
                at(TORCH_WOOD) && at(TORCH_FLAME) && at(TORCH_FLAME_CORE),
                "{normal}"
            );
        }
        assert_eq!(glowing(&w), 5 * 27, "a 3x3x3 head each");
        assert!(torch(&w, IVec3::new(-20, 50, -20), IVec3::NEG_Y).is_err());
        assert_eq!(
            torch(&w, IVec3::new(12, 47, 12), IVec3::NEG_Y),
            Err("not on a ceiling".into())
        );
        while h.undo(&mut w).unwrap() {}
        assert_eq!(glowing(&w), 0);
        assert_eq!(solid_count(&w), clean, "undo restores every voxel");
    }

    /// A torch is refused where it would be written into something solid,
    /// into water, or onto a player; ground cover is written over.
    #[test]
    fn a_torch_needs_room() {
        let mut w = world();
        let mut h = EditHistory::default();
        let hit = IVec3::new(-20, -1, -20);
        // On air, or on ground cover.
        assert_eq!(
            torch(&w, IVec3::new(-20, 5, -20), IVec3::Y),
            Err("no solid surface there".into())
        );
        // An earlier torch is solid.
        let edits = torch(&w, hit, IVec3::Y).unwrap();
        put(&mut w, &mut h, &edits);
        assert!(torch(&w, hit, IVec3::Y).unwrap_err().starts_with("no room"));
        // A low ceiling: the pillar's overhang is 6 voxels over the floor.
        for z in -4..4 {
            for x in -4..4 {
                w.set_voxel(0, IVec3::new(40 + x, 6, 40 + z), STONE)
                    .unwrap();
            }
        }
        assert!(
            torch(&w, IVec3::new(40, -1, 40), IVec3::Y)
                .unwrap_err()
                .starts_with("no room")
        );
        // Water.
        w.set_voxel(0, IVec3::new(-40, 3, -40), WATER).unwrap();
        assert_eq!(
            torch(&w, IVec3::new(-40, -1, -40), IVec3::Y),
            Err("not in water".into())
        );
        // A player standing where the stick would go.
        let feet = DVec3::new(-30.0 / 16.0 + 0.1, 0.0, -30.0 / 16.0 + 0.1);
        let player = Aabb::standing_at(feet, 0.6, 1.8);
        assert_eq!(
            plan(
                &w,
                &TorchSettings::default(),
                IVec3::new(-30, -1, -30),
                IVec3::Y,
                &[player]
            ),
            Err("you are in the way".into())
        );
        let far = Aabb::standing_at(DVec3::new(0.0, 0.0, -3.0), 0.6, 1.8);
        assert!(
            plan(
                &w,
                &TorchSettings::default(),
                IVec3::new(-30, -1, -30),
                IVec3::Y,
                &[far]
            )
            .is_ok()
        );
        // A missing material is named.
        let bad = TorchSettings {
            stick: "nope".into(),
            ..TorchSettings::default()
        };
        assert!(
            plan(&w, &bad, hit, IVec3::Y, &[])
                .unwrap_err()
                .contains("nope")
        );
    }

    /// A hundred torches: all lit, the same twice, one undo step each,
    /// and a save carries them.
    #[test]
    fn many_torches_place_replay_and_save() {
        let build = || {
            let mut w = world();
            let mut h = EditHistory::default();
            let mut n = 0;
            for i in 0..10 {
                for j in 0..10 {
                    let hit = IVec3::new(-36 + i * 3, -1, -36 + j * 3);
                    if let Ok(e) = torch(&w, hit, IVec3::Y) {
                        put(&mut w, &mut h, &e);
                        n += 1;
                    }
                }
            }
            (w, h, n)
        };
        let (w, mut h, n) = build();
        let (w2, _, n2) = build();
        assert!(n >= 60, "{n} placed");
        assert_eq!((n, w.state_hash()), (n2, w2.state_hash()), "deterministic");
        assert_eq!(glowing(&w), n * 27);
        // Save and load into a fresh world.
        let dir = std::env::temp_dir().join(format!("lithium-torch-{}", std::process::id()));
        let path = dir.join("w.lith");
        let meta = SaveMeta {
            seed: 1,
            camera_position: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
        };
        w.save(&path, &meta).unwrap();
        let mut loaded =
            lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
                dims: UVec3::splat(4),
                max_trace_distance: f32::INFINITY,
            }]));
        loaded.load_edits(&path).unwrap();
        stream_in(&mut loaded);
        assert_eq!(glowing(&loaded), n * 27);
        assert_eq!(solid_count(&loaded), solid_count(&w));
        std::fs::remove_dir_all(&dir).ok();
        // One undo per torch.
        let mut steps = 0;
        let mut w = w;
        while h.undo(&mut w).unwrap() {
            steps += 1;
        }
        assert_eq!(steps, n);
        assert_eq!(glowing(&w), 0);
    }
}
