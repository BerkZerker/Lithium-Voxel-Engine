//! One command's fields (the recording's command entries, `super`).
//!
//! Kinds: 0 Edit (fixed edit, then u8 write: 0 fill, 1 replace, 2
//! connected fill with 3 x i32 start voxel), 1 Cut (fixed edit, u64
//! serial, 3 x i32 velocity, 3 x i32 angular velocity), 2 Spawn (u64
//! serial, shape: u8 0 ball i32 radius u8 material / 1 voxels as an
//! object record, then a fixed state), 3 Stamp (u64 serial, pose), 4
//! Despawn (u64 serial), 5 Restore ([`super::restore`]), 6 Destroy (3 x
//! i32 origin voxel, u32 force Q10, 3 x i32 direction, u16 bias, u16
//! throw, 6 x u16 tool class strengths, u8 power (0: a force tool) and
//! u16 fade steps (0: the default), u32 seed, u8 flags (bit 0: a first
//! debris serial follows, bit 1: broken voxels become chunks, not
//! particles) and u64 first debris serial), 8 Gust (u8 kind with 3 x i32 direction for kind 3,
//! centre as 3 x i64 (1/4096 m), 5 x u32), 9 Custom (u16 handler id, u32
//! length, payload bytes; ids map to names through the header's table),
//! 10 SetTime (u32 day phase), 11 SetDayLength (u32 seconds), 12 Deposit
//! (u32 count, per voxel 3 x i32 voxel and u8 material), 13 Settle (u32
//! count, per seed 3 x i32 voxel), 15 Place (u16 pattern, 3 x i64
//! anchor, u16 yaw, 3 x i32 extent, 4 x u8 materials, u32 seed, u8
//! overlap mode, u64 record serial), 16 RemovePiece (3 x i32 voxel), 17
//! CheckLoad and 25 CheckFoliage (3 x i32 lowest and 3 x i32 highest
//! storage brick), 26 Shed (u64 serial), 27 SetWeather (u8 kind: 0 storm, 1 clear; u32
//! seconds, u32 ramp seconds), 28 SetSea (its settings by name, as a
//! save's sea section). Kinds 7, 14 and 18 to 24 are retired command
//! tags and are never reused.
//!
//! A fixed edit is u8 shape (0 sphere, 1 box, 2 cylinder), its fields in
//! declaration order (positions 3 x i64, axis 3 x i32, lengths i32),
//! then u8 material; a pose is 3 x i64 then 4 x i32; a fixed state is a
//! pose, 3 x i32 velocity, 3 x i32 angular velocity, 3 x i32 voxel
//! origin; an object record is a save's object voxels (the chunk record,
//! further chunks, structure pages).

use std::io::{Read, Write};

use glam::{I64Vec3, IVec3};

use super::super::{
    ClientId, Command, CommandKind, CutCommand, FixedEdit, FixedPose, FixedShape, FixedState,
    SpawnCommand, SpawnShape,
};
use super::restore::{read_overlap, read_restore, write_restore};
use super::{MAX_PAYLOAD, count};
use crate::destruct::{BrokenAs, DestroyCommand, ToolClass, ToolParams};
use crate::edit::EditWrite;
use crate::packed::PackedChunk;
use crate::save::{Reader, SaveError, Writer, read_object_voxels, write_object_voxels};

