//! The ground's height: the planet's elevation, interpolated smoothly between cell centres
//! (Catmull–Rom), with detail below the cell size. The detail grows with the slope, and
//! sharpens into ridges and gullies: plains stay gentle, mountainsides get rugged, with spurs
//! and gullies larger than the planet's cells resolve, so their steepness is uneven.
//!
//! How rugged the ground is goes by the relief of the cells around rather than its gradient
//! alone, which vanishes on crests and summits; crests are the most rugged. Everything is
//! continuous across cells: whatever the cells around decide is interpolated between them.

use crate::GenParams;
use crate::math::lerp;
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
const DETAIL_FLAT: f64 = 2.5;
/// Extra amplitude of the terrain detail per unit of slope, in metres.
const DETAIL_PER_SLOPE: f64 = 20.0;
/// Most amplitude the terrain detail has, in metres.
const DETAIL_MAX: f64 = 12.0;
/// Under the sea, the detail's amplitude is at most this share of the depth.
const SUBMARINE_DETAIL: f64 = 0.5;
/// Slope at which the detail is all ridges and gullies (folded noise) rather than rounded.
const RIDGED_SLOPE: f64 = 0.5;
/// Steep ground's spurs and gullies: their wavelength (blocks), their amplitude per unit of
/// slope and at most (metres). They only grow on slopes, where streams cut the ground.
const RUGGED_WAVELENGTH: f64 = 160.0;
const RUGGED_PER_SLOPE: f64 = 30.0;
const RUGGED_MAX: f64 = 20.0;

/// The ground is fully a crest where it stands this share of the relief of the cells around
/// above their mean, over it (a share of [`CREST_SCALE`]'s inverse).
const CREST_SCALE: f64 = 2.5;
/// Crests' spurs and gullies are this much higher (a share of their usual height).
const CREST_RUGGED: f64 = 0.5;

/// The noise the detail is made of.
pub(super) struct Detail {
    fine: Fbm2,
    rugged: Fbm2,
}

impl Detail {
    pub fn new(params: GenParams, stream: &Stream) -> Self {
        Detail {
            fine: Fbm2::new(stream.child("detail"), params.shape, DETAIL_WAVELENGTH, DETAIL_OCTAVES, DETAIL_GAIN),
            rugged: Fbm2::new(stream.child("rugged"), params.shape, RUGGED_WAVELENGTH, 2, 0.5),
        }
    }
}

#[derive(Copy, Clone)]
pub(super) struct Relief {
    /// Height of the ground, in metres.
    pub height: f64,
    /// Its gradient (rise per block, along X and Y), detail included.
    pub gradient: [f64; 2],
    /// Thickness of loose sediment, in metres.
    pub sediment: f64,
    /// How steep the land around is at the planet's scale (rise over run, without the detail):
    /// its gradient, or the relief of the cells around over their span, whichever is greater
    /// (so it is high on crests and summits too).
    pub slope: f64,
    /// How much the ground is a crest or summit (0–1): how far it stands above the mean of the
    /// cells around, as a share of their relief. Rock is bared most there: soil creeps off
    /// convex ground, and tors stand on summits.
    pub crest: f64,
}

