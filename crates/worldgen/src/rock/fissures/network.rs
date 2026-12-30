//! A network of passages that branch: the borders between the cells of an irregular 3D pattern (each
//! cell is what is nearest to one of many scattered seeds). Where a surface such as a fault cuts
//! them, the borders make a net of meshes that meet three at a time, no two alike. Some borders are
//! closed, which leaves dead ends.
//!
//! [`Plan`] is the same on the flat, for passages that follow a level surface.

use crate::math::floor;
use crate::noise::Noise2;
use crate::rng::{Stream, mix};
use crate::rock::strata::unit;
use lambda_world::WorldShape;

/// Size of the cells, across and up, in blocks. (Flat, so that most borders can be walked along.)
const CELL: f64 = 70.0;
const CELL_HEIGHT: f64 = 34.0;
/// Heights are stretched by this, so that cells are as high as wide.
const STRETCH: f64 = CELL / CELL_HEIGHT;
/// How far seeds are scattered in their place of a regular grid (0–1).
const SCATTER: f64 = 0.85;
/// Share of borders that are open: flat ones, and upright ones.
const OPEN_FLAT: f64 = 0.8;
const OPEN_UPRIGHT: f64 = 0.35;
/// Fewer are open from the first height down, and none below the second (blocks).
const THINNING: (f64, f64) = (-120.0, -300.0);
/// How far the borders of a [`Plan`] wander from straight lines, and over what distance, in cells.
const WANDER: f64 = 0.42;
const WANDER_WAVELENGTH: f64 = 0.9;
/// The steepest border along which height is still measured upright (the sine of its angle from
/// upright).
const UPRIGHT: f64 = 0.45;

/// A place some seed is nearest to.
#[derive(Copy, Clone, Debug)]
struct Seed {
    id: u64,
    /// Heights stretched.
    at: [f64; 3],
}

pub(super) struct Network {
    stream: Stream,
    /// Cells around the world, and their size, which fits a whole number of them.
    around: i64,
    cell: f64,
}

/// The network near a small box.
pub(in crate::rock) struct Meshes<'a> {
    network: &'a Network,
    seeds: Vec<Seed>,
}

impl Network {
    pub fn new(stream: Stream, shape: WorldShape) -> Self {
        let circumference = shape.circumference_blocks() as f64;
        let around = (circumference / CELL).round().max(3.0);
        Network { stream, around: around as i64, cell: circumference / around }
    }

    /// The network within `reach` (blocks up or down) of the places at most `half` blocks from
    /// `middle` along each axis.
    pub fn near(&self, middle: [f64; 3], half: f64, reach: f64) -> Meshes<'_> {
        let p = [middle[0], middle[1], middle[2] * STRETCH];
        let cell = p.map(|v| floor(v / self.cell));
        let mut seeds = Vec::with_capacity(27);
        for k in 0..27 {
            let c = [cell[0] + k % 3 - 1, cell[1] + k / 3 % 3 - 1, cell[2] + k / 9 - 1];
            let id = self.stream.hash3(c[0].rem_euclid(self.around), c[1], c[2]);
            let place = |axis: u64| 0.5 + SCATTER * (unit(mix(id ^ axis)) - 0.5);
            let at = std::array::from_fn(|a| (c[a] as f64 + place(a as u64 + 1)) * self.cell);
            seeds.push(Seed { id, at });
        }
        // Those that can be nearest somewhere in the box, or border there on one that is.
        let distance = |s: &Seed| libm::sqrt(square(p, s.at));
        let nearest = seeds.iter().map(distance).fold(f64::MAX, f64::min);
        let radius = half * libm::sqrt(2.0 + STRETCH * STRETCH);
        seeds.retain(|s| distance(s) <= nearest + 2.0 * (radius + reach * STRETCH));
        Meshes { network: self, seeds }
    }

    /// Whether the border between two seeds' cells is open. `flat` is how flat it is (0–1).
    fn is_open(&self, a: &Seed, b: &Seed, flat: f64) -> bool {
        let depth = open_at(0.5 * (a.at[2] + b.at[2]) / STRETCH);
        let share = OPEN_UPRIGHT + (OPEN_FLAT - OPEN_UPRIGHT) * flat;
        // (The same from both sides.)
        unit(mix(a.id ^ b.id)) < share * depth
    }
}

impl Meshes<'_> {
    /// Calls `at` with how far above the middle of each open border's passage a place is, in blocks
    /// (below, if negative), for those within `reach` blocks.
    pub fn each(&self, [x, y, z]: [f64; 3], reach: f64, mut at: impl FnMut(f64)) {
        let p = [x, y, z * STRETCH];
        let mut nearest = (f64::MAX, 0);
        for (k, s) in self.seeds.iter().enumerate() {
            let d = square(p, s.at);
            if d < nearest.0 {
                nearest = (d, k);
            }
        }
        let a = &self.seeds[nearest.1];
        for (_, b) in self.seeds.iter().enumerate().filter(|(k, _)| *k != nearest.1) {
            // Half the difference of the squared distances, which is 0 on the border, and its slope.
            let beyond = 0.5 * (square(p, b.at) - nearest.0);
            let slope = [a.at[0] - b.at[0], a.at[1] - b.at[1], (a.at[2] - b.at[2]) * STRETCH];
            let steepness = libm::sqrt(slope[0] * slope[0] + slope[1] * slope[1] + slope[2] * slope[2]);
            let flat = slope[2].abs() / steepness;
            let distance = beyond / (steepness * flat.max(UPRIGHT));
            if distance <= reach && self.network.is_open(a, b, flat) {
                at(if slope[2] >= 0.0 { distance } else { -distance });
            }
        }
    }
}