/// Write one command (origin, seq, kind and fields).
pub(crate) fn write_command<W: Write>(w: &mut Writer<W>, c: &Command) -> std::io::Result<()> {
    w.u16(c.origin.0)?;
    w.u32(c.seq)?;
    match &c.kind {
        CommandKind::Edit(e) => {
            w.u8(0)?;
            write_edit(w, e)?;
            match e.write {
                EditWrite::Fill => w.u8(0),
                EditWrite::Replace => w.u8(1),
                EditWrite::FillConnected { start } => {
                    w.u8(2)?;
                    ivec(w, start)
                }
            }
        }
        CommandKind::Cut(c) => {
            w.u8(1)?;
            write_edit(w, &c.region)?;
            w.u64(c.serial)?;
            ivec(w, c.velocity)?;
            ivec(w, c.angular_velocity)
        }
        CommandKind::Spawn(s) => {
            w.u8(2)?;
            w.u64(s.serial)?;
            match &s.shape {
                SpawnShape::Ball { radius, material } => {
                    w.u8(0)?;
                    w.i32(*radius)?;
                    w.u8(*material)?;
                }
                SpawnShape::Voxels(p) => {
                    w.u8(1)?;
                    write_object(w, p)?;
                }
            }
            write_state(w, &s.state)
        }
        CommandKind::Stamp { serial, pose } => {
            w.u8(3)?;
            w.u64(*serial)?;
            write_pose(w, pose)
        }
        CommandKind::Despawn { serial } => {
            w.u8(4)?;
            w.u64(*serial)
        }
        CommandKind::Restore(r) => {
            w.u8(5)?;
            write_restore(w, r)
        }
        CommandKind::Destroy(d) => {
            w.u8(6)?;
            ivec(w, d.origin)?;
            w.u32(d.force)?;
            ivec(w, d.dir)?;
            w.u16(d.tool.bias)?;
            w.u16(d.tool.throw)?;
            for s in d.tool.strength {
                w.u16(s)?;
            }
            w.u8(d.tool.power)?;
            w.u16(d.tool.fade)?;
            w.u32(d.seed)?;
            let chunks = d.tool.broken == BrokenAs::Chunks;
            w.u8(d.serial.is_some() as u8 | (chunks as u8) << 1)?;
            w.u64(d.serial.unwrap_or(0))
        }
        CommandKind::Gust(g) => {
            w.u8(8)?;
            match g.kind {
                crate::command::GustKind::Blast => w.u8(0)?,
                crate::command::GustKind::Vortex => w.u8(1)?,
                crate::command::GustKind::Updraft => w.u8(2)?,
                crate::command::GustKind::Directional(d) => {
                    w.u8(3)?;
                    ivec(w, d)?;
                }
            }
            i64vec(w, g.centre)?;
            w.u32(g.radius)?;
            w.u32(g.strength)?;
            w.u32(g.attack)?;
            w.u32(g.hold)?;
            w.u32(g.release)
        }
        CommandKind::Custom(c) => {
            w.u8(9)?;
            w.u16(c.kind)?;
            w.u32(c.payload.len() as u32)?;
            w.bytes(&c.payload)
        }
        CommandKind::SetTime { hour } => {
            w.u8(10)?;
            w.u32(hour.0)
        }
        CommandKind::SetDayLength { seconds } => {
            w.u8(11)?;
            w.u32(*seconds)
        }
        CommandKind::Deposit(d) => {
            w.u8(12)?;
            w.u32(d.voxels.len() as u32)?;
            for (v, m) in &d.voxels {
                ivec(w, *v)?;
                w.u8(*m)?;
            }
            Ok(())
        }
        CommandKind::Settle(s) => {
            w.u8(13)?;
            w.u32(s.seeds.len() as u32)?;
            for v in &s.seeds {
                ivec(w, *v)?;
            }
            Ok(())
        }
        CommandKind::Place(p) => {
            w.u8(15)?;
            w.u16(p.pattern)?;
            i64vec(w, p.anchor)?;
            w.u16(p.yaw)?;
            for e in p.extent {
                w.i32(e)?;
            }
            w.bytes(&p.materials)?;
            w.u32(p.seed)?;
            w.u8(p.overlap.to_u8())?;
            w.u64(p.serial)
        }
        CommandKind::RemovePiece(r) => {
            w.u8(16)?;
            ivec(w, r.voxel)
        }
        CommandKind::CheckLoad(c) => {
            w.u8(17)?;
            ivec(w, c.min)?;
            ivec(w, c.max)
        }
        CommandKind::CheckFoliage(c) => {
            w.u8(25)?;
            crate::save::foliage::write_check(w, c)
        }
        CommandKind::Shed { serial } => {
            w.u8(26)?;
            w.u64(*serial)
        }
        CommandKind::SetWeather(c) => {
            w.u8(27)?;
            w.u8(match c.kind {
                crate::wind::WeatherKind::Storm => 0,
                crate::wind::WeatherKind::Clear => 1,
            })?;
            w.u32(c.seconds)?;
            w.u32(c.ramp_s)
        }
        CommandKind::SetSea(s) => {
            w.u8(28)?;
            crate::save::write_sea(w, s)
        }
    }
}

