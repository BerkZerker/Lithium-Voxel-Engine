//! Deadwood props: fallen logs lying on the ground, and (the `props`
//! stage's `stump_*` keys) stumps, what is left of a tree that fell or
//! snapped, an upright cylinder of the log material sunk a little into
//! the ground, its top ragged where the trunk broke.

use glam::{IVec3, Vec2};

use super::columns::ColumnGrid;
use super::props::Prop;
use super::raster::Raster;
use crate::hash::value2;

/// How far a stump reaches under the ground under it, metres.
const SUNK: f32 = 0.3;
/// The share of its height a stump's top breaks off by, at most.
const RAGGED: f32 = 0.45;

impl Prop {
    /// Rasterise the stump of `height` and `radius` (metres) standing at
    /// the prop's point, of `wood`.
    pub(super) fn stump(
        &self,
        rs: &mut Raster<'_>,
        cols: &ColumnGrid,
        height: f32,
        radius: f32,
        wood: u8,
    ) {
        let a = self.at;
        let ground = (a.y - 1.0, a.y + 1.0);
        for vz in rs.range(a.z - radius, a.z + radius, 2) {
            for vx in rs.range(a.x - radius, a.x + radius, 0) {
                let p = Vec2::new(rs.centre(vx) - a.x, rs.centre(vz) - a.z);
                if p.length_squared() >= radius * radius {
                    continue;
                }
                // The break: higher on one side, splintered.
                let side = 0.5 + 0.5 * p.x / radius;
                let splinter = value2(self.noise, rs.centre(vx) * 6.0, rs.centre(vz) * 6.0);
                let top = height * (1.0 - RAGGED * (0.6 * side + 0.4 * splinter));
                let col = cols.at(vx - rs.base.x, vz - rs.base.z);
                let h = col.h.clamp(ground.0, ground.1);
                for vy in rs.range(h - SUNK, h + top, 1) {
                    rs.solid(IVec3::new(vx, vy, vz), wood);
                }
            }
        }
    }

    /// Rasterise a log of `half` length and `radius` (metres) along `dir`,
    /// resting on the ground under each column, of `wood`.
    pub(super) fn log(
        &self,
        rs: &mut Raster<'_>,
        cols: &ColumnGrid,
        dir: Vec2,
        half: f32,
        radius: f32,
        wood: u8,
    ) {
        let a = self.at;
        let ext = dir.abs() * half + Vec2::splat(radius);
        for vz in rs.range(a.z - ext.y, a.z + ext.y, 2) {
            for vx in rs.range(a.x - ext.x, a.x + ext.x, 0) {
                let p = Vec2::new(rs.centre(vx) - a.x, rs.centre(vz) - a.z);
                let along = p.dot(dir);
                if along.abs() > half {
                    continue;
                }
                let d = (p - dir * along).length();
                if d >= radius {
                    continue;
                }
                let hh = (radius * radius - d * d).sqrt();
                // Resting on the ground under this column, slightly sunk.
                let col = cols.at(vx - rs.base.x, vz - rs.base.z);
                let cy = (col.h + radius * 0.85).clamp(a.y - 2.0, a.y + 1.6);
                for vy in rs.range(cy - hh, cy + hh, 1) {
                    rs.solid(IVec3::new(vx, vy, vz), wood);
                }
            }
        }
    }
}
