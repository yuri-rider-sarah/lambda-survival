//! The planet's cell grids: indexing, neighbours (wrapping in X, bounded by the polar walls),
//! geometry, and the whole-grid algorithms the stages share: region growth in order of cost,
//! per-cell fields computed in parallel, and resampling between grids of different cell sizes
//! (each stage runs at the resolution it needs).

use lambda_world::WorldShape;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Neighbour offsets, in a fixed order (direction codes 0–7): east, north-east, north,
/// north-west, west, south-west, south, south-east.
pub(crate) const OFFSETS: [(i32, i32); 8] = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
/// Length of each neighbour step, in cells.
pub(super) const STEP: [f32; 8] = [1.0, SQRT2, 1.0, SQRT2, 1.0, SQRT2, 1.0, SQRT2];
const SQRT2: f32 = std::f32::consts::SQRT_2;

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Grid {
    pub shape: WorldShape,
    /// Cells around the world (X).
    pub w: usize,
    /// Cells from the south wall to the north wall (Y).
    pub h: usize,
    /// Edge length of a cell, in blocks.
    pub cell: f64,
}

impl Grid {
    /// The grid of cells `cell` blocks wide over a world, if the world is a whole number of
    /// them.
    pub fn new(shape: WorldShape, cell: i32) -> Option<Self> {
        let (w, h) = (shape.circumference_blocks(), shape.max_block_y() - shape.min_block_y());
        (w % cell == 0 && h % cell == 0).then(|| Grid {
            shape,
            w: (w / cell) as usize,
            h: (h / cell) as usize,
            cell: cell as f64,
        })
    }

    /// A grid of cells `cell` blocks wide, at least one cell either way, for a world that need
    /// not be a whole number of them (the last cells overhang the walls).
    pub fn covering(shape: WorldShape, cell: i32) -> Self {
        let (w, h) = (shape.circumference_blocks(), shape.max_block_y() - shape.min_block_y());
        // Around the world the cells must fit exactly (it wraps): they are stretched to fit.
        let wn = (w as f64 / cell as f64).round().max(1.0) as usize;
        let cell = w as f64 / wn as f64;
        Grid { shape, w: wn, h: (h as f64 / cell).ceil().max(1.0) as usize, cell }
    }

    pub fn len(&self) -> usize {
        self.w * self.h
    }

    pub fn index(&self, x: usize, y: usize) -> usize {
        y * self.w + x
    }

    pub fn xy(&self, i: usize) -> (usize, usize) {
        (i % self.w, i / self.w)
    }

    /// The neighbour in direction `d` (0–7, see [`OFFSETS`]), wrapping in X; `None` past a
    /// wall.
    #[inline]
    pub fn neighbour(&self, i: usize, d: usize) -> Option<usize> {
        let (x, y) = self.xy(i);
        let (dx, dy) = OFFSETS[d];
        let ny = y as i32 + dy;
        if ny < 0 || ny >= self.h as i32 {
            return None;
        }
        let nx = (x as i32 + dx).rem_euclid(self.w as i32);
        Some(ny as usize * self.w + nx as usize)
    }

    /// Neighbours with their direction codes.
    #[inline]
    pub fn neighbours(&self, i: usize) -> impl Iterator<Item = (usize, usize)> + use<> {
        let (w, h) = (self.w as i32, self.h as i32);
        let (x, y) = ((i % self.w) as i32, (i / self.w) as i32);
        OFFSETS.into_iter().enumerate().filter_map(move |(d, (dx, dy))| {
            let ny = y + dy;
            if ny < 0 || ny >= h {
                return None;
            }
            let nx = x + dx;
            let nx = if nx < 0 {
                nx + w
            } else if nx >= w {
                nx - w
            } else {
                nx
            };
            Some((d, (ny * w + nx) as usize))
        })
    }

    /// The cell at an offset (any size) from another, wrapping in X; `None` past a wall.
    pub fn offset(&self, i: usize, dx: i32, dy: i32) -> Option<usize> {
        let (x, y) = self.xy(i);
        let ny = y as i32 + dy;
        (0..self.h as i32)
            .contains(&ny)
            .then(|| self.index((x as i32 + dx).rem_euclid(self.w as i32) as usize, ny as usize))
    }

    /// World position of a cell's centre, in blocks.
    pub fn center(&self, i: usize) -> (f64, f64) {
        let (x, y) = self.xy(i);
        ((x as f64 + 0.5) * self.cell, self.shape.min_block_y() as f64 + (y as f64 + 0.5) * self.cell)
    }