/// Write a [`crate::clock::DayCycle`] (recordings and saves).
pub(crate) fn write_day<W: Write>(
    w: &mut Writer<W>,
    d: &crate::clock::DayCycle,
) -> std::io::Result<()> {
    w.u64(d.anchor_step)?;
    w.u32(d.anchor.0)?;
    w.u64(d.day_steps)
}

/// Read [`write_day`]'s fields.
pub(crate) fn read_day<R: Read>(r: &mut Reader<R>) -> std::io::Result<crate::clock::DayCycle> {
    Ok(crate::clock::DayCycle {
        anchor_step: r.u64()?,
        anchor: crate::clock::DayPhase(r.u32()?),
        day_steps: r.u64()?,
    })
}

/// Read one command written by [`write_command`].
pub(crate) fn read_command<R: Read>(r: &mut Reader<R>) -> Result<Command, SaveError> {
    let origin = ClientId(r.u16()?);
    let seq = r.u32()?;
    let kind = match r.u8()? {
        0 => {
            let edit = read_edit(r)?;
            let write = match r.u8()? {
                0 => EditWrite::Fill,
                1 => EditWrite::Replace,
                2 => EditWrite::FillConnected {
                    start: read_ivec(r)?,
                },
                t => return Err(SaveError::Corrupt(format!("edit write {t}"))),
            };
            CommandKind::Edit(FixedEdit { write, ..edit })
        }
        1 => CommandKind::Cut(CutCommand {
            region: read_edit(r)?,
            serial: r.u64()?,
            velocity: read_ivec(r)?,
            angular_velocity: read_ivec(r)?,
        }),
        2 => {
            let serial = r.u64()?;
            let shape = match r.u8()? {
                0 => SpawnShape::Ball {
                    radius: r.i32()?,
                    material: r.u8()?,
                },
                1 => SpawnShape::Voxels(Box::new(read_object(r, "spawned object")?)),
                t => return Err(SaveError::Corrupt(format!("spawn shape {t}"))),
            };
            let state = read_state(r)?;
            CommandKind::Spawn(SpawnCommand {
                serial,
                shape,
                state,
            })
        }
        3 => CommandKind::Stamp {
            serial: r.u64()?,
            pose: read_pose(r)?,
        },
        4 => CommandKind::Despawn { serial: r.u64()? },
        5 => CommandKind::Restore(Box::new(read_restore(r)?)),
        6 => {
            let origin = read_ivec(r)?;
            let force = r.u32()?;
            let dir = read_ivec(r)?;
            let bias = r.u16()?;
            let throw = r.u16()?;
            let mut strength = [0u16; ToolClass::COUNT];
            for s in &mut strength {
                *s = r.u16()?;
            }
            let power = r.u8()?;
            let fade = r.u16()?;
            let seed = r.u32()?;
            let flags = r.u8()?;
            if flags > 3 {
                return Err(SaveError::Corrupt(format!("destroy flags {flags}")));
            }
            let serial = r.u64()?;
            let d = DestroyCommand {
                origin,
                force,
                dir,
                tool: ToolParams {
                    bias,
                    throw,
                    strength,
                    broken: if flags & 2 != 0 {
                        BrokenAs::Chunks
                    } else {
                        BrokenAs::Particles
                    },
                    power,
                    fade,
                },
                seed,
                serial: (flags & 1 != 0).then_some(serial),
            };
            if !d.is_valid() {
                return Err(SaveError::Corrupt("destroy command fields".into()));
            }
            CommandKind::Destroy(d)
        }
        8 => {
            let kind = match r.u8()? {
                0 => crate::command::GustKind::Blast,
                1 => crate::command::GustKind::Vortex,
                2 => crate::command::GustKind::Updraft,
                3 => crate::command::GustKind::Directional(read_ivec(r)?),
                t => return Err(SaveError::Corrupt(format!("gust kind {t}"))),
            };
            let g = crate::command::GustCommand {
                kind,
                centre: read_i64vec(r)?,
                radius: r.u32()?,
                strength: r.u32()?,
                attack: r.u32()?,
                hold: r.u32()?,
                release: r.u32()?,
            };
            if !g.is_valid() {
                return Err(SaveError::Corrupt("gust command fields".into()));
            }
            CommandKind::Gust(g)
        }
        9 => {
            let kind = r.u16()?;
            let n = r.u32()?;
            if n > MAX_PAYLOAD {
                return Err(SaveError::Corrupt(format!("custom payload of {n} bytes")));
            }
            let mut payload = vec![0; n as usize];
            r.0.read_exact(&mut payload)?;
            CommandKind::Custom(crate::command::CustomCommand { kind, payload })
        }
        10 => CommandKind::SetTime {
            hour: crate::clock::DayPhase(r.u32()?),
        },
        11 => CommandKind::SetDayLength { seconds: r.u32()? },
        12 => {
            let n = count(r)?;
            if n as usize > crate::command::MAX_DEPOSIT_VOXELS {
                return Err(SaveError::Corrupt(format!("deposit of {n} voxels")));
            }
            let mut voxels = Vec::with_capacity(n as usize);
            for _ in 0..n {
                voxels.push((read_ivec(r)?, r.u8()?));
            }
            let d = crate::command::DepositCommand { voxels };
            if !d.is_valid() {
                return Err(SaveError::Corrupt("deposit command fields".into()));
            }
            CommandKind::Deposit(d)
        }
        13 => {
            let n = count(r)?;
            if n as usize > crate::destruct::MAX_SETTLE_SEEDS {
                return Err(SaveError::Corrupt(format!("settle of {n} seeds")));
            }
            let mut seeds = Vec::with_capacity(n as usize);
            for _ in 0..n {
                seeds.push(read_ivec(r)?);
            }
            let s = crate::destruct::SettleCommand { seeds };
            if !s.is_valid() {
                return Err(SaveError::Corrupt("settle command fields".into()));
            }
            CommandKind::Settle(s)
        }
        15 => {
            let pattern = r.u16()?;
            let anchor = read_i64vec(r)?;
            let yaw = r.u16()?;
            let extent = [r.i32()?, r.i32()?, r.i32()?];
            let materials = r.array::<4>()?;
            let seed = r.u32()?;
            let overlap = read_overlap(r)?;
            CommandKind::Place(crate::place::PlaceCommand {
                pattern,
                anchor,
                yaw,
                extent,
                materials,
                seed,
                overlap,
                serial: r.u64()?,
            })
        }
        16 => CommandKind::RemovePiece(crate::place::RemovePiece {
            voxel: read_ivec(r)?,
        }),
        17 => {
            let c = crate::destruct::LoadCheck {
                min: read_ivec(r)?,
                max: read_ivec(r)?,
            };
            if !c.is_valid() {
                return Err(SaveError::Corrupt("load check fields".into()));
            }
            CommandKind::CheckLoad(c)
        }
        25 => CommandKind::CheckFoliage(crate::save::foliage::read_check(r)?),
        26 => CommandKind::Shed { serial: r.u64()? },
        27 => {
            let kind = match r.u8()? {
                0 => crate::wind::WeatherKind::Storm,
                1 => crate::wind::WeatherKind::Clear,
                k => return Err(SaveError::Corrupt(format!("weather kind {k}"))),
            };
            let c = crate::wind::WeatherCommand {
                kind,
                seconds: r.u32()?,
                ramp_s: r.u32()?,
            };
            if !c.is_valid() {
                return Err(SaveError::Corrupt("weather fields".into()));
            }
            CommandKind::SetWeather(c)
        }
        28 => CommandKind::SetSea(crate::save::read_sea(r)?),
        t => return Err(SaveError::Corrupt(format!("command kind {t}"))),
    };
    Ok(Command { origin, seq, kind })
}

