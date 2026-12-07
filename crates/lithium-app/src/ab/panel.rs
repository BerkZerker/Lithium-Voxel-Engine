//! The A/B panel's state in the reference client: the registry, the
//! values shown this frame, the change the panel asked for, the F4 flip,
//! the frozen camera, "copy as look.toml" and "save to pack".
//! `overlay/ab.rs` draws it.

use std::path::PathBuf;

use lithium_render::Camera;

use super::looks::{capture_render_look, copy_dir, write_copy};
use super::meter::Meter;
use super::{AbKind, AbRegistry, AbTarget, AbValue};
use crate::profile::FrameHistory;
use crate::scene::Scene;
use crate::settings::LiveSettings;

/// The A/B panel (F3) and its flip key (F4).
pub(crate) struct AbPanel {
    /// The fields.
    pub registry: AbRegistry,
    /// Their measured costs.
    pub meter: Meter,
    /// The window is shown.
    pub visible: bool,
    /// Where "copy as look.toml" writes (`looks/` beside the pack).
    pub copy_dir: PathBuf,
    /// Each field's value this frame (`None`: not read yet).
    pub values: Vec<Option<AbValue>>,
    /// Per field, bit `i` set: option `i` (a toggle: 0 off, 1 on) is
    /// refused now.
    pub refused: Vec<u64>,
    /// The change the window asked for this frame.
    pub request: Option<(usize, AbValue)>,
    /// The last change: field and the value it replaced (F4 goes back).
    pub last: Option<(usize, AbValue)>,
    /// The camera held while frozen.
    pub frozen: Option<Camera>,
    /// "freeze camera" was clicked (the app owns the camera).
    pub freeze_requested: bool,
    /// "copy as look.toml" was clicked.
    pub copy_requested: bool,
    /// "save to pack" was clicked.
    pub save_requested: bool,
    /// The last status line.
    pub status: String,
    /// A slider being dragged: field and value (committed on release).
    pub drag: Option<(usize, f32)>,
    /// Text buffer the window formats into (no per-frame allocation).
    pub scratch: String,
}

impl AbPanel {
    /// The built-in fields for `scene`, shown when `visible`.
    pub(crate) fn new(scene: &Scene, visible: bool) -> Self {
        let registry = super::builtin::builtin();
        let n = registry.fields().len();
        let mut meter = Meter::default();
        meter.ensure(n);
        Self {
            registry,
            meter,
            visible,
            copy_dir: copy_dir(&scene.pack),
            values: vec![None; n],
            refused: vec![0; n],
            request: None,
            last: None,
            frozen: None,
            freeze_requested: false,
            copy_requested: false,
            save_requested: false,
            status: String::new(),
            drag: None,
            scratch: String::with_capacity(256),
        }
    }

    /// Read every field's value and refused options for the window.
    pub(crate) fn refresh(&mut self, scene: &mut Scene, machine: &mut LiveSettings) {
        let n = self.registry.fields().len();
        self.values.resize(n, None);
        self.refused.resize(n, 0);
        self.meter.ensure(n);
        let (registry, values, refused) = (&self.registry, &mut self.values, &mut self.refused);
        scope(scene, machine, |t| {
            for (i, f) in registry.fields().iter().enumerate() {
                values[i] = Some(f.get(t));
                refused[i] = match (&f.kind, f.accepts) {
                    (_, None) => 0,
                    (AbKind::Toggle, Some(_)) => refusals(f, t, 2, |i| AbValue::Bool(i == 1)),
                    (AbKind::Choice(o), Some(_)) => refusals(f, t, o.len(), AbValue::Index),
                    (AbKind::Range { .. }, Some(_)) => 0,
                };
            }
        });
    }

    /// Apply the window's request, if any.
    pub(crate) fn apply_request(
        &mut self,
        scene: &mut Scene,
        machine: &mut LiveSettings,
        history: &FrameHistory,
    ) {
        if let Some((i, v)) = self.request.take() {
            self.set(scene, machine, history, i, v);
        }
    }

    /// F4: put the last changed field back to the value it had; again
    /// flips forward.
    pub(crate) fn flip(
        &mut self,
        scene: &mut Scene,
        machine: &mut LiveSettings,
        history: &FrameHistory,
    ) {
        match self.last {
            Some((i, v)) => self.set(scene, machine, history, i, v),
            None => self.status = "A/B: change a setting in the panel first (F3)".into(),
        }
    }

