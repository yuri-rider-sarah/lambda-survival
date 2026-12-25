//! Where water goes: the drainage tree over a terrain, with depressions filled to their spill
//! points (priority flood, Barnes et al. 2014) and each cell draining down the steepest slope
//! of the water's surface. Erosion and drainage share it.

use super::grid::{Grid, STEP};
use crate::rng::mix;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

/// The water surface of a filled depression rises by this much per cell (m), so that it
/// drains towards its outlet.
const FLAT_SLOPE: f64 = 1.0e-5;
/// Ground at least this far (m) below the water's surface of a filled depression is under
/// water.
pub(super) const FLOODED: f64 = 0.05;
/// Sea at least this deep (m) is open ocean, where drainage ends; shallower sea cut off from
/// it is an inland depression.
const OCEAN_DEPTH: f64 = 20.0;
/// Sea level, in metres: the present one.
pub(super) const SEA_LEVEL: f64 = 0.0;

/// The drainage tree.
pub(super) struct Flow {
    /// Each cell's receiver: the neighbour it drains to (itself at the sea, and where water
    /// can't leave).
    pub receiver: Vec<u32>,
    /// Direction index (`0..8`) to the receiver, or `NO_FLOW` (`8`) if none.
    pub dir: Vec<u8>,
    /// The land's cells from the coasts up: every cell comes after its receiver.
    pub order: Vec<u32>,
    /// The water's surface: the ground, or a filled depression's level; the sea level at sea.
    pub water: Vec<f64>,
    /// Whether a cell is ocean (or sea connected to it). It is fixed when the tree is made: the
    /// sea only ever silts up to below its level.
    pub ocean: Vec<bool>,
    /// Sea level, in metres.
    pub sea_level: f64,
    /// Ocean cells next to land: where the flood starts.
    coast: Vec<u32>,
    done: Vec<bool>,
}

impl Flow {
    /// The drainage tree for a terrain, with the sea at `sea_level` (m); [`route`](Self::route)
    /// sends the water.
    pub fn new(grid: &Grid, h: &[f64], sea_level: f64) -> Self {
        let n = grid.len();
        // The ocean: sea connected to deep water.
        let mut ocean = vec![false; n];
        let mut queue: VecDeque<usize> = (0..n).filter(|&i| h[i] < sea_level - OCEAN_DEPTH).collect();
        for &i in &queue {
            ocean[i] = true;
        }
        while let Some(i) = queue.pop_front() {
            for (_, nb) in grid.neighbours(i) {
                if !ocean[nb] && h[nb] < sea_level {
                    ocean[nb] = true;
                    queue.push_back(nb);
                }
            }
        }
        let coast =
            (0..n).filter(|&i| ocean[i] && grid.neighbours(i).any(|(_, nb)| !ocean[nb])).map(|i| i as u32).collect();
        Flow {
            receiver: (0..n as u32).collect(),
            dir: vec![super::drainage::NO_FLOW; n],
            order: Vec::with_capacity(n),
            water: vec![sea_level; n],
            ocean,
            sea_level,
            coast,
            done: vec![false; n],
        }
    }

    /// Distance from cell `i` to its receiver, in metres.
    #[inline]
    pub fn step_distance(&self, i: usize, cell: f64) -> f64 {
        let d = self.dir[i] as usize;
        if d < STEP.len() { STEP[d] as f64 * cell } else { cell }
    }

    /// Routes the water over the terrain `h` (which may have changed since the tree was made,
    /// except at sea): fills depressions from the coasts up (priority flood), and sends each
    /// cell's water to one of its neighbours down the water's surface, chosen at random in
    /// proportion to the slope (Rho8, Fairfield & Leymarie 1991). Always taking the steepest
    /// would run water in straight lines along the grid on smooth slopes. `salt` varies the
    /// random choices.
    pub fn route(&mut self, grid: &Grid, h: &[f64], salt: u64) {
        self.order.clear();
        self.done.copy_from_slice(&self.ocean);
        let mut heap: BinaryHeap<_> = self.coast.iter().map(|&i| Reverse((order_key(self.sea_level), i))).collect();
        // A world without ocean drains to its lowest cell.
        if heap.is_empty() {
            let low = (0..h.len()).min_by(|&a, &b| h[a].total_cmp(&h[b])).unwrap_or(0);
            self.done[low] = true;
            self.water[low] = h[low];
            heap.push(Reverse((order_key(h[low]), low as u32)));
        }
        // Cells leave the queue in order of their water level, so a cell's neighbours with
        // lower water have all left before it: its receiver is decided then, and listed first.
        // (A neighbour that has entered the queue but not left it has no lower water.)
        while let Some(Reverse((key, i))) = heap.pop() {
            let i = i as usize;
            let level = self.water[i];
            let land = !self.ocean[i];
            // Downhill neighbours, with their slopes.
            let mut down = [(0usize, 0usize, 0.0f64); 8];
            let (mut count, mut total) = (0, 0.0);
            for (d, nb) in grid.neighbours(i) {
                if self.done[nb] {
                    let slope = (level - self.water[nb]) / STEP[d] as f64;
                    if land && slope > 0.0 {
                        down[count] = (nb, d, slope);
                        count += 1;
                        total += slope;
                    }
                } else {
                    self.done[nb] = true;
                    self.water[nb] = h[nb].max(level + FLAT_SLOPE);
                    heap.push(Reverse((order_key(self.water[nb]), nb as u32)));
                }
            }
            debug_assert!(key == order_key(level));
            if land {
                self.order.push(i as u32);
                let mut pick = (mix(salt ^ mix(i as u64)) >> 11) as f64 / (1u64 << 53) as f64 * total;
                let (mut receiver, mut dir) = (i as u32, super::drainage::NO_FLOW);
                for &(nb, d, slope) in &down[..count] {
                    (receiver, dir) = (nb as u32, d as u8);
                    pick -= slope;
                    if pick < 0.0 {
                        break;
                    }
                }
                self.receiver[i] = receiver;
                self.dir[i] = dir;
            }
        }
    }
}

/// A key that sorts like the level (for the priority queue).
fn order_key(level: f64) -> u64 {
    let bits = level.to_bits();
    if bits >> 63 == 0 { bits | 1 << 63 } else { !bits }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    /// A slope down to the sea in the west, with a pit in the middle.
    fn terrain(grid: &Grid) -> Vec<f64> {
        (0..grid.len())
            .map(|i| {
                let (x, y) = grid.xy(i);
                if x < 2 {
                    -50.0
                } else if (x, y) == (8, 4) {
                    1.0
                } else {
                    x as f64 * 2.0 + libm::sin(y as f64 * 0.7)
                }
            })
            .collect()
    }

    #[test]
    fn every_cell_drains_to_the_sea_through_filled_pits() {
        let grid = Grid::new(WorldShape::new(16, 8).unwrap(), 32).unwrap();
        let h = terrain(&grid);
        let mut flow = Flow::new(&grid, &h, SEA_LEVEL);
        flow.route(&grid, &h, 1);
        let mut seen = vec![false; grid.len()];
        for &i in &flow.order {
            let (i, r) = (i as usize, flow.receiver[i as usize] as usize);
            assert!(flow.ocean[r] || seen[r], "receivers come first");
            assert!(flow.water[i] >= h[i] && flow.water[r] < flow.water[i]);
            seen[i] = true;
        }
        assert_eq!(flow.order.len(), (0..grid.len()).filter(|&i| !flow.ocean[i]).count());
        let pit = grid.index(8, 4);
        assert!(flow.water[pit] > h[pit] + 5.0, "the pit is filled to its spill point");
    }
}
