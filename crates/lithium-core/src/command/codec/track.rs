//! The load track's bytes ([`crate::residency`]): the changes grouped by
//! step, each step's loaded and unloaded chunks either as a list or as a
//! bitmap over their bounding box, whichever is smaller. The first step
//! loads the whole window at once, which a bitmap holds in a bit a chunk
//! where a list takes 12 bytes; later steps bring a few chunks each.
//!
//! ```text
//! steps        u32 count, per step: u64 step (increasing), then the
//!              loaded set, then the unloaded set
//! windows      u32 count, per move: u64 step (increasing), 3 x i32
//!              level 0's window origin
//! set          u8 form: 0 a list, u32 count, 3 x i32 a chunk;
//!              1 a bitmap, 3 x i32 the box's low corner, 3 x u32 its
//!              size, a bit a chunk (x + y*sx + z*sx*sy, low bit first)
//! ```

use std::io::{Read, Write};

use glam::{IVec3, UVec3};

use crate::residency::{LoadTrack, ResidencyEvent};
use crate::save::{Reader, SaveError, Writer};

use super::{MAX_ENTRIES, count};

/// Write `track`, its changes grouped by step; within a step the order
/// becomes loaded before unloaded, each by (z, y, x), the order
/// [`read_track`] gives back.
pub(super) fn write_track<W: Write>(w: &mut Writer<W>, track: &LoadTrack) -> std::io::Result<()> {
    write_changes(w, &track.changes)?;
    w.u32(track.windows.len() as u32)?;
    for (step, origin) in &track.windows {
        w.u64(*step)?;
        for v in origin.to_array() {
            w.i32(v)?;
        }
    }
    Ok(())
}

fn write_changes<W: Write>(w: &mut Writer<W>, track: &[ResidencyEvent]) -> std::io::Result<()> {
    let groups: Vec<&[ResidencyEvent]> = track.chunk_by(|a, b| a.step == b.step).collect();
    w.u32(groups.len() as u32)?;
    let mut set = Vec::new();
    for g in groups {
        w.u64(g[0].step)?;
        for loaded in [true, false] {
            set.clear();
            set.extend(g.iter().filter(|e| e.loaded == loaded).map(|e| e.coord));
            set.sort_unstable_by_key(|c| (c.z, c.y, c.x));
            write_set(w, &set)?;
        }
    }
    Ok(())
}

fn write_set<W: Write>(w: &mut Writer<W>, set: &[IVec3]) -> std::io::Result<()> {
    let list_bytes = 12 * set.len() as u64;
    let bitmap = bounds(set).filter(|&(_, size)| {
        let bits = size.as_u64vec3().element_product();
        bits <= MAX_ENTRIES as u64 && 24 + bits.div_ceil(8) < list_bytes
    });
    let Some((lo, size)) = bitmap else {
        w.u8(0)?;
        w.u32(set.len() as u32)?;
        for c in set {
            for v in c.to_array() {
                w.i32(v)?;
            }
        }
        return Ok(());
    };
    w.u8(1)?;
    for v in lo.to_array() {
        w.i32(v)?;
    }
    for v in size.to_array() {
        w.u32(v)?;
    }
    let mut bits = vec![0u8; (size.as_u64vec3().element_product() as usize).div_ceil(8)];
    for &c in set {
        let i = index(c - lo, size);
        bits[i / 8] |= 1 << (i % 8);
    }
    w.bytes(&bits)
}

/// The low corner and size of the box around `set`, if it has one.
fn bounds(set: &[IVec3]) -> Option<(IVec3, UVec3)> {
    let first = *set.first()?;
    let (lo, hi) = set
        .iter()
        .fold((first, first), |(lo, hi), &c| (lo.min(c), hi.max(c)));
    let size = (hi.as_i64vec3() - lo.as_i64vec3() + 1).as_u64vec3();
    (size.max_element() <= u32::MAX as u64).then(|| (lo, size.as_uvec3()))
}

fn index(local: IVec3, size: UVec3) -> usize {
    let l = local.as_uvec3();
    (l.x + l.y * size.x) as usize + l.z as usize * (size.x * size.y) as usize
}

/// Read what [`write_track`] wrote, checked: steps increase, a bitmap
/// is at most [`MAX_ENTRIES`] bits and inside the coordinate range.
pub(super) fn read_track<R: Read>(r: &mut Reader<R>) -> Result<LoadTrack, SaveError> {
    let changes = read_changes(r)?;
    let mut windows = Vec::new();
    for i in 0..count(r)? {
        let step = r.u64()?;
        if windows.last().is_some_and(|&(l, _)| step <= l) {
            return Err(SaveError::Corrupt(format!("window move {i} out of order")));
        }
        windows.push((step, IVec3::new(r.i32()?, r.i32()?, r.i32()?)));
    }
    Ok(LoadTrack { changes, windows })
}

fn read_changes<R: Read>(r: &mut Reader<R>) -> Result<Vec<ResidencyEvent>, SaveError> {
    let n = count(r)?;
    let mut out = Vec::new();
    let mut last = None;
    for i in 0..n {
        let step = r.u64()?;
        if last.is_some_and(|l| step <= l) {
            return Err(SaveError::Corrupt(format!(
                "load track step {i} out of order"
            )));
        }
        last = Some(step);
        for loaded in [true, false] {
            read_set(r, |coord| {
                out.push(ResidencyEvent {
                    step,
                    coord,
                    loaded,
                })
            })?;
            if out.len() > MAX_ENTRIES as usize {
                return Err(SaveError::Corrupt("load track too long".into()));
            }
        }
    }
    Ok(out)
}

fn read_set<R: Read>(r: &mut Reader<R>, mut push: impl FnMut(IVec3)) -> Result<(), SaveError> {
    match r.u8()? {
        0 => {
            for _ in 0..count(r)? {
                push(IVec3::new(r.i32()?, r.i32()?, r.i32()?));
            }
        }
        1 => {
            let lo = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
            let size = UVec3::new(r.u32()?, r.u32()?, r.u32()?);
            let bits = size.as_u64vec3().element_product();
            let fits = (lo.as_i64vec3() + size.as_i64vec3() - 1)
                .cmple(glam::I64Vec3::splat(i32::MAX as i64))
                .all();
            if size.min_element() == 0 || bits > MAX_ENTRIES as u64 || !fits {
                return Err(SaveError::Corrupt(format!("load track box {size}")));
            }
            let mut bytes = vec![0u8; (bits as usize).div_ceil(8)];
            r.0.read_exact(&mut bytes)?;
            for (b, &byte) in bytes.iter().enumerate() {
                for bit in 0..8 {
                    if byte & (1 << bit) == 0 {
                        continue;
                    }
                    let i = (b * 8 + bit) as u32;
                    let (x, y, z) = (i % size.x, i / size.x % size.y, i / size.x / size.y);
                    if z >= size.z {
                        return Err(SaveError::Corrupt("load track bitmap padding".into()));
                    }
                    push(lo + UVec3::new(x, y, z).as_ivec3());
                }
            }
        }
        v => return Err(SaveError::Corrupt(format!("load track form {v}"))),
    }
    Ok(())
}