pub(super) fn ivec<W: Write>(w: &mut Writer<W>, v: IVec3) -> std::io::Result<()> {
    for c in v.to_array() {
        w.i32(c)?;
    }
    Ok(())
}

pub(super) fn read_ivec<R: Read>(r: &mut Reader<R>) -> std::io::Result<IVec3> {
    Ok(IVec3::new(r.i32()?, r.i32()?, r.i32()?))
}

pub(super) fn i64vec<W: Write>(w: &mut Writer<W>, v: I64Vec3) -> std::io::Result<()> {
    for c in v.to_array() {
        w.i64(c)?;
    }
    Ok(())
}

pub(super) fn read_i64vec<R: Read>(r: &mut Reader<R>) -> std::io::Result<I64Vec3> {
    Ok(I64Vec3::new(r.i64()?, r.i64()?, r.i64()?))
}

pub(super) fn write_edit<W: Write>(w: &mut Writer<W>, e: &FixedEdit) -> std::io::Result<()> {
    match e.shape {
        FixedShape::Sphere { center, radius } => {
            w.u8(0)?;
            i64vec(w, center)?;
            w.i32(radius)?;
        }
        FixedShape::Box { min, max } => {
            w.u8(1)?;
            i64vec(w, min)?;
            i64vec(w, max)?;
        }
        FixedShape::Cylinder {
            center,
            axis,
            radius,
            half_height,
        } => {
            w.u8(2)?;
            i64vec(w, center)?;
            ivec(w, axis)?;
            w.i32(radius)?;
            w.i32(half_height)?;
        }
    }
    w.u8(e.material)
}

