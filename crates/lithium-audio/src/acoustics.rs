//! Ray-traced acoustics: the room around the listener and the occlusion
//! of each virtual emitter, from the CPU raycast (`World::trace`)
//! (`docs/systems/audio-math.md` §4-5).
//!
//! **Room.** $N = 64$ listener rays on a golden-angle sphere (rotated by
//! a hashed rotation each update) give the visible volume
//! $V = \frac{4\pi}{3N}\sum t_i^3$, the surface
//! $S = \frac{4\pi}{N}\sum t_i^2 / \max(|\omega_i\cdot n_i|, 0.2)$ with
//! escaping rays as open windows ($R^2\,4\pi/N$, absorption 1), the mean
//! free path $\ell = 4V/S$, the mean absorption $\bar\alpha = A/S$ and
//! Eyring's $T_{60} = 0.0403\,\ell / (-\ln(1-\bar\alpha))$; the critical
//! distance $d_c = \sqrt{R/16\pi}$ with the room constant
//! $R = A/(1-\bar\alpha)$ (Hopkins-Stryker; outdoors $\bar\alpha \to 1$ and
//! the send vanishes) sets each emitter's reverb send, $(d/d_c)$ in
//! amplitude, capped at +6 dB, times the enclosure (the diffuse-field
//! ratio assumes a closed room: in a partly open one only the share of
//! rays that hit keeps energy). Sky openness (cosine-weighted
//! escaping upward rays), enclosure (rays that hit), pre-delay and drip
//! points (downward-facing stone within 12 m) come from the same rays.
//!
//! **Occlusion.** Per emitter, 4 rays to points jittered around its
//! centroid (Steam Audio's volumetric idea): the unblocked fraction $f$;
//! blocked rays pass the first material's transmission over the wall's
//! thickness (a ray cast back from the emitter side bounds it); when all
//! are blocked, up to 6 detour points above and beside the blocking hit
//! are probed and refined, and Maekawa's $10\log_{10}(3+20N)$ with
//! $N = 2\delta/\lambda$ gives the diffraction loss. Direct gain
//! $f + (1-f)\max(\tau, g_{diff})$; low-pass from 20 kHz open to 600 Hz by the
//! high-band transmission (a wall holding back the treble sounds duller).
//!
//! The rays of one update run on the calling thread, in emitter and ray
//! index order (a concurrent worker is).

use glam::Vec3;
use lithium_core::World;

use crate::mixer::OPEN_CUTOFF_HZ;
use crate::table::{DEFAULT_ABSORPTION, DEFAULT_TRANSMISSION, SoundTable};

/// Listener rays per update.
pub const LISTENER_RAYS: usize = 64;
/// Listener rays end here (metres); escaping rays are open windows.
pub const RAY_RANGE_M: f32 = 64.0;
/// Occlusion rays per emitter.
pub const OCCLUSION_RAYS: usize = 4;
/// Detour points probed for a fully blocked emitter.
pub const DETOUR_PROBES: usize = 6;
/// Bisection steps refining a found detour.
pub const DETOUR_REFINE: usize = 4;
/// Speed of sound, m/s.
pub const SPEED_OF_SOUND: f32 = 343.0;
/// Wavelength of the diffraction estimate (500 Hz), metres.
pub const DIFFRACTION_WAVELENGTH_M: f32 = SPEED_OF_SOUND / 500.0;
/// Cutoff of a fully occluded path, Hz.
pub const CLOSED_CUTOFF_HZ: f32 = 600.0;
/// Shortest and longest decay time reported, seconds.
pub const T60_RANGE: (f32, f32) = (0.1, 6.0);
/// Drip points are looked for within this distance, metres.
pub const DRIP_RANGE_M: f32 = 12.0;
/// Hits closer than this to an emitter's point belong to the source
/// (a canopy's own leaves), metres.
pub const SOURCE_SLACK_M: f32 = 1.0;

/// Mid band index of the three-band material values.
pub(crate) const MID: usize = 1;
/// High band index of the three-band material values.
pub(crate) const HIGH: usize = 2;

/// Per material id: absorption and transmission per metre, low, mid and
/// high band (from `sounds.toml` by material name).
#[derive(Debug, Clone)]
pub struct AcousticMaterials {
    /// Energy absorbed per reflection.
    pub absorption: Vec<[f32; 3]>,
    /// Amplitude passing one metre.
    pub transmission: Vec<[f32; 3]>,
    /// Stone-like (drips form on it).
    pub drips: Vec<bool>,
}

impl AcousticMaterials {
    /// The table for `world`'s materials.
    pub fn new(world: &World, table: &SoundTable) -> Self {
        let mut absorption = vec![DEFAULT_ABSORPTION; 256];
        let mut transmission = vec![DEFAULT_TRANSMISSION; 256];
        let mut drips = vec![false; 256];
        for m in 1..=255u8 {
            let Some(name) = world.materials.name(m) else {
                continue;
            };
            let s = table.material_sound(name);
            absorption[m as usize] = s.absorption.unwrap_or(DEFAULT_ABSORPTION);
            transmission[m as usize] = s.transmission.unwrap_or(DEFAULT_TRANSMISSION);
            drips[m as usize] = absorption[m as usize][MID] < 0.08 && world.materials.solid(m);
        }
        Self {
            absorption,
            transmission,
            drips,
        }
    }

