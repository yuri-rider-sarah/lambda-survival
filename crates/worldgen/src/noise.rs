//! Gradient noise that wraps around the world in X.
//!
//! The lattice has a whole number of cells around the circumference, so the noise is periodic
//! with the world's period and the seam is invisible. A requested wavelength is rounded to
//! the nearest one that fits. Only `+ − × /` and `floor` are used, so the results are the same
//! on every platform.

use crate::math::{floor, lerp};
use crate::rng::Stream;
use lambda_world::WorldShape;

/// 1/√2, for the diagonal gradients.
const DIAG: f64 = std::f64::consts::FRAC_1_SQRT_2;
/// Unit gradients of the 2D lattice.
const GRADIENTS_2D: [(f64, f64); 8] =
    [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (DIAG, DIAG), (-DIAG, DIAG), (DIAG, -DIAG), (-DIAG, -DIAG)];
/// Scales 2D gradient noise (whose extremes are ±1/√2) to about ±1.
const SCALE_2D: f64 = std::f64::consts::SQRT_2;

/// The lattice's geometry: its cell count around the world, and blocks → lattice units.
#[derive(Copy, Clone, Debug)]
struct Lattice {
    circumference: f64,
    period: i64,
    scale: f64,
}

impl Lattice {
    fn new(shape: WorldShape, wavelength: f64) -> Self {
        let circumference = shape.circumference_blocks() as f64;
        let period = (circumference / wavelength).round().max(1.0);
        Lattice { circumference, period: period as i64, scale: period / circumference }
    }

    /// Lattice coordinate of a block X (wrapped first, so any X works).
    fn x(&self, x: f64) -> f64 {
        x.rem_euclid(self.circumference) * self.scale
    }

    fn wrap(&self, i: i64) -> i64 {
        i.rem_euclid(self.period)
    }
}

/// 2D gradient noise in about `[-1, 1]`, periodic in X.
#[derive(Clone, Debug)]
pub struct Noise2 {
    stream: Stream,
    lattice: Lattice,
}

impl Noise2 {
    /// Noise with features about `wavelength` blocks across.
    pub fn new(stream: Stream, shape: WorldShape, wavelength: f64) -> Self {
        Noise2 { stream, lattice: Lattice::new(shape, wavelength) }
    }

    /// Value-only sample (bit-identical to `sample(x, y).0`, without computing the gradient).
    #[inline]
    pub fn get(&self, x: f64, y: f64) -> f64 {
        let (fx, fy) = (self.lattice.x(x), y * self.lattice.scale);
        let (ix, iy) = (floor(fx), floor(fy));
        let (tx, ty) = (fx - ix as f64, fy - iy as f64);
        let corner = |dx: i64, dy: i64| {
            let h = self.stream.hash2(self.lattice.wrap(ix + dx), iy + dy);
            let (gx, gy) = GRADIENTS_2D[(h >> 61) as usize];
            gx * (tx - dx as f64) + gy * (ty - dy as f64)
        };
        let (u, v) = (fade(tx), fade(ty));
        let a = lerp(corner(0, 0), corner(1, 0), u);
        let b = lerp(corner(0, 1), corner(1, 1), u);
        lerp(a, b, v) * SCALE_2D
    }