pub(super) fn read_edit<R: Read>(r: &mut Reader<R>) -> Result<FixedEdit, SaveError> {
    let shape = match r.u8()? {
        0 => FixedShape::Sphere {
            center: read_i64vec(r)?,
            radius: r.i32()?,
        },
        1 => FixedShape::Box {
            min: read_i64vec(r)?,
            max: read_i64vec(r)?,
        },
        2 => FixedShape::Cylinder {
            center: read_i64vec(r)?,
            axis: read_ivec(r)?,
            radius: r.i32()?,
            half_height: r.i32()?,
        },
        t => return Err(SaveError::Corrupt(format!("edit shape {t}"))),
    };
    Ok(FixedEdit {
        shape,
        material: r.u8()?,
        write: EditWrite::Fill,
    })
}

pub(super) fn write_pose<W: Write>(w: &mut Writer<W>, p: &FixedPose) -> std::io::Result<()> {
    for c in p.position.to_array() {
        w.i64(c)?;
    }
    for c in p.rotation {
        w.i32(c)?;
    }
    Ok(())
}

pub(super) fn read_pose<R: Read>(r: &mut Reader<R>) -> std::io::Result<FixedPose> {
    Ok(FixedPose {
        position: I64Vec3::new(r.i64()?, r.i64()?, r.i64()?),
        rotation: [r.i32()?, r.i32()?, r.i32()?, r.i32()?],
    })
}

pub(super) fn write_state<W: Write>(w: &mut Writer<W>, s: &FixedState) -> std::io::Result<()> {
    write_pose(w, &s.pose)?;
    ivec(w, s.velocity)?;
    ivec(w, s.angular_velocity)?;
    ivec(w, s.voxel_origin)
}

pub(super) fn read_state<R: Read>(r: &mut Reader<R>) -> std::io::Result<FixedState> {
    Ok(FixedState {
        pose: read_pose(r)?,
        velocity: read_ivec(r)?,
        angular_velocity: read_ivec(r)?,
        voxel_origin: read_ivec(r)?,
    })
}

/// An object's voxels: the chunk record, its further chunks, then its
/// structure pages (a save's object record).
pub(super) fn write_object<W: Write>(w: &mut Writer<W>, p: &PackedChunk) -> std::io::Result<()> {
    write_object_voxels(w, p)
}

/// [`write_object`]'s record.
pub(super) fn read_object<R: Read>(
    r: &mut Reader<R>,
    what: &str,
) -> Result<PackedChunk, SaveError> {
    read_object_voxels(r, what)
}
