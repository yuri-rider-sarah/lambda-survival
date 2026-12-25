//! The ground's height: the planet's elevation, interpolated smoothly between cell centres
//! (Catmull–Rom), with detail below the cell size. The detail grows with the slope, and
//! sharpens into ridges and gullies: plains stay gentle, mountainsides get rugged, with spurs
//! and gullies larger than the planet's cells resolve, so their steepness is uneven.
//!
//! How rugged the ground is goes by the relief of the cells around rather than its gradient
//! alone, which vanishes on crests and summits; crests are the most rugged. Everything is
//! continuous across cells: whatever the cells around decide is interpolated between them.

use crate::GenParams;
use crate::math::{catmull_rom, catmull_rom_slope, lerp};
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
    /// The relief from the 4×4 planet cells `grid4` around the point (with fractional offsets
    /// `(tx, ty)` inside the inner 2×2 cells), for block column `block`, with `share` (0–1) of
    /// its detail; detail never drops ground from above `waterline` to below it.
    pub fn at(
        grid4: &[[&Cell; 4]; 4],
        (tx, ty): (f64, f64),
        detail: &Detail,
        share: f64,
        block: (i32, i32),
        waterline: Option<f64>,
    ) -> Relief {
        let size = CELL_SIZE as f64;
        let e: [[f64; 4]; 4] = std::array::from_fn(|j| std::array::from_fn(|i| grid4[j][i].elevation as f64));
        let sediment: [[f64; 2]; 2] =
            std::array::from_fn(|j| std::array::from_fn(|i| grid4[j + 1][i + 1].sediment as f64));

        // Compute each inner cell's 3×3 neighbourhood min, max, and mean directly, then
        // bilinearly interpolate them so they vary continuously across cell lines.
        let mut lo_cell = [[0.0f64; 2]; 2];
        let mut hi_cell = [[0.0f64; 2]; 2];
        let mut mean_cell = [[0.0f64; 2]; 2];
        for j in 0..2 {
            for i in 0..2 {
                let (mut lo, mut hi, mut sum) = (f64::INFINITY, f64::NEG_INFINITY, 0.0);
                for dj in 0..3 {
                    for di in 0..3 {
                        let v = e[j + dj][i + di];
                        lo = lo.min(v);
                        hi = hi.max(v);
                        sum += v;
                    }
                }
                lo_cell[j][i] = lo;
                hi_cell[j][i] = hi;
                mean_cell[j][i] = sum / 9.0;
            }
        }
        let bilinear = |v: [[f64; 2]; 2]| lerp(lerp(v[0][0], v[0][1], tx), lerp(v[1][0], v[1][1], tx), ty);
        let bilinear_grad = |v: [[f64; 2]; 2]| {
            let dx = lerp(v[0][1] - v[0][0], v[1][1] - v[1][0], ty) / size;
            let dy = lerp(v[1][0] - v[0][0], v[1][1] - v[0][1], tx) / size;
            [dx, dy]
        };
        let lowest = bilinear(lo_cell);
        let highest = bilinear(hi_cell);
        let mean = bilinear(mean_cell);

        let rows: [f64; 4] = std::array::from_fn(|j| catmull_rom(e[j], tx));
        let rows_dx: [f64; 4] = std::array::from_fn(|j| catmull_rom_slope(e[j], tx));
        // Clamp Catmull–Rom overshoot within the neighbourhood range, keeping the bound's true
        // bilinear gradient where clamped instead of falsely zeroing the slope.
        let smooth = catmull_rom(rows, ty);
        let (dx, dy) = (catmull_rom(rows_dx, ty) / size, catmull_rom_slope(rows, ty) / size);
        let (height, mut gradient) = if smooth < lowest {
            (lowest, bilinear_grad(lo_cell))
        } else if smooth > highest {
            (highest, bilinear_grad(hi_cell))
        } else {
            (smooth, [dx, dy])
        };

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
        // Folded noise centred around 0 (mean of |n| is ~0.25 for gradient Fbm2).
        let shape = n + (0.5 - 2.0 * n.abs() - n) * ridged;
        let shape_slope = 1.0 + (-2.0 * n.signum() - 1.0) * ridged;
        let mut detailed = height + amplitude * shape;
        let mut add = |k: f64, g: [f64; 2]| gradient = [gradient[0] + k * g[0], gradient[1] + k * g[1]];
        add(amplitude * shape_slope, dn);
        if rugged > 0.0 {
            let (r, dr) = detail.rugged.sample(bx, by);
            detailed += rugged * (0.5 - 2.0 * r.abs());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planet::Planet;
    use lambda_world::WorldShape;

    #[test]
    fn relief_is_continuous_across_cells() {
        let params = GenParams { seed: 1, shape: WorldShape::new(64, 32).unwrap() };
        let base = Planet::simulate(params).unwrap().cell(0, 0);
        let stream = Stream::new(1, "test");
        let cell = |x: i64, y: i64| Cell {
            elevation: 50.0 + (stream.hash2(x, y) % 400) as f32,
            sea: false,
            water: -1000.0,
            ..base
        };
        let detail = Detail::new(params, &stream);
        let size = CELL_SIZE as f64;
        let at = |fx: f64, fy: f64| {
            let (gx, gy) = (fx / size - 0.5, fy / size - 0.5);
            let (x0, y0) = (gx.floor(), gy.floor());
            let (ix, iy) = (x0 as i64, y0 as i64);
            let owned: [[Cell; 4]; 4] =
                std::array::from_fn(|j| std::array::from_fn(|i| cell(ix + i as i64 - 1, iy + j as i64 - 1)));
            let refs: [[&Cell; 4]; 4] = std::array::from_fn(|j| std::array::from_fn(|i| &owned[j][i]));
            Relief::at(&refs, (gx - x0, gy - y0), &detail, 1.0, (3, 3), None)
        };
        for k in 0..200 {
            let along = 3.3 + k as f64 * 0.731;
            for (fx, fy, d) in [(5.5 * size, along, (1e-9, 0.0)), (along, 7.5 * size, (0.0, 1e-9))] {
                let (a, b) = (at(fx - d.0, fy - d.1), at(fx + d.0, fy + d.1));
                assert!((a.height - b.height).abs() < 1e-6, "height jumps at {fx}, {fy}: {} vs {}", a.height, b.height);
                assert!((a.slope - b.slope).abs() < 1e-6 && (a.crest - b.crest).abs() < 1e-6, "at {fx}, {fy}");
            }
        }
    }
}