    /// The noise and its gradient (per block, along X and Y).
    pub fn sample(&self, x: f64, y: f64) -> (f64, [f64; 2]) {
        let (fx, fy) = (self.lattice.x(x), y * self.lattice.scale);
        let (ix, iy) = (floor(fx), floor(fy));
        let (tx, ty) = (fx - ix as f64, fy - iy as f64);
        // Each corner's gradient and its ramp's value here.
        let corner = |dx: i64, dy: i64| {
            let h = self.stream.hash2(self.lattice.wrap(ix + dx), iy + dy);
            let (gx, gy) = GRADIENTS_2D[(h >> 61) as usize];
            (gx * (tx - dx as f64) + gy * (ty - dy as f64), gx, gy)
        };
        let (c00, c10, c01, c11) = (corner(0, 0), corner(1, 0), corner(0, 1), corner(1, 1));
        let (u, v) = (fade(tx), fade(ty));
        let (du, dv) = (fade_slope(tx), fade_slope(ty));
        let a = lerp(c00.0, c10.0, u);
        let b = lerp(c01.0, c11.0, u);
        let value = lerp(a, b, v) * SCALE_2D;
        // d/dtx and d/dty of a and b, then of the whole.
        let (ax, bx) = (lerp(c00.1, c10.1, u) + (c10.0 - c00.0) * du, lerp(c01.1, c11.1, u) + (c11.0 - c01.0) * du);
        let (ay, by) = (lerp(c00.2, c10.2, u), lerp(c01.2, c11.2, u));
        let k = SCALE_2D * self.lattice.scale;
        (value, [lerp(ax, bx, v) * k, (lerp(ay, by, v) + (b - a) * dv) * k])
    }
}

/// Gradients of the 3D lattice: towards the edges of a cube (as in Perlin's improved noise,
/// four of them twice, so that four bits pick one).
const GRADIENTS_3D: [(f64, f64, f64); 16] = [
    (1.0, 1.0, 0.0),
    (-1.0, 1.0, 0.0),
    (1.0, -1.0, 0.0),
    (-1.0, -1.0, 0.0),
    (1.0, 0.0, 1.0),
    (-1.0, 0.0, 1.0),
    (1.0, 0.0, -1.0),
    (-1.0, 0.0, -1.0),
    (0.0, 1.0, 1.0),
    (0.0, -1.0, 1.0),
    (0.0, 1.0, -1.0),
    (0.0, -1.0, -1.0),
    (1.0, 1.0, 0.0),
    (-1.0, 1.0, 0.0),
    (0.0, -1.0, 1.0),
    (0.0, -1.0, -1.0),
];

/// 3D gradient noise in about `[-1, 1]`, periodic in X.
#[derive(Clone, Debug)]
pub struct Noise3 {
    stream: Stream,
    lattice: Lattice,
    /// Lattice units per block of height.
    vertical: f64,
}

impl Noise3 {
    /// Noise with features about `wavelength` blocks across and `height` blocks high.
    pub fn new(stream: Stream, shape: WorldShape, wavelength: f64, height: f64) -> Self {
        Noise3 { stream, lattice: Lattice::new(shape, wavelength), vertical: 1.0 / height }
    }

    pub fn get(&self, x: f64, y: f64, z: f64) -> f64 {
        let (fx, fy, fz) = (self.lattice.x(x), y * self.lattice.scale, z * self.vertical);
        let (ix, iy, iz) = (floor(fx), floor(fy), floor(fz));
        let (tx, ty, tz) = (fx - ix as f64, fy - iy as f64, fz - iz as f64);
        let columns = [self.lattice.wrap(ix), self.lattice.wrap(ix + 1)];
        let corner = |dx: usize, dy: usize, dz: usize| {
            let h = self.stream.hash3(columns[dx], iy + dy as i64, iz + dz as i64);
            let (gx, gy, gz) = GRADIENTS_3D[(h >> 60) as usize];
            gx * (tx - dx as f64) + gy * (ty - dy as f64) + gz * (tz - dz as f64)
        };
        let (u, v, w) = (fade(tx), fade(ty), fade(tz));
        let layer = |dz| {
            let a = lerp(corner(0, 0, dz), corner(1, 0, dz), u);
            let b = lerp(corner(0, 1, dz), corner(1, 1, dz), u);
            lerp(a, b, v)
        };
        lerp(layer(0), layer(1), w)
    }
}

/// Fractal (multi-octave) 2D noise in about `[-1, 1]`: each octave has half the wavelength
/// and `gain` times the amplitude of the one before.
#[derive(Clone, Debug)]
pub struct Fbm2 {
    octaves: Vec<(Noise2, f64)>,
    norm: f64,
}

