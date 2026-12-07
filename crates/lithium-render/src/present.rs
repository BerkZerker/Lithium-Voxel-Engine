//! Presentation formats: which surface format the app renders
//! into, and whether the composite pass applies the sRGB curve itself.
//!
//! The composite pass writes display-referred colour. An 8- or 10-bit UNORM
//! target stores what it is given, so the shader must encode sRGB; an
//! `*Srgb` format encodes in hardware on write; a float target is linear
//! (extended sRGB on macOS), so encoding there would apply the curve twice.

use wgpu::TextureFormat as F;

/// A surface format and whether it is a fallback (worth a warning).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceChoice {
    /// The format to configure.
    pub format: F,
    /// True when no non-sRGB UNORM format was offered (egui-wgpu then draws
    /// into an sRGB or float target, whose colours are slightly off).
    pub fallback: bool,
}

/// Pick the surface format from `offered` (the surface's formats, most
/// preferred first): 8-bit UNORM, then 10-bit UNORM (the composite pass
/// encodes sRGB; egui-wgpu expects a non-sRGB target), then 8-bit sRGB,
/// then whatever the surface prefers. `None` if nothing is offered.
pub fn choose_surface_format(offered: &[F]) -> Option<SurfaceChoice> {
    let tiers: [&[F]; 3] = [
        &[F::Bgra8Unorm, F::Rgba8Unorm],
        &[F::Rgb10a2Unorm],
        &[F::Bgra8UnormSrgb, F::Rgba8UnormSrgb],
    ];
    for (tier, formats) in tiers.iter().enumerate() {
        if let Some(&format) = offered.iter().find(|f| formats.contains(f)) {
            return Some(SurfaceChoice {
                format,
                fallback: tier == 2,
            });
        }
    }
    offered.first().map(|&format| SurfaceChoice {
        format,
        fallback: true,
    })
}

/// Whether the composite pass must encode sRGB for a target of `format`:
/// only UNORM integer formats that are not sRGB views. Float and `*Srgb`
/// targets get linear values (the dither, which only makes sense before an
/// 8-bit quantisation of encoded values, follows the same flag).
pub fn composite_encodes_srgb(format: F) -> bool {
    matches!(
        format,
        F::Bgra8Unorm | F::Rgba8Unorm | F::Rgb10a2Unorm | F::Rgba16Unorm
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_format_and_encode_flag() {
        let pick = |o: &[F]| choose_surface_format(o).unwrap();
        // The usual case: an 8-bit UNORM format, the shader encodes.
        let c = pick(&[F::Bgra8UnormSrgb, F::Bgra8Unorm]);
        assert_eq!(
            c,
            SurfaceChoice {
                format: F::Bgra8Unorm,
                fallback: false
            }
        );
        assert!(composite_encodes_srgb(c.format));
        // 10-bit UNORM: still display-referred, the shader encodes.
        let c = pick(&[F::Rgba16Float, F::Rgb10a2Unorm]);
        assert_eq!(c.format, F::Rgb10a2Unorm);
        assert!(composite_encodes_srgb(c.format) && !c.fallback);
        // Only sRGB formats: hardware encodes, the shader must not.
        let c = pick(&[F::Rgba16Float, F::Bgra8UnormSrgb]);
        assert_eq!(c.format, F::Bgra8UnormSrgb);
        assert!(!composite_encodes_srgb(c.format) && c.fallback);
        // Only a float format: linear output, no second gamma.
        let c = pick(&[F::Rgba16Float]);
        assert!(!composite_encodes_srgb(c.format) && c.fallback);
        assert!(choose_surface_format(&[]).is_none());
        // The offscreen target.
        assert!(composite_encodes_srgb(crate::readback::OFFSCREEN_FORMAT));
    }
}