    /// Area of a cell, in m².
    pub fn area(&self) -> f64 {
        self.cell * self.cell
    }

    /// A field's value at a world position (blocks), interpolated bilinearly between cell
    /// centres (wrapping in X, clamped at the walls).
    pub fn sample(&self, field: &[f32], x: f64, y: f64) -> f32 {
        self.interpolate(x, y, |i| field[i] as f64) as f32
    }

    /// The value at a world position (blocks) of a field given by each cell's value `at`,
    /// interpolated bilinearly between cell centres (wrapping in X, clamped at the walls).
    pub fn interpolate(&self, x: f64, y: f64, at: impl Fn(usize) -> f64) -> f64 {
        let fx = x / self.cell - 0.5;
        let fy = (y - self.shape.min_block_y() as f64) / self.cell - 0.5;
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let col = |i: i64| (x0 as i64 + i).rem_euclid(self.w as i64) as usize;
        let row = |j: i64| (y0 as i64 + j).clamp(0, self.h as i64 - 1) as usize;
        let at = |i, j| at(row(j) * self.w + col(i));
        let a = at(0, 0) + (at(1, 0) - at(0, 0)) * tx;
        let b = at(0, 1) + (at(1, 1) - at(0, 1)) * tx;
        a + (b - a) * ty
    }

    /// A field of another grid, interpolated to this one's cell centres.
    pub fn resample(&self, from: &Grid, field: &[f32]) -> Vec<f32> {
        self.field(|i| {
            let (x, y) = self.center(i);
            from.sample(field, x, y)
        })
    }

    /// A field of another grid, taking for each cell the value of the cell of `from` holding
    /// its centre (for values that can't be interpolated).
    pub fn nearest<T: Copy + Send + Sync + Default>(&self, from: &Grid, field: &[T]) -> Vec<T> {
        self.field(|i| field[from.at(self.center(i))])
    }

    /// The cell holding a world position (wrapping in X, clamped at the walls).
    pub fn at(&self, (x, y): (f64, f64)) -> usize {
        let cx = (x / self.cell).floor() as i64;
        let cy = ((y - self.shape.min_block_y() as f64) / self.cell).floor() as i64;
        self.index(cx.rem_euclid(self.w as i64) as usize, cy.clamp(0, self.h as i64 - 1) as usize)
    }

    /// Latitude of a cell's centre, in radians: the world is an equal-area projection,
    /// `sin(latitude) = y / y_max` (design doc §2).
    pub fn latitude(&self, i: usize) -> f64 {
        let (_, y) = self.center(i);
        libm::asin((y / self.shape.max_block_y() as f64).clamp(-1.0, 1.0))
    }

    /// Shortest offset from cell `a` to cell `b`, in cells (wrapping in X).
    pub fn delta(&self, a: usize, b: usize) -> (f32, f32) {
        let ((ax, ay), (bx, by)) = (self.xy(a), self.xy(b));
        let w = self.w as i32;
        let dx = (bx as i32 - ax as i32 + w / 2).rem_euclid(w) - w / 2;
        (dx as f32, by as f32 - ay as f32)
    }

    /// A field with one value per cell, computed in parallel (the values must not depend on
    /// each other).
    pub fn field<T: Send + Default + Clone>(&self, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
        let mut out = vec![T::default(); self.len()];
        self.field_into(&mut out, f);
        out
    }

