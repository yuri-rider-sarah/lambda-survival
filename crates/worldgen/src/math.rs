//! Small interpolation helpers shared across world generation stages.

/// Smooth step from 0 (at or below 0) to 1 (at or above 1), with zero slope at both ends.
#[inline]
pub(crate) fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The derivative of [`smoothstep`].
#[inline]
pub(crate) fn smoothstep_slope(x: f64) -> f64 {
    if (0.0..1.0).contains(&x) { 6.0 * x * (1.0 - x) } else { 0.0 }
}

/// `v` rounded down, for values well within `i64`'s range: the same as `v.floor() as i64`, but
/// inline (without SSE 4.1, which x86-64 doesn't promise, `floor` is a function call).
#[inline]
pub(crate) fn floor(v: f64) -> i64 {
    let i = v as i64;
    i - (v < i as f64) as i64
}

/// Linear interpolation from `a` (t = 0) to `b` (t = 1).
#[inline]
pub(crate) fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Catmull–Rom interpolation between `p[1]` (t = 0) and `p[2]` (t = 1).
#[inline]
pub(crate) fn catmull_rom(p: [f64; 4], t: f64) -> f64 {
    let [a, b, c, d] = p;
    0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * (b - c) + d - a) * t * t * t)
}

/// The derivative of [`catmull_rom`] with respect to `t`.
#[inline]
pub(crate) fn catmull_rom_slope(p: [f64; 4], t: f64) -> f64 {
    let [a, b, c, d] = p;
    0.5 * ((c - a) + 2.0 * (2.0 * a - 5.0 * b + 4.0 * c - d) * t + 3.0 * (3.0 * (b - c) + d - a) * t * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catmull_rom_passes_through_its_points() {
        let p = [1.0, 3.0, -2.0, 5.0];
        assert_eq!(catmull_rom(p, 0.0), 3.0);
        assert_eq!(catmull_rom(p, 1.0), -2.0);
        let h = 1e-6;
        let numeric = (catmull_rom(p, 0.3 + h) - catmull_rom(p, 0.3 - h)) / (2.0 * h);
        assert!((catmull_rom_slope(p, 0.3) - numeric).abs() < 1e-6);
    }
}
