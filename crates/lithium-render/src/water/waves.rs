//! The still-water waves' clock (water.md "Waves", water-math §14):
//! presentation time wrapped hourly, so the shaders' arguments stay small
//! after hours of play. The ocean's frequencies are whole cycles per wrap
//! ([`super::ocean`]), so the sea runs on without a step at the wrap.
//! Presentation only.

/// Period the shader's wave time wraps at, seconds. Only a river's flow
/// scroll steps, once an hour, as the wind's time does.
pub const WAVE_TIME_WRAP_S: f64 = 3600.0;

/// The wrapped wave time (seconds since `base`) and the base, for
/// presentation time `time_s`.
pub fn wave_clock(time_s: f64) -> (f32, f64) {
    let base = (time_s / WAVE_TIME_WRAP_S).floor() * WAVE_TIME_WRAP_S;
    ((time_s - base) as f32, base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_wraps_hourly() {
        assert_eq!(wave_clock(12.5), (12.5, 0.0));
        let (t, base) = wave_clock(7.0 * WAVE_TIME_WRAP_S + 3.25);
        assert_eq!(base, 7.0 * WAVE_TIME_WRAP_S);
        assert!((t - 3.25).abs() < 1e-3);
    }
}
