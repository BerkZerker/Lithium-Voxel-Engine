//! Bit-exact maths for generation: transcendental functions here, the
//! noise library in [`noise`].
//!
//! `f32::sin`/`cos` call the platform's maths library, whose last bit
//! differs between glibc (Linux x86) and Apple's libm (macOS ARM64); one ulp in a
//! branch angle can move a voxel, and clients that generate terrain
//! themselves would then disagree. These wrappers call the pure-Rust
//! `libm` crate (a port of musl, built without its `arch` feature), which
//! computes with IEEE `+ - * /` only and so gives the same bits on every
//! platform. `clippy.toml` forbids the std versions in this crate.

pub mod noise;
pub mod profile;

/// Sine of `x` radians, the same bits on every platform.
#[inline]
pub fn sin(x: f32) -> f32 {
    libm::sinf(x)
}

/// Cosine of `x` radians, the same bits on every platform.
#[inline]
pub fn cos(x: f32) -> f32 {
    libm::cosf(x)
}

/// Arc tangent of `y / x` in `(-pi, pi]`, the same bits on every
/// platform (leaf lobe masks, branch azimuths).
#[inline]
pub fn atan2(y: f32, x: f32) -> f32 {
    libm::atan2f(y, x)
}

/// `e^x`, the same bits on every platform.
#[inline]
pub fn exp(x: f32) -> f32 {
    libm::expf(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pinned bits: a change of maths library shows up here first.
    #[test]
    fn values_are_pinned_and_close_to_std() {
        for (x, s, c) in [
            (0.5f32, 0x3EF5_7744_u32, 0x3F60_A940_u32),
            (2.0, 0x3F68_C7B7, 0xBED5_1133),
            (100.0, 0xBF01_A12E, 0x3F5C_C0EE),
        ] {
            assert_eq!((sin(x).to_bits(), cos(x).to_bits()), (s, c), "x = {x}");
        }
        for i in 0..1000 {
            let x = i as f32 * 0.0173 - 8.0;
            #[allow(clippy::disallowed_methods)] // reason: comparing with std on purpose
            let (ss, cs) = (x.sin(), x.cos());
            assert!((sin(x) - ss).abs() <= 1e-6 && (cos(x) - cs).abs() <= 1e-6);
        }
    }
}
