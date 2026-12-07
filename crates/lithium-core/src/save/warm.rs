//! The contact warm starts of a save: last step's impulse per contact
//! (`World::contact_warm`), so a body awake in a lasting contact at a
//! save takes the same next step after the load as in the run that went
//! on. Keys are serials, written in key order.

use std::io::{Read, Write};

use glam::Vec3;

use super::{Reader, SaveError, Writer};
use crate::object::physics::{ContactKey, WarmStart};
use crate::world::World;

/// Most warm starts a save may hold (a corrupt count guard: 4,096
/// objects of up to a few hundred contacts each).
const MAX_SAVED_WARM: usize = 1 << 22;

/// Write the count and every cached contact in key order.
pub(crate) fn write_warm<W: Write>(w: &mut Writer<W>, world: &World) -> std::io::Result<()> {
    let entries = world.contact_warm.entries();
    w.u32(entries.len() as u32)?;
    for c in entries {
        w.u64(c.key.owner)?;
        w.u64(c.key.other)?;
        w.u32(c.key.sample)?;
        for v in c.n.to_array() {
            w.f32(v)?;
        }
        w.f32(c.jn)?;
        for v in c.jt.to_array() {
            w.f32(v)?;
        }
    }
    Ok(())
}

/// Read the warm starts written by [`write_warm`], checking the count,
/// the key order and that every value is finite.
pub(crate) fn read_warm<R: Read>(r: &mut Reader<R>) -> Result<Vec<WarmStart>, SaveError> {
    let count = r.u32()? as usize;
    if count > MAX_SAVED_WARM {
        return Err(SaveError::Corrupt(format!(
            "{count} warm starts (at most {MAX_SAVED_WARM})"
        )));
    }
    let mut out: Vec<WarmStart> = Vec::with_capacity(count);
    for i in 0..count {
        let key = ContactKey {
            owner: r.u64()?,
            other: r.u64()?,
            sample: r.u32()?,
        };
        let n = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let jn = r.f32()?;
        let jt = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        if out.last().is_some_and(|l| key <= l.key) {
            return Err(SaveError::Corrupt(format!(
                "warm start {i}: key out of order"
            )));
        }
        if !(n.is_finite() && jn.is_finite() && jt.is_finite()) {
            return Err(SaveError::Corrupt(format!("warm start {i}: not finite")));
        }
        out.push(WarmStart { key, n, jn, jt });
    }
    Ok(out)
}