/// The share of caves that is left at a height, of those there are near the ground.
pub(super) fn open_at(height: f64) -> f64 {
    ((height - THINNING.1) / (THINNING.0 - THINNING.1)).clamp(0.0, 1.0)
}

/// A network on level surfaces, another on each.
pub(super) struct Plan {
    stream: Stream,
    /// Cells around the world, and their size, which fits a whole number of them.
    around: i64,
    cell: f64,
    /// Share of the borders that are open.
    open: f64,
    wander: [Noise2; 2],
}

impl Plan {
    /// Of cells about `size` blocks across.
    pub fn new(stream: Stream, shape: WorldShape, size: f64, open: f64) -> Self {
        let circumference = shape.circumference_blocks() as f64;
        let around = (circumference / size).round().max(3.0);
        let cell = circumference / around;
        let wander =
            ["wander x", "wander y"].map(|name| Noise2::new(stream.child(name), shape, WANDER_WAVELENGTH * cell));
        Plan { stream, around: around as i64, cell, open, wander }
    }

    /// How far a place is from the nearest open border on surface `level`, in blocks (infinite: there
    /// is none around its cell).
    pub fn distance(&self, x: f64, y: f64, level: i64) -> f64 {
        // (Every level wanders alike, but passes elsewhere.)
        let [x, y] =
            [(x, &self.wander[0]), (y, &self.wander[1])].map(|(v, wander)| v + WANDER * self.cell * wander.get(x, y));
        let cell = [x, y].map(|v| floor(v / self.cell));
        let seeds: [(u64, [f64; 2], f64); 9] = std::array::from_fn(|k| {
            let c = [cell[0] + k as i64 % 3 - 1, cell[1] + k as i64 / 3 - 1];
            let id = self.stream.hash3(c[0].rem_euclid(self.around), c[1], level);
            let place = |axis: u64| 0.5 + SCATTER * (unit(mix(id ^ axis)) - 0.5);
            let at = [(c[0] as f64 + place(1)) * self.cell, (c[1] as f64 + place(2)) * self.cell];
            let (dx, dy) = (at[0] - x, at[1] - y);
            (id, at, dx * dx + dy * dy)
        });
        let nearest = (1..9).fold(0, |n, k| if seeds[k].2 < seeds[n].2 { k } else { n });
        let a = seeds[nearest];
        let mut least = f64::INFINITY;
        for (k, b) in seeds.iter().enumerate() {
            if k != nearest && unit(mix(a.0 ^ b.0)) < self.open {
                let (dx, dy) = (a.1[0] - b.1[0], a.1[1] - b.1[1]);
                least = least.min(0.5 * (b.2 - a.2) / libm::sqrt(dx * dx + dy * dy));
            }
        }
        least
    }
}

#[inline]
fn square(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borders_are_continuous_and_wrap() {
        let shape = WorldShape::new(64, 32).unwrap();
        let network = Network::new(Stream::new(1, "network"), shape);
        let nearest = |x: f64, y: f64, z: f64| {
            // In boxes of 8 blocks, as chunks use it.
            let middle = [x, y, z].map(|v| (v / 8.0).floor() * 8.0 + 4.0);
            let mut least = f64::MAX;
            network.near(middle, 4.0, 10.0).each([x, y, z], 10.0, |d| least = least.min(d.abs()));
            least
        };
        let c = shape.circumference_blocks() as f64;
        let (mut near, mut jumps) = (0, 0);
        for k in 0..4000 {
            let (x, y, z) = (k as f64 * 0.7, 13.5, 0.31 * k as f64 % 150.0 - 60.0);
            let (a, b) = (nearest(x, y, z), nearest(x + 0.01, y, z));
            assert!((a == f64::MAX) == (nearest(x + c, y, z) == f64::MAX));
            if a < 9.0 {
                near += 1;
                jumps += ((a - b).abs() > 0.1) as u32;
            }
        }
        assert!(near > 300, "{near}");
        // (Where a closed border lies between, one can end.)
        assert!(jumps * 50 < near, "{jumps} of {near}");
    }

    #[test]
    fn plans_wrap_and_differ_by_level() {
        let shape = WorldShape::new(64, 32).unwrap();
        let plan = Plan::new(Stream::new(1, "plan"), shape, 38.0, 0.8);
        let c = shape.circumference_blocks() as f64;
        let mut open = [0; 2];
        for k in 0..2000 {
            let (x, y) = (k as f64 * 1.5 % c, k as f64 * 0.5);
            // (To the west of the seam, a place is as it is a whole turn on.)
            assert!(
                (plan.distance(x, y, 3) - plan.distance(x + c, y, 3)).abs() < 1e-6
                    || plan.distance(x, y, 3) == f64::INFINITY
            );
            let [a, b] = [3, 4].map(|level| plan.distance(x, y, level) < 2.0);
            open = [open[0] + a as u32, open[1] + (a != b) as u32];
        }
        assert!(open[0] > 100 && open[1] > 100, "{open:?}");
    }
}