    fn set(
        &mut self,
        scene: &mut Scene,
        machine: &mut LiveSettings,
        history: &FrameHistory,
        i: usize,
        v: AbValue,
    ) {
        let Some(field) = self.registry.fields().get(i) else {
            return;
        };
        let (old, status) = scope(scene, machine, |t| {
            let old = field.get(t);
            if old == v || !field.accepts(t, v) {
                return (None, field.set(t, v));
            }
            (Some(old), field.set(t, v))
        });
        if let Some(old) = old {
            self.meter.changed(i, Some(old), v, history);
            self.last = Some((i, old));
        }
        if !status.is_empty() {
            log::info!("A/B: {status}");
            self.status = status;
        }
    }

    /// Hold the camera (and its view) still, or let it go.
    pub(crate) fn toggle_freeze(&mut self, camera: &Camera) {
        self.frozen = match self.frozen {
            Some(_) => None,
            None => Some(*camera),
        };
        self.status = if self.frozen.is_some() {
            "camera frozen".into()
        } else {
            "camera free".into()
        };
    }

    /// Write the image's look to `ab-look-N.toml` beside the pack, with
    /// the panel's other values as comments.
    pub(crate) fn copy_look(&mut self, scene: &mut Scene, machine: &mut LiveSettings) {
        let look = capture_render_look(&scene.settings, &scene.camera);
        let mut comment = String::from(
            "Written by the A/B panel (F3, \"copy as look.toml\"); use it with --look.\n\
             The panel's other values when it was written (not look fields):\n",
        );
        self.refresh(scene, machine);
        for (f, v) in self.registry.fields().iter().zip(&self.values) {
            let Some(v) = *v else { continue };
            comment.push_str(&f.name);
            comment.push_str(": ");
            f.format(v, &mut comment);
            if !f.flag.is_empty() {
                comment.push_str(" (");
                comment.push_str(f.flag);
                comment.push(')');
            }
            comment.push('\n');
        }
        self.status = match write_copy(&self.copy_dir, &look, &comment) {
            Ok(path) => {
                log::info!("A/B: wrote the look to {}", path.display());
                format!("wrote {}", path.display())
            }
            Err(e) => {
                log::error!("A/B: {e:#}");
                format!("copy failed: {e:#}")
            }
        };
    }
}

impl AbPanel {
    /// Write the values of the fields with a [`super::PackKey`] into the
    /// pack's own files (its game defaults), editing only those keys.
    pub(crate) fn save_to_pack(&mut self, scene: &mut Scene, machine: &mut LiveSettings) {
        let Some(dir) = scene.pack.dir().map(std::path::Path::to_path_buf) else {
            self.status = "save to pack: the built-in pack has no files (--content DIR)".into();
            return;
        };
        self.refresh(scene, machine);
        let values: Vec<_> = self
            .registry
            .fields()
            .iter()
            .zip(&self.values)
            .filter_map(|(f, v)| Some((f.pack?, super::pack_save::PackValue::of(&f.kind, (*v)?))))
            .collect();
        self.status = match super::pack_save::save(&dir, &values) {
            Ok(files) if files.is_empty() => {
                format!("{} pack values already in {}", values.len(), dir.display())
            }
            Ok(files) => {
                let names: Vec<_> = files.iter().map(|p| p.display().to_string()).collect();
                log::info!(
                    "A/B: saved {} pack values to {}",
                    values.len(),
                    names.join(", ")
                );
                format!("saved to {}", names.join(", "))
            }
            Err(e) => {
                log::error!("A/B: save to pack: {e:#}");
                format!("save to pack failed: {e:#}")
            }
        };
    }
}

/// Bit mask of the first `n` (at most 64) values `f` refuses.
fn refusals(
    f: &super::AbField,
    t: &AbTarget<'_>,
    n: usize,
    value: impl Fn(usize) -> AbValue,
) -> u64 {
    (0..n.min(64))
        .filter(|&i| !f.accepts(t, value(i)))
        .fold(0, |m, i| m | 1 << i)
}

/// Run `f` on the target `scene` and `machine` make.
fn scope<R>(
    scene: &mut Scene,
    machine: &mut LiveSettings,
    f: impl FnOnce(&mut AbTarget<'_>) -> R,
) -> R {
    f(&mut AbTarget {
        render: &mut scene.settings,
        world: &mut scene.world,
        camera: &mut scene.camera,
        machine,
        water: &mut scene.water_live,
        simulation: scene
            .session
            .ticks
            .as_deref_mut()
            .and_then(|t| (t as &mut dyn std::any::Any).downcast_mut()),
        glider: &mut scene.glider_live,
    })
}
