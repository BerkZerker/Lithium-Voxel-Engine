//! The smoke volume's GPU-visible uniforms: the sky readers' part of the
//! sky frame uniform and the step's parameters.

use bytemuck::{Pod, Zeroable};

use crate::smoke::MAX_LEVELS;

/// One level's window (WGSL twin: `SmokeLevel` in
/// `smoke_frame.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SmokeLevel {
    /// Render-relative position (m) of the window's lowest corner.
    pub corner: [f32; 3],
    /// Cell edge, metres.
    pub cell_m: f32,
    /// Absolute cell of that corner.
    pub origin_cell: [i32; 3],
    /// 1 / `cell_m`.
    pub inv_cell: f32,
}

const _: () = assert!(size_of::<SmokeLevel>() == 32);

/// What the sky's readers need of the smoke (in [`SkyFrameUniform`],
/// with [`SKY_FLAG_SMOKE`]).
///
/// WGSL twin: `SmokeFrame` in `smoke_frame.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SmokeFrame {
    /// The levels' windows.
    pub levels: [SmokeLevel; MAX_LEVELS],
    /// Extinction per metre at density 1.
    pub density: f32,
    /// Density under which a cell is empty.
    pub cutoff: f32,
    /// Single-scattering albedo.
    pub albedo: f32,
    /// Levels drawn.
    pub count: u32,
    /// The smoke shades what lies under it (0: no).
    pub shadow: u32,
    /// The copy of the cells the last step wrote.
    pub copy: u32,
    /// The light field blended between block centres (0: each block's
    /// own).
    pub smooth_light: u32,
    /// Unused.
    pub pad: u32,
}

const _: () = assert!(size_of::<SmokeFrame>() == 96);

/// One step's parameters (WGSL twin: `SmokeStep` in
/// `smoke_step.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub(super) struct SmokeStep {
    pub(super) levels: [SmokeLevel; MAX_LEVELS],
    pub(super) sun: [f32; 3],
    pub(super) dt: f32,
    /// Whole cells level 0's smoke drifts this step (`Smoke::shift`).
    pub(super) shift0: [i32; 3],
    pub(super) rise: f32,
    /// Level 1's.
    pub(super) shift1: [i32; 3],
    pub(super) decay: f32,
    /// `Smoke::nest_offset`.
    pub(super) nest: [i32; 3],
    pub(super) spread: f32,
    pub(super) density: f32,
    pub(super) cutoff: f32,
    pub(super) parity: u32,
    pub(super) entries: u32,
    pub(super) count: u32,
    pub(super) time: f32,
    pub(super) pad: [u32; 2],
}

const _: () = assert!(size_of::<SmokeStep>() == 160);
