//! The ground's height: the planet's elevation, interpolated smoothly between cell centres
//! (Catmull–Rom), with detail below the cell size. The detail grows with the slope, and
//! sharpens into ridges and gullies: plains stay gentle, mountainsides get rugged.

use crate::GenParams;
use crate::noise::Fbm2;
use crate::planet::{CELL_SIZE, Cell};
use crate::rng::Stream;

/// Wavelength of the largest terrain detail, in blocks (the planet's cells resolve larger
/// landforms).
const DETAIL_WAVELENGTH: f64 = 48.0;
/// Octaves of the terrain detail.
const DETAIL_OCTAVES: u32 = 3;
/// Amplitude ratio between successive octaves of the terrain detail.
const DETAIL_GAIN: f64 = 0.5;
/// Amplitude of the terrain detail on flat ground, in metres.
const DETAIL_FLAT: f64 = 1.5;
/// Extra amplitude of the terrain detail per unit of slope, in metres.
const DETAIL_PER_SLOPE: f64 = 16.0;
/// Most amplitude the terrain detail has, in metres.
const DETAIL_MAX: f64 = 8.0;
/// Under the sea, the detail's amplitude is at most this share of the depth.
const SUBMARINE_DETAIL: f64 = 0.5;
/// Slope at which the detail is all ridges and gullies (folded noise) rather than rounded.
const RIDGED_SLOPE: f64 = 0.5;

pub(super) fn detail_noise(params: GenParams, stream: &Stream) -> Fbm2 {
    Fbm2::new(stream.child("detail"), params.shape, DETAIL_WAVELENGTH, DETAIL_OCTAVES, DETAIL_GAIN)
}

pub(super) struct Relief {
    /// Height of the ground, in metres.
    pub height: f64,
    /// Thickness of loose sediment, in metres.
    pub sediment: f64,
    /// Steepness of the ground at the planet's scale (rise over run, without the detail).
    pub slope: f64,
}

impl Relief {
    /// The relief at `(fx, fy)` (blocks, from cell (0, 0)'s corner), for the block column
    /// `block`, with `share` (0–1) of its detail.
    pub fn at(
        fx: f64,
        fy: f64,
        cells: &dyn Fn(i64, i64) -> Cell,
        detail: &Fbm2,
        share: f64,
        block: (i32, i32),
    ) -> Relief {
        let size = CELL_SIZE as f64;
        let (gx, gy) = (fx / size - 0.5, fy / size - 0.5);
        let (x0, y0) = (gx.floor(), gy.floor());
        let (tx, ty) = (gx - x0, gy - y0);
        let (ix, iy) = (x0 as i64, y0 as i64);
        // Rows of the 4 × 4 cells around, interpolated along X (and their X derivatives).
        let mut rows = [0.0; 4];
        let mut rows_dx = [0.0; 4];
        let mut sediment = [[0.0; 2]; 2];
        let mut inner = [f64::INFINITY, f64::NEG_INFINITY];
        for (j, (row, row_dx)) in rows.iter_mut().zip(rows_dx.iter_mut()).enumerate() {
            let cy = iy + j as i64 - 1;
            let c: [Cell; 4] = std::array::from_fn(|i| cells(ix + i as i64 - 1, cy));
            let e = c.map(|c| c.elevation as f64);
            *row = catmull_rom(e, tx);
            *row_dx = catmull_rom_slope(e, tx);
            if (1..=2).contains(&j) {
                sediment[j - 1] = [c[1].sediment as f64, c[2].sediment as f64];
                inner = [inner[0].min(e[1]).min(e[2]), inner[1].max(e[1]).max(e[2])];
            }
        }
        // Within the range of the four nearest cells: no overshoot (ridges along coasts, pits
        // beside lakes).
        let height = catmull_rom(rows, ty).clamp(inner[0], inner[1]);
        let (dx, dy) = (catmull_rom(rows_dx, ty) / size, catmull_rom_slope(rows, ty) / size);
        let slope = libm::sqrt(dx * dx + dy * dy);
        // Under the sea, the detail stays well below the surface: coasts are the planet's.
        let mut amplitude = (DETAIL_FLAT + DETAIL_PER_SLOPE * slope).min(DETAIL_MAX) * share;
        if height < 0.0 {
            amplitude = amplitude.min(-height * SUBMARINE_DETAIL);
        }
        let (bx, by) = (block.0 as f64 + 0.5, block.1 as f64 + 0.5);
        let n = detail.get(bx, by);
        let ridged = (slope / RIDGED_SLOPE).min(1.0);
        let shape = n + (1.0 - 2.0 * n.abs() - n) * ridged;
        let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
        Relief {
            height: height + amplitude * shape,
            slope,
            sediment: lerp(lerp(sediment[0][0], sediment[0][1], tx), lerp(sediment[1][0], sediment[1][1], tx), ty),
        }
    }
}

/// Catmull–Rom interpolation between `p[1]` (t = 0) and `p[2]` (t = 1).
fn catmull_rom(p: [f64; 4], t: f64) -> f64 {
    let [a, b, c, d] = p;
    0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * (b - c) + d - a) * t * t * t)
}

/// The derivative of [`catmull_rom`] with respect to `t`.
fn catmull_rom_slope(p: [f64; 4], t: f64) -> f64 {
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