    /// Everything at the defaults (tests).
    pub fn uniform(absorption: [f32; 3], transmission: [f32; 3]) -> Self {
        Self {
            absorption: vec![absorption; 256],
            transmission: vec![transmission; 256],
            drips: vec![true; 256],
        }
    }
}

/// The room estimate (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RoomEstimate {
    /// Visible volume, m³.
    pub volume: f32,
    /// Surface (open windows included), m².
    pub surface: f32,
    /// Mean free path $4V/S$, m.
    pub mean_free_path: f32,
    /// Mean absorption $A/S$ (mid band).
    pub alpha: f32,
    /// Equivalent absorption area $A$, m².
    pub absorption_area: f32,
    /// Eyring decay time, clamped to [`T60_RANGE`], s.
    pub t60: f32,
    /// The same before clamping.
    pub t60_raw: f32,
    /// Critical distance from the room constant $R = A/(1-\bar\alpha)$:
    /// $\sqrt{R/16\pi}$, m.
    pub critical_distance: f32,
    /// Pre-delay of the reverb, s.
    pub predelay: f32,
    /// Cosine-weighted fraction of upward rays that escape.
    pub openness: f32,
    /// Fraction of rays that hit.
    pub enclosure: f32,
    /// Up to two drip points (downward-facing stone overhead), frame
    /// metres.
    pub drips: [Option<Vec3>; 2],
}

/// One emitter to occlude.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcclusionQuery {
    /// Index of the emitter (for the result and the jitter).
    pub emitter: usize,
    /// Its position, metres in the engine's frame
    /// ([`crate::frame::AudioFrame`]).
    pub position: Vec3,
    /// Jitter radius around it, metres.
    pub radius: f32,
}

/// One emitter's occlusion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Occlusion {
    /// Index of the emitter.
    pub emitter: usize,
    /// Unblocked fraction of the rays.
    pub open_fraction: f32,
    /// Mean transmission of the blocked rays (mid band: sets the gain).
    pub transmission: f32,
    /// The same in the high band (sets the low-pass: a wall passes the
    /// treble worse than the mids).
    pub transmission_high: f32,
    /// Maekawa loss when fully blocked and a detour exists, dB (0 else).
    pub diffraction_db: f32,
    /// Where the detour goes around the obstacle (frame metres).
    pub detour: Option<Vec3>,
    /// Direct-path gain.
    pub gain: f32,
    /// Direct-path low-pass cutoff, Hz.
    pub cutoff_hz: f32,
}

impl Occlusion {
    /// An open path.
    pub fn open(emitter: usize) -> Self {
        Self {
            emitter,
            open_fraction: 1.0,
            transmission: 1.0,
            transmission_high: 1.0,
            diffraction_db: 0.0,
            detour: None,
            gain: 1.0,
            cutoff_hz: OPEN_CUTOFF_HZ,
        }
    }
}

/// What an acoustics backend works out per update.
#[derive(Debug, Clone, Default)]
pub struct AcousticResult {
    /// The room.
    pub room: RoomEstimate,
    /// Occlusion of the queried emitters, in query order.
    pub occlusion: Vec<Occlusion>,
    /// Rays traced.
    pub rays: usize,
    /// Wall milliseconds of the update.
    pub ms: f32,
    /// CPU microseconds summed over every ray (all threads).
    pub ray_us: f32,
}

/// The acoustics estimator. The default, [`RayAcoustics`], traces voxel
/// rays; a game may replace it (Steam Audio over `World::trace`, a
/// cheaper model for small machines).
pub trait Acoustics {
    /// Estimate the room at `listener` and occlude `queries` (in order),
    /// update number `update`, into `out`. Every position is in metres in
    /// `frame` ([`crate::frame::AudioFrame::ray`] traces from one).
    fn update(
        &mut self,
        world: &World,
        frame: crate::frame::AudioFrame,
        listener: Vec3,
        queries: &[OcclusionQuery],
        update: u64,
        out: &mut AcousticResult,
    );
}

/// Directions on a golden-angle (Fibonacci) sphere.
pub fn golden_directions(n: usize) -> Vec<Vec3> {
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    (0..n)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let a = golden * i as f32;
            Vec3::new(r * a.cos(), y, r * a.sin())
        })
        .collect()
}

/// Maekawa's barrier loss in dB for detour `delta` metres.
pub fn maekawa_db(delta: f32) -> f32 {
    let n = 2.0 * delta.max(0.0) / DIFFRACTION_WAVELENGTH_M;
    10.0 * (3.0 + 20.0 * n).log10()
}

/// Low-pass cutoff of a path with open fraction `f` and high-band
/// transmission `tau`: 20 kHz open, 600 Hz closed, log-interpolated by
/// the amplitude that reaches the listener in the treble.
pub fn cutoff(f: f32, tau: f32) -> f32 {
    let g = (f + (1.0 - f) * tau).clamp(0.0, 1.0);
    CLOSED_CUTOFF_HZ * (OPEN_CUTOFF_HZ / CLOSED_CUTOFF_HZ).powf(g.sqrt())
}

mod ray;
pub use ray::RayAcoustics;
