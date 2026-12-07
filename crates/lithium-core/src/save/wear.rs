//! Wear in a save (format 46, `crate::destruct::WearLayer`): every worn
//! voxel, loaded or parked, in key order. Wear lives seconds, but a
//! joining peer gets the host's world as a save, so leaving it out would
//! desync the two.

use std::io::{Read, Write};

use glam::IVec3;

use super::{Reader, SaveError, Writer};
use crate::destruct::WearEntry;
use crate::world::World;

/// Most worn voxels on load (a corrupt count cannot reserve gigabytes).
const MAX_ENTRIES: u32 = 1 << 22;

/// u32 n + n x (3 x i32 voxel, u8 wear, u64 next fade step, u16 fade
/// steps).
pub(super) fn write_wear<W: Write>(w: &mut Writer<W>, world: &World) -> std::io::Result<()> {
    let n = world.wear.entries().count() + world.wear.parked().count();
    w.u32(n as u32)?;
    let mut put = |e: &WearEntry| -> std::io::Result<()> {
        w.i32(e.voxel.x)?;
        w.i32(e.voxel.y)?;
        w.i32(e.voxel.z)?;
        w.u8(e.wear)?;
        w.u64(e.due)?;
        w.u16(e.fade)
    };
    for e in world.wear.entries() {
        put(&e)?;
    }
    for e in world.wear.parked() {
        put(e)?;
    }
    Ok(())
}

/// [`write_wear`]'s layout, checked.
pub(super) fn read_wear<R: Read>(r: &mut Reader<R>) -> Result<Vec<WearEntry>, SaveError> {
    let n = r.u32()?;
    if n > MAX_ENTRIES {
        return Err(SaveError::Corrupt(format!("{n} worn voxels")));
    }
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let voxel = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let e = WearEntry {
            voxel,
            wear: r.u8()?,
            due: r.u64()?,
            fade: r.u16()?,
        };
        if e.wear == 0 || e.fade == 0 {
            return Err(SaveError::Corrupt(format!("worn voxel {voxel}: {e:?}")));
        }
        out.push(e);
    }
    Ok(out)
}