impl Relief {
    /// The relief at `(fx, fy)` (blocks, from cell (0, 0)'s corner), for the block column
    /// `block`, with `share` (0–1) of its detail; the detail never takes ground above the
    /// `waterline` of standing water nearby below it.
    pub fn at(
        fx: f64,
        fy: f64,
        cells: &dyn Fn(i64, i64) -> Cell,
        detail: &Detail,
        share: f64,
        block: (i32, i32),
        waterline: Option<f64>,
    ) -> Relief {
        let size = CELL_SIZE as f64;
        let (gx, gy) = (fx / size - 0.5, fy / size - 0.5);
        let (x0, y0) = (gx.floor(), gy.floor());
        let (tx, ty) = (gx - x0, gy - y0);
        let (ix, iy) = (x0 as i64, y0 as i64);
        // The 4 × 4 cells around: their elevations, and the inner four's sediment.
        let mut e = [[0.0; 4]; 4];
        let mut sediment = [[0.0; 2]; 2];
        for (j, row) in e.iter_mut().enumerate() {
            for (i, v) in row.iter_mut().enumerate() {
                let c = cells(ix + i as i64 - 1, iy + j as i64 - 1);
                *v = c.elevation as f64;
                if (1..=2).contains(&i) && (1..=2).contains(&j) {
                    sediment[j - 1][i - 1] = c.sediment as f64;
                }
            }
        }
        // Each inner cell's neighbourhood (its 3 × 3 cells): lowest, highest and mean, which
        // are interpolated between the inner cells like any of their values, so they vary
        // continuously (a statistic of the 4 × 4 cells would jump where the next cell comes
        // in).
        let bilinear = |v: [[f64; 2]; 2]| lerp(lerp(v[0][0], v[0][1], tx), lerp(v[1][0], v[1][1], tx), ty);
        let around = |f: &dyn Fn(&mut dyn Iterator<Item = f64>) -> f64| {
            bilinear(std::array::from_fn(|j| std::array::from_fn(|i| f(&mut (0..9).map(|k| e[j + k / 3][i + k % 3])))))
        };
        let lowest = around(&|v| v.fold(f64::INFINITY, f64::min));
        let highest = around(&|v| v.fold(f64::NEG_INFINITY, f64::max));
        let mean = around(&|v| v.sum::<f64>() / 9.0);

        let rows: [f64; 4] = std::array::from_fn(|j| catmull_rom(e[j], tx));
        let rows_dx: [f64; 4] = std::array::from_fn(|j| catmull_rom_slope(e[j], tx));
        // Within the range of the cells around: no overshoot (ridges along coasts, pits beside
        // lakes). (Where clamped, the ground is flat.)
        let smooth = catmull_rom(rows, ty);
        let height = smooth.clamp(lowest, highest);
        let (dx, dy) = (catmull_rom(rows_dx, ty) / size, catmull_rom_slope(rows, ty) / size);
        let mut gradient = if height == smooth { [dx, dy] } else { [0.0; 2] };
        let relief = highest - lowest;
        let slope = libm::sqrt(dx * dx + dy * dy).max(relief / (2.0 * size));
        // Under the sea, the detail stays well below the surface: coasts are the planet's.
        let submarine = |a: f64| if height < 0.0 { a.min(-height * SUBMARINE_DETAIL) } else { a };
        let amplitude = submarine((DETAIL_FLAT + DETAIL_PER_SLOPE * slope).min(DETAIL_MAX) * share);
        let crest = ((height - mean) / relief.max(1.0) * CREST_SCALE).clamp(0.0, 1.0);
        let rugged = submarine((RUGGED_PER_SLOPE * slope).min(RUGGED_MAX) * (1.0 + CREST_RUGGED * crest) * share);
        let (bx, by) = (block.0 as f64 + 0.5, block.1 as f64 + 0.5);
        // (The amplitudes change slowly: their own gradients are left out.)
        let (n, dn) = detail.fine.sample(bx, by);
        let ridged = (slope / RIDGED_SLOPE).min(1.0);
        let shape = n + (1.0 - 2.0 * n.abs() - n) * ridged;
        let shape_slope = 1.0 + (-2.0 * n.signum() - 1.0) * ridged;
        let mut detailed = height + amplitude * shape;
        let mut add = |k: f64, g: [f64; 2]| gradient = [gradient[0] + k * g[0], gradient[1] + k * g[1]];
        add(amplitude * shape_slope, dn);
        if rugged > 0.0 {
            // Sharp spurs between gullies (folded noise, centred).
            let (r, dr) = detail.rugged.sample(bx, by);
            detailed += rugged * (0.6 - 2.0 * r.abs());
            add(-2.0 * rugged * r.signum(), dr);
        }
        // Shores follow the smooth relief, not the detail's pits in low land beside the water.
        let (height, gradient) = match waterline {
            Some(w) if height >= w && detailed < w => (w, [0.0; 2]),
            _ => (detailed, gradient),
        };
        Relief { height, gradient, slope, crest, sediment: bilinear(sediment) }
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
    use crate::planet::Planet;
    use crate::rng::mix;
    use lambda_world::WorldShape;

    #[test]
    fn relief_is_continuous_across_cells() {
        // Rugged random elevations (hills a few hundred metres high, with crests and summits).
        let params = GenParams { seed: 1, shape: WorldShape::new(64, 32).unwrap() };
        let base = Planet::simulate(params).unwrap().cell(0, 0);
        let stream = Stream::new(1, "test");
        let cells = |x: i64, y: i64| Cell {
            elevation: 50.0 + (mix(stream.hash2(x, y)) % 400) as f32,
            sea: false,
            water: -1000.0,
            ..base
        };
        let detail = Detail::new(params, &stream);
        let at = |fx: f64, fy: f64| Relief::at(fx, fy, &cells, &detail, 1.0, (3, 3), None);
        let size = CELL_SIZE as f64;
        // Either side of the lines through cell centres, where the cells interpolated between
        // change (with the detail of the same block column).
        for k in 0..200 {
            let along = 3.3 + k as f64 * 0.731;
            for (fx, fy, d) in [(5.5 * size, along, (1e-9, 0.0)), (along, 7.5 * size, (0.0, 1e-9))] {
                let (a, b) = (at(fx - d.0, fy - d.1), at(fx + d.0, fy + d.1));
                assert!((a.height - b.height).abs() < 1e-6, "height jumps at {fx}, {fy}: {} vs {}", a.height, b.height);
                assert!((a.slope - b.slope).abs() < 1e-6 && (a.crest - b.crest).abs() < 1e-6, "at {fx}, {fy}");
            }
        }
    }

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
