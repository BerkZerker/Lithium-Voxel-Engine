//! Fixed-point arithmetic for the force fill (`destruction-math.md` §1).
//!
//! Force labels are `u32` with 10 fractional bits (Q10, 1/1024 force
//! units); multipliers are Q16. Per-event tables are built from `f64`
//! values with only `+ - * /` and `sqrt` (IEEE exact rounding) and the
//! series below, never `libm` or `powf`, so every platform builds the
//! same tables bit for bit and the fill gives the same voxels on every
//! machine for deterministic multiplayer and replay.

/// One force unit in Q10.
pub const Q10: u32 = 1024;
/// 1.0 in Q16.
pub const Q16: u64 = 1 << 16;
/// Largest tool force, in force units (labels stay below 2^14 + 1).
pub const MAX_FORCE: f32 = 16.0;
/// [`MAX_FORCE`] in Q10.
pub const MAX_FORCE_Q10: u32 = 16 * Q10;

/// `x` in Q10, floored and clamped to `0..=u32::MAX`.
pub fn q10(x: f64) -> u32 {
    (x * Q10 as f64).floor().clamp(0.0, u32::MAX as f64) as u32
}

/// `x` in Q16, floored and clamped at 0.
pub fn q16(x: f64) -> u64 {
    (x * Q16 as f64).floor().max(0.0) as u64
}

/// Natural logarithm of `x > 0` from the atanh series, in a fixed
/// operation order (deterministic across platforms).
pub fn ln(x: f64) -> f64 {
    if x <= 0.0 {
        return f64::NEG_INFINITY;
    }
    // Scale into [0.5, 2) by powers of two (exact), then
    // ln x = 2 atanh((x-1)/(x+1)).
    let mut m = x;
    let mut e = 0i32;
    while m >= 2.0 {
        m *= 0.5;
        e += 1;
    }
    while m < 0.5 {
        m *= 2.0;
        e -= 1;
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let mut term = t;
    let mut sum = 0.0;
    let mut k = 1.0;
    for _ in 0..40 {
        sum += term / k;
        term *= t2;
        k += 2.0;
    }
    2.0 * sum + e as f64 * std::f64::consts::LN_2
}

/// `e^x` for moderate `x` (|x| < 40) from the Taylor series after halving
/// the argument, in a fixed operation order.
pub fn exp(x: f64) -> f64 {
    let mut r = x;
    let mut halvings = 0;
    while r.abs() > 0.125 {
        r *= 0.5;
        halvings += 1;
    }
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..20 {
        term *= r / k as f64;
        sum += term;
    }
    for _ in 0..halvings {
        sum *= sum;
    }
    sum
}

/// `base^e` for `base > 0` ([`exp`] of `e` [`ln`] `base`); 0 for
/// `base <= 0`.
pub fn pow(base: f64, e: f64) -> f64 {
    if base <= 0.0 { 0.0 } else { exp(e * ln(base)) }
}

/// Tangent of `deg` degrees, `0 <= deg < 90`, from the sine and cosine
/// series in a fixed operation order (angles of repose; deterministic
/// across platforms). 0 outside the range.
pub fn tan_deg(deg: f64) -> f64 {
    if !(0.0..90.0).contains(&deg) {
        return 0.0;
    }
    let x = deg * (std::f64::consts::PI / 180.0);
    let x2 = x * x;
    let (mut s, mut c) = (0.0, 0.0);
    let (mut ts, mut tc) = (x, 1.0);
    for k in 0..20 {
        s += ts;
        c += tc;
        let k = k as f64;
        ts *= -x2 / ((2.0 * k + 2.0) * (2.0 * k + 3.0));
        tc *= -x2 / ((2.0 * k + 1.0) * (2.0 * k + 2.0));
    }
    s / c
}

/// Floor of the square root of `n`, exact.
pub fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    // Start above the root, then Newton steps down to it.
    let mut x = 1u64 << (64 - n.leading_zeros()).div_ceil(2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_match_std_closely() {
        for &x in &[0.3, 0.5, 0.6, 0.7, 0.85, 0.9, 0.95, 1.0, 1.7, 7.5] {
            let reference = f64::ln(x);
            assert!((ln(x) - reference).abs() < 1e-13, "ln {x}");
        }
        for &x in &[-3.0, -0.5, -0.01, 0.0, 0.2, 2.5] {
            let reference = f64::exp(x);
            assert!(
                (exp(x) - reference).abs() < 1e-12 * reference.max(1.0),
                "exp {x}"
            );
        }
        assert!((pow(0.9, 1.0 / 16.0) - 0.993_436_6).abs() < 1e-6);
        for d in [0.0f64, 1.0, 30.0, 34.0, 37.0, 45.0, 60.0, 80.0, 89.0] {
            let reference = f64::tan(d.to_radians());
            assert!(
                (tan_deg(d) - reference).abs() < 1e-12 * reference.max(1.0),
                "tan {d}"
            );
        }
        assert_eq!(pow(0.0, 2.0), 0.0);
    }

    #[test]
    fn isqrt_is_exact() {
        for n in (0..100_000u64).chain([u32::MAX as u64, 1 << 40, (1 << 52) + 12_345]) {
            let r = isqrt(n);
            assert!(r * r <= n && (r + 1) * (r + 1) > n, "{n}");
        }
    }
}