    /// Fills `out` (one value per cell) in parallel, avoiding thread-spawn overhead on small
    /// grids and allowing callers to ping-pong buffers across passes.
    pub fn field_into<T: Send>(&self, out: &mut [T], f: impl Fn(usize) -> T + Sync) {
        debug_assert_eq!(out.len(), self.len());
        const PARALLEL_THRESHOLD: usize = 4096;
        if out.len() < PARALLEL_THRESHOLD {
            for (i, v) in out.iter_mut().enumerate() {
                *v = f(i);
            }
            return;
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let chunk = out.len().div_ceil(threads).max(1);
        std::thread::scope(|s| {
            for (k, part) in out.chunks_mut(chunk).enumerate() {
                let f = &f;
                s.spawn(move || {
                    for (j, v) in part.iter_mut().enumerate() {
                        *v = f(k * chunk + j);
                    }
                });
            }
        });
    }

    /// A field smoothed over about `radius` blocks (repeated averaging with the 4 neighbours)
    /// among the cells where `inside` holds; the others are left as they are and don't take part.
    pub fn smooth(&self, v: &[f32], radius: f64, inside: impl Fn(usize) -> bool + Sync) -> Vec<f32> {
        // Each pass spreads values by a variance of a cell² (half to the neighbours).
        let passes = ((radius / self.cell) * (radius / self.cell)).ceil() as usize;
        let mut a = v.to_vec();
        let mut b = vec![0.0f32; v.len()];
        for _ in 0..passes {
            self.field_into(&mut b, |i| {
                if !inside(i) {
                    return a[i];
                }
                let (mut sum, mut count) = (0.0, 0);
                for d in [0, 2, 4, 6] {
                    if let Some(n) = self.neighbour(i, d).filter(|&n| inside(n)) {
                        sum += a[n];
                        count += 1;
                    }
                }
                if count == 0 { a[i] } else { 0.5 * a[i] + 0.5 * sum / count as f32 }
            });
            std::mem::swap(&mut a, &mut b);
        }
        a
    }

    /// Grows regions from seeds in order of cost (Dijkstra): each cell joins the region that
    /// reaches it most cheaply. A step into a cell costs its length (in blocks) times
    /// `cost(cell, region)`. Growth stops at `max_cost`, or once `limit` cells are claimed.
    pub fn grow(
        &self,
        seeds: impl IntoIterator<Item = (usize, u32)>,
        max_cost: f32,
        limit: usize,
        cost: impl Fn(usize, u32) -> f32,
    ) -> Growth {
        let mut g = Growth { region: vec![NONE; self.len()], cost: vec![f32::INFINITY; self.len()] };
        let mut heap = BinaryHeap::new();
        for (cell, region) in seeds {
            if g.cost[cell] > 0.0 {
                g.cost[cell] = 0.0;
                heap.push(Reverse((0u32, cell as u32, region)));
            }
        }
        let mut claimed = 0;
        while let Some(Reverse((bits, cell, region))) = heap.pop() {
            let (cell, c) = (cell as usize, f32::from_bits(bits));
            if g.region[cell] != NONE || c > g.cost[cell] {
                continue;
            }
            g.region[cell] = region;
            claimed += 1;
            if claimed >= limit {
                break;
            }
            for (d, n) in self.neighbours(cell) {
                if g.region[n] != NONE {
                    continue;
                }
                let nc = c + STEP[d] * self.cell as f32 * cost(n, region);
                if nc < g.cost[n] && nc <= max_cost {
                    g.cost[n] = nc;
                    // Costs are non-negative, so their bits sort like the values.
                    heap.push(Reverse((nc.to_bits(), n as u32, region)));
                }
            }
        }
        for (r, c) in g.region.iter().zip(g.cost.iter_mut()) {
            if *r == NONE {
                *c = f32::INFINITY;
            }
        }
        g
    }
}

/// No region.
pub(super) const NONE: u32 = u32::MAX;

/// The result of [`Grid::grow`].
pub(super) struct Growth {
    /// Each cell's region, or [`NONE`].
    pub region: Vec<u32>,
    /// The cost at which it was reached (infinite if unclaimed).
    pub cost: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbours_wrap_and_growth_is_by_distance() {
        let grid = Grid::new(WorldShape::new(8, 4).unwrap(), 32).unwrap();
        let corner = grid.index(0, 0);
        let n: Vec<_> = grid.neighbours(corner).map(|(_, n)| grid.xy(n)).collect();
        assert_eq!(n, vec![(1, 0), (1, 1), (0, 1), (7, 1), (7, 0)]);
        assert_eq!(grid.delta(grid.index(7, 0), grid.index(1, 2)), (2.0, 2.0));
        let g = grid.grow([(grid.index(0, 1), 0), (grid.index(4, 1), 1)], f32::INFINITY, usize::MAX, |_, _| 1.0);
        assert_eq!(g.region[grid.index(7, 1)], 0);
        assert_eq!(g.region[grid.index(5, 3)], 1);
        assert_eq!(g.cost[grid.index(2, 1)], 2.0 * 32.0);
        let limited = grid.grow([(0, 0)], 1.5 * 32.0, usize::MAX, |_, _| 1.0);
        assert_eq!(limited.region.iter().filter(|&&r| r == 0).count(), 6, "the seed, three sides and two diagonals");
    }
}
