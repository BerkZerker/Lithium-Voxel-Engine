//! The machine's upscaler (the settings menu's "upscaler"): a built-in
//! upscaler or none, a machine field of its own that presets leave alone.

use lithium_render::RenderSettings;
use lithium_render::upscale::{Upscaler, unavailable_reason};
use serde::{Deserialize, Serialize};

/// Which upscaler a machine runs, or none: `off` runs no temporal
/// anti-aliasing (the resolution scale still applies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UpscalerChoice {
    /// The engine's TAA ([`Upscaler::Taau`]).
    #[default]
    #[serde(rename = "taa")]
    Taa,
    /// AMD FSR 1.
    #[serde(rename = "fsr1")]
    Fsr1,
    /// AMD FSR 3.
    #[serde(rename = "fsr3")]
    Fsr3,
    /// NVIDIA DLSS.
    #[serde(rename = "dlss")]
    Dlss,
    /// NVIDIA DLSS Ray Reconstruction.
    #[serde(rename = "dlss-rr")]
    DlssRr,
    /// Apple MetalFX.
    #[serde(rename = "metalfx")]
    MetalFx,
    /// No temporal anti-aliasing.
    #[serde(rename = "off")]
    Off,
}

impl UpscalerChoice {
    /// Every choice, in the menu's order.
    pub const ALL: [UpscalerChoice; 7] = [
        UpscalerChoice::Taa,
        UpscalerChoice::Fsr1,
        UpscalerChoice::Fsr3,
        UpscalerChoice::Dlss,
        UpscalerChoice::DlssRr,
        UpscalerChoice::MetalFx,
        UpscalerChoice::Off,
    ];

    /// The upscaler it runs (`None`: off).
    pub fn upscaler(self) -> Option<Upscaler> {
        Some(match self {
            UpscalerChoice::Taa => Upscaler::Taau,
            UpscalerChoice::Fsr1 => Upscaler::Fsr1,
            UpscalerChoice::Fsr3 => Upscaler::Fsr3,
            UpscalerChoice::Dlss => Upscaler::Dlss,
            UpscalerChoice::DlssRr => Upscaler::DlssRr,
            UpscalerChoice::MetalFx => Upscaler::MetalFx,
            UpscalerChoice::Off => return None,
        })
    }

    /// The choice `s` runs (`None`: a game's own upscaler).
    pub fn of(s: &RenderSettings) -> Option<Self> {
        if !s.taa {
            return Some(UpscalerChoice::Off);
        }
        Self::ALL
            .into_iter()
            .find(|c| c.upscaler() == Some(s.upscaler))
    }

    /// The menu's name.
    pub fn label(self) -> &'static str {
        self.upscaler().map_or("off", Upscaler::label)
    }

    /// Why it cannot run here (`None`: it can, or only the build is
    /// known yet; [`unavailable_reason`]).
    pub fn unavailable(self) -> Option<String> {
        self.upscaler().and_then(unavailable_reason)
    }

    /// Write it into `s`.
    pub fn apply(self, s: &mut RenderSettings) {
        s.taa = self != UpscalerChoice::Off;
        if let Some(u) = self.upscaler() {
            s.upscaler = u;
        }
    }
}
