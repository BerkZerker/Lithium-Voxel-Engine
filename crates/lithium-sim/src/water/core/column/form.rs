//! The solver's form built in the step off the frame: the tick decides
//! whether the flat form is built again in full, its body part linked again
//! or kept, and copies what that build asks of the bodies (the owner of
//! each voxel a span may rest on); the step builds it, sizes the arrays,
//! loads the state and kicks the impulses before its first water step. The
//! step starts from the bodies as the tick left them in either case, so the
//! form and the bits are the ones a build at the tick makes.

use glam::IVec3;

use super::Columns;
use super::layout;
use crate::water::core::body::Bodies;
use crate::water::core::fall::impulse::Impulse;

/// The owners of the voxels a build of the form asks, copied at the
/// tick, in key order.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rests {
    at: Vec<((i32, i32, i32), Option<u32>)>,
}

impl Rests {
    fn of(bodies: &Bodies, voxels: impl Iterator<Item = IVec3>) -> Self {
        let mut at: Vec<_> = voxels.map(|v| ((v.z, v.y, v.x), bodies.owner(v))).collect();
        at.sort_unstable_by_key(|e| e.0);
        at.dedup_by_key(|e| e.0);
        Self { at }
    }

    /// The body owning voxel `v` when the tick copied it.
    pub(crate) fn owner(&self, v: IVec3) -> Option<u32> {
        match self.at.binary_search_by_key(&(v.z, v.y, v.x), |e| e.0) {
            Ok(i) => self.at[i].1,
            Err(_) => {
                debug_assert!(
                    false,
                    "the form asked the owner of {v} the tick did not copy"
                );
                None
            }
        }
    }

    /// The bodies the form gives nodes, in id order: those a span rests
    /// on and those a body link reaches (as `layout::bodies` lists them).
    fn ids(&self, linked: impl Iterator<Item = u32>) -> Vec<u32> {
        let mut ids: Vec<u32> = self.at.iter().filter_map(|e| e.1).chain(linked).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// The form's build the tick leaves for the step.
#[derive(Debug, Clone)]
pub(crate) struct FormJob {
    /// Build the form in full (else link its body part again).
    full: bool,
    rests: Rests,
}

/// What the step does before its first water step: the form's build, if
/// any, and the impulses to kick once the state is loaded.
#[derive(Debug, Clone)]
pub(crate) struct Prelude {
    pub(super) form: Option<FormJob>,
    pub(super) impulses: Vec<Impulse>,
}

impl Columns {
    /// At the tick, for a step that runs: decide the form's build and
    /// copy what it asks of `bodies`. Returns the build (`None`: the form
    /// stands) and the body ids the form will hold, in node order.
    pub(super) fn plan_form(&mut self, bodies: &Bodies, kept: bool) -> (Option<FormJob>, Vec<u32>) {
        // A body node whose body merged away or went makes the form
        // stale.
        self.stale |= self.flat.bodies.iter().any(|id| bodies.get(*id).is_none());
        // A body made since may own a voxel a span rests on (a split writes
        // no voxel, so no tile is built again).
        if !self.stale && bodies.next != self.form_next {
            self.stale = self.flat.rests_moved(&|v| bodies.owner(v));
        }
        self.form_next = bodies.next;
        if !self.stale {
            // A form kept across tile builds alike (`rebuild.rs`) is the
            // one a full build makes of the tiles now (tests).
            #[cfg(test)]
            {
                let rest = |v: IVec3| bodies.owner(v);
                layout::check_relink(&self.flat, &self.tiles, &self.blinks, &rest);
                self.kept_forms += 1;
            }
            return (None, self.flat.bodies.clone());
        }
        self.stale = false;
        // Only the body links or the bodies changed: the body part again.
        let full = !(kept && !self.flat.reshaped);
        let rests = if full {
            let mut voxels = std::mem::take(&mut self.form_probes);
            voxels.clear();
            layout::probe_voxels(&self.tiles, &mut voxels);
            let r = Rests::of(bodies, voxels.iter().copied());
            self.form_probes = voxels;
            r
        } else {
            Rests::of(bodies, self.flat.probe_voxels())
        };
        let ids = rests.ids(self.blinks.keys().map(|k| k.0));
        (Some(FormJob { full, rests }), ids)
    }

    /// In the step: the form's build the tick planned, the arrays sized
    /// to it, the state loaded from the tiles and `volumes` (per body
    /// node), the impulses kicked and the bodies' starting fill kept.
    pub(super) fn run_prelude(&mut self, prelude: &Prelude, volumes: &[i64], sps: u32) {
        if let Some(job) = &prelude.form {
            let rest = |v: IVec3| job.rests.owner(v);
            if job.full {
                layout::build(&mut self.flat, &self.tiles, &self.blinks, &rest);
            } else {
                layout::relink(&mut self.flat, &self.blinks, &rest);
                #[cfg(test)]
                {
                    layout::check_relink(&self.flat, &self.tiles, &self.blinks, &rest);
                    self.relinks += 1;
                }
            }
            self.work.size(&self.flat);
        }
        debug_assert_eq!(
            self.flat.bodies.len(),
            volumes.len(),
            "the step's body view lists the form's bodies"
        );
        self.load_with(|j| volumes[j]);
        for i in &prelude.impulses {
            self.kick(i, sps);
        }
        let mut start = std::mem::take(&mut self.work.start);
        start.clear();
        start.extend_from_slice(&self.work.vol[self.flat.spans()..]);
        self.work.start = start;
    }
}
