//! Falling foliage in a save (format 22, `crate::foliage`): the job
//! serial counter, the queued checks oldest first and the jobs in serial
//! order with the voxels they have left. The same job layout serves the
//! command recordings' restores (`crate::command::codec`).

use std::io::{Read, Write};

use glam::IVec3;

use super::{Reader, SaveError, Writer};
use crate::foliage::{FallJob, FoliageCheck};
use crate::world::World;

/// Most voxels one job may hold on load (a corrupt count cannot reserve
/// gigabytes).
const MAX_JOB_VOXELS: u32 = 1 << 22;
/// Most queued checks or jobs on load.
const MAX_ENTRIES: u32 = 1 << 20;

fn ivec<W: Write>(w: &mut Writer<W>, v: IVec3) -> std::io::Result<()> {
    w.i32(v.x)?;
    w.i32(v.y)?;
    w.i32(v.z)
}

fn read_ivec<R: Read>(r: &mut Reader<R>) -> std::io::Result<IVec3> {
    Ok(IVec3::new(r.i32()?, r.i32()?, r.i32()?))
}

/// A check: 3 x i32 lowest and 3 x i32 highest storage brick.
pub(crate) fn write_check<W: Write>(w: &mut Writer<W>, c: &FoliageCheck) -> std::io::Result<()> {
    ivec(w, c.min)?;
    ivec(w, c.max)
}

/// [`write_check`]'s layout, checked.
pub(crate) fn read_check<R: Read>(r: &mut Reader<R>) -> Result<FoliageCheck, SaveError> {
    let c = FoliageCheck {
        min: read_ivec(r)?,
        max: read_ivec(r)?,
    };
    if !c.is_valid() {
        return Err(SaveError::Corrupt("foliage check fields".into()));
    }
    Ok(c)
}

/// A job: u64 serial, u32 per tick, u32 n + n x 3 x i32 voxels in falling
/// order.
pub(crate) fn write_job<W: Write>(w: &mut Writer<W>, j: &FallJob) -> std::io::Result<()> {
    w.u64(j.serial)?;
    w.u32(j.per_tick)?;
    w.u32(j.voxels.len() as u32)?;
    for &v in &j.voxels {
        ivec(w, v)?;
    }
    Ok(())
}

/// [`write_job`]'s layout, checked.
pub(crate) fn read_job<R: Read>(r: &mut Reader<R>) -> Result<FallJob, SaveError> {
    let serial = r.u64()?;
    let per_tick = r.u32()?;
    let n = r.u32()?;
    if n > MAX_JOB_VOXELS || per_tick == 0 {
        return Err(SaveError::Corrupt(format!(
            "foliage job of {n} voxels, {per_tick} per tick"
        )));
    }
    let mut voxels = Vec::with_capacity(n as usize);
    for _ in 0..n {
        voxels.push(read_ivec(r)?);
    }
    Ok(FallJob {
        serial,
        per_tick,
        voxels,
    })
}

/// u64 next serial, u32 n + n checks, u32 n + n jobs.
pub(crate) fn write_foliage<W: Write>(w: &mut Writer<W>, world: &World) -> std::io::Result<()> {
    let f = &world.foliage;
    w.u64(f.next_serial())?;
    w.u32(f.checks().len() as u32)?;
    for c in f.checks() {
        write_check(w, c)?;
    }
    w.u32(f.jobs().len() as u32)?;
    for j in f.jobs() {
        write_job(w, j)?;
    }
    Ok(())
}

/// What [`write_foliage`] wrote.
pub(super) type SavedFoliage = (u64, Vec<FoliageCheck>, Vec<FallJob>);

/// Read [`write_foliage`]'s layout.
pub(super) fn read_foliage<R: Read>(r: &mut Reader<R>) -> Result<SavedFoliage, SaveError> {
    let next = r.u64()?;
    let n = r.u32()?;
    if n > MAX_ENTRIES {
        return Err(SaveError::Corrupt(format!("{n} foliage checks")));
    }
    let mut checks = Vec::with_capacity(n as usize);
    for _ in 0..n {
        checks.push(read_check(r)?);
    }
    let n = r.u32()?;
    if n > MAX_ENTRIES {
        return Err(SaveError::Corrupt(format!("{n} foliage jobs")));
    }
    let mut jobs: Vec<FallJob> = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let j = read_job(r)?;
        if jobs.last().is_some_and(|p| p.serial >= j.serial) || j.serial >= next {
            return Err(SaveError::Corrupt("foliage job serials".into()));
        }
        jobs.push(j);
    }
    Ok((next, checks, jobs))
}

impl World {
    /// Install a save's falling foliage (the world's was cleared).
    pub(super) fn install_foliage(&mut self, (next, checks, jobs): SavedFoliage) {
        self.foliage.install(next, checks, jobs);
    }
}