impl Fbm2 {
    pub fn new(stream: Stream, shape: WorldShape, wavelength: f64, octaves: u32, gain: f64) -> Self {
        assert!(octaves > 0, "Fbm2 requires at least one octave");
        let mut amplitude = 1.0;
        let mut total = 0.0;
        let octaves = (0..octaves)
            .map(|i| {
                let noise = Noise2::new(stream.child(&format!("octave{i}")), shape, wavelength / (1u64 << i) as f64);
                let o = (noise, amplitude);
                total += amplitude;
                amplitude *= gain;
                o
            })
            .collect();
        Fbm2 { octaves, norm: 1.0 / total }
    }

    pub fn get(&self, x: f64, y: f64) -> f64 {
        self.octaves.iter().map(|(n, a)| n.get(x, y) * a).sum::<f64>() * self.norm
    }

    /// The noise and its gradient (per block, along X and Y).
    pub fn sample(&self, x: f64, y: f64) -> (f64, [f64; 2]) {
        let (mut v, mut g) = (0.0, [0.0; 2]);
        for (n, a) in &self.octaves {
            let (nv, ng) = n.sample(x, y);
            v += nv * a;
            g = [g[0] + ng[0] * a, g[1] + ng[1] * a];
        }
        (v * self.norm, [g[0] * self.norm, g[1] * self.norm])
    }
}

/// Quintic smoothstep: continuous second derivative at lattice cells.
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// The derivative of [`fade`].
fn fade_slope(t: f64) -> f64 {
    30.0 * t * t * (t - 1.0) * (t - 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_seamlessly_and_stays_in_range() {
        let shape = WorldShape::new(8, 8).unwrap();
        let c = shape.circumference_blocks() as f64;
        let n2 = Noise2::new(Stream::new(1, "a"), shape, 37.0);
        let f = Fbm2::new(Stream::new(1, "c"), shape, 100.0, 4, 0.5);
        for i in 0..200 {
            let (x, y) = (i as f64 * 1.37, i as f64 * -2.1);
            assert!((n2.get(x, y) - n2.get(x + c, y)).abs() < 1e-9);
            assert_eq!(n2.get(i as f64, y), n2.get(i as f64 - c, y), "exact for whole blocks");
            assert!(n2.get(x, y).abs() <= 1.0 && f.get(x, y).abs() <= 1.0);
        }
        let n3 = Noise3::new(Stream::new(1, "d"), shape, 37.0, 11.0);
        for i in 0..200 {
            let (x, y, z) = (i as f64 * 1.37, i as f64 * -2.1, i as f64 * 0.7);
            assert!((n3.get(x, y, z) - n3.get(x + c, y, z)).abs() < 1e-9);
            assert!(n3.get(x, y, z).abs() <= 1.05);
        }
        assert!((0..50).map(|i| n3.get(i as f64 * 3.3, 1.5, 2.5)).any(|v| v.abs() > 0.2));
        // Continuous across the seam.
        assert!((n2.get(c - 0.01, 5.0) - n2.get(0.0, 5.0)).abs() < 0.01);
        // The gradient is the noise's (numerically).
        for i in 0..20 {
            let (x, y) = (i as f64 * 7.13 + 0.3, i as f64 * -3.7);
            let (_, g) = f.sample(x, y);
            let h = 1e-5;
            let nx = (f.get(x + h, y) - f.get(x - h, y)) / (2.0 * h);
            let ny = (f.get(x, y + h) - f.get(x, y - h)) / (2.0 * h);
            assert!((g[0] - nx).abs() < 1e-6 && (g[1] - ny).abs() < 1e-6, "{g:?} vs {nx}, {ny}");
            assert_eq!(f.sample(x, y).0, f.get(x, y));
        }
        // Zero at lattice points, and not constant.
        assert_eq!(n2.get(0.0, 0.0), 0.0);
        assert!((0..50).map(|i| n2.get(i as f64 * 3.3, 1.5)).any(|v| v.abs() > 0.2));
    }
}
