//! Waves at today's sea level. Since the sea reached it, waves have cut back low headlands and
//! points into platforms just under the water, and the sand they wore off has filled the heads
//! of narrow inlets into beaches. Coasts keep their bays and headlands, and lose the teeth of
//! every small valley the sea drowned.

use super::flow::SEA_LEVEL;
use super::grid::Grid;

/// Radius within which waves feel the shape of the coast, in blocks.
const REACH: f64 = 96.0;
/// Land at most this high (m) is cut back where the sea surrounds it on more than
/// [`EXPOSED`] of the ground within reach; higher ground stands as cliffs.
const CLIFF_HEIGHT: f64 = 8.0;
const EXPOSED: f64 = 0.62;
/// Depth of the platform waves cut, in metres.
const PLATFORM_DEPTH: f64 = 2.0;
/// Sea at most this deep (m) fills up where land surrounds it on more than [`SHELTERED`] of the
/// ground within reach.
const INLET_DEPTH: f64 = 6.0;
const SHELTERED: f64 = 0.62;
/// Height of the beaches that fill inlets, in metres.
const BEACH_HEIGHT: f64 = 1.0;
/// Passes of the waves' work (each reshapes the coast that the last one left).
const PASSES: usize = 3;

/// Reshapes the coasts of the ground `h` (m), recording what was laid down in `sediment` (m).
/// Only cells connected to the open `ocean` count as sea, so inland basins below sea level
/// aren't mistaken for coasts.
pub(super) fn shape(grid: &Grid, ocean: &[bool], h: &mut [f64], sediment: &mut [f64]) {
    let r = (REACH / grid.cell).round().max(1.0) as usize;
    let mut sea_mask: Vec<f32> = ocean.iter().map(|&o| o as u32 as f32).collect();
    for pass in 0..PASSES {
        if pass > 0 {
            for i in 0..h.len() {
                // Only cells that were ocean or got cut into a coastal platform are sea.
                if h[i] < SEA_LEVEL && (ocean[i] || sea_mask[i] > 0.0) {
                    sea_mask[i] = 1.0;
                } else if h[i] >= SEA_LEVEL {
                    sea_mask[i] = 0.0;
                }
            }
        }
        let share = box_mean(grid, &sea_mask, r);
        for i in 0..h.len() {
            let above = h[i] - SEA_LEVEL;
            if (0.0..CLIFF_HEIGHT).contains(&above) && share[i] as f64 > EXPOSED {
                h[i] = SEA_LEVEL - PLATFORM_DEPTH;
                sediment[i] = 0.0;
                sea_mask[i] = 1.0;
            } else if sea_mask[i] > 0.0 && (-INLET_DEPTH..0.0).contains(&above) && 1.0 - share[i] as f64 > SHELTERED {
                let fill = SEA_LEVEL + BEACH_HEIGHT - h[i];
                h[i] += fill;
                sediment[i] += fill;
                sea_mask[i] = 0.0;
            }
        }
    }
}

/// Mean of a field over the square of `r` cells either way around each cell (wrapping in X,
/// cut off at the walls).
fn box_mean(grid: &Grid, v: &[f32], r: usize) -> Vec<f32> {
    let (w, h) = (grid.w, grid.h);
    // Along X (wrapping), then along Y, each with a running sum.
    let mut rows = vec![0.0f32; v.len()];
    for y in 0..h {
        let row = &v[y * w..(y + 1) * w];
        let mut sum: f64 = (0..=2 * r).map(|k| row[(k + w - r % w) % w] as f64).sum();
        for x in 0..w {
            rows[y * w + x] = (sum / (2 * r + 1) as f64) as f32;
            sum += row[(x + r + 1) % w] as f64 - row[(x + w - r % w) % w] as f64;
        }
    }
    let mut out = vec![0.0f32; v.len()];
    for x in 0..w {
        let (mut sum, mut count) = (0.0f64, 0usize);
        for y in 0..r.min(h) {
            sum += rows[y * w + x] as f64;
            count += 1;
        }
        for y in 0..h {
            if y + r < h {
                sum += rows[(y + r) * w + x] as f64;
                count += 1;
            }
            if y > r {
                sum -= rows[(y - r - 1) * w + x] as f64;
                count -= 1;
            }
            out[y * w + x] = (sum / count as f64) as f32;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    #[test]
    fn box_mean_wraps_and_averages() {
        let grid = Grid::new(WorldShape::new(4, 2).unwrap(), 16).unwrap();
        let v: Vec<f32> = (0..grid.len()).map(|i| (grid.xy(i).0 == 0) as u32 as f32).collect();
        let m = box_mean(&grid, &v, 1);
        // Column 0's neighbours across the seam see it.
        let at = |x, y| m[grid.index(x, y)];
        assert!((at(grid.w - 1, 2) - 1.0 / 3.0).abs() < 1e-6 && (at(1, 2) - 1.0 / 3.0).abs() < 1e-6);
        assert!((at(0, 0) - 1.0 / 3.0).abs() < 1e-6 && at(3, 3) == 0.0);
    }
}
