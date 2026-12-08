//! Small interpolation helpers the generator's stages share.

/// Smooth step from 0 (at or below 0) to 1 (at or above 1), with zero slope at both ends.
pub(crate) fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The derivative of [`smoothstep`].
pub(crate) fn smoothstep_slope(x: f64) -> f64 {
    if (0.0..1.0).contains(&x) { 6.0 * x * (1.0 - x) } else { 0.0 }
}

/// Linear interpolation from `a` (t = 0) to `b` (t = 1).
pub(crate) fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}
