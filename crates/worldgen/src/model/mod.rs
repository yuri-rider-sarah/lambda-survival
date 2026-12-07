//! What the passes know about the world without reading blocks: the planet's data refined to
//! block resolution. Passes ask the model ("what is this column like?") rather than other
//! chunks' blocks, which keeps generation independent of order.
//!
//! - `relief`: the ground's height, interpolated smoothly between the planet's cells, with
//!   detail below their size.
//! - `water`: rivers (channels carved along the planet's river courses) and lakes.
//!
//! Everything here is a pure function of the planet and the position, computed with exact
//! arithmetic or `libm`, so chunks generate identically everywhere.

mod relief;
mod water;

use crate::GenParams;
use crate::noise::Fbm2;
use crate::planet::{CELL_SIZE, Cell, Planet, Rock, Soil, courses};
use crate::rng::Stream;
use lambda_world::ChunkPos;
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use std::sync::Arc;

pub use water::Water;

/// Width of the polar ice walls, in blocks.
pub(crate) const POLAR_WALL_WIDTH: i32 = 32;
/// Ground heights stay this far inside the world's height range, in blocks.
const HEIGHT_MARGIN: i32 = 64;
/// How far (blocks, either way) the boundaries between cells' rock and soil wander, so that
/// they don't follow the cell grid.
const BOUNDARY_WANDER: f64 = 72.0;
/// Wavelength of the boundaries' wandering, in blocks.
const BOUNDARY_WAVELENGTH: f64 = 256.0;
/// Octaves of the boundaries' wandering, down to a few blocks.
const BOUNDARY_OCTAVES: u32 = 5;
/// Wavelength of the random threshold that blends cells' rock and soil, in blocks.
const BLEND_WAVELENGTH: f64 = 48.0;
/// Land by the sea up to this height (metres) is beach.
const BEACH_HEIGHT: f64 = 2.0;
/// The beaches' height limit varies by this much, either way, in metres.
const BEACH_VARIATION: f64 = 3.0;

/// What one block column is like.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Column {
    /// The ground's top: ground blocks are those with `z < ground`.
    pub ground: i32,
    /// Water fills the blocks from the ground up to below this (none if it isn't above the
    /// ground).
    pub water: i32,
    pub body: Water,
    pub rock: Rock,
    pub soil: Soil,
    /// Thickness of loose sediment (alluvium) under the soil, in blocks.
    pub sediment: i32,
    /// Steepness of the ground at the planet's scale (rise over run).
    pub slope: f32,
    /// A beach: low ground by the sea.
    pub beach: bool,
    /// In a polar ice wall.
    pub polar: bool,
}

impl Column {
    /// Whether water covers the ground.
    pub fn wet(&self) -> bool {
        self.water > self.ground
    }
}

pub(crate) struct Model {
    params: GenParams,
    planet: Arc<Planet>,
    detail: Fbm2,
    wander: (Fbm2, Fbm2),
    blend: Fbm2,
}

impl Model {
    pub fn new(params: GenParams, planet: Arc<Planet>) -> Self {
        let stream = Stream::new(params.seed, "terrain");
        let wander = |name| Fbm2::new(stream.child(name), params.shape, BOUNDARY_WAVELENGTH, BOUNDARY_OCTAVES, 0.5);
        Model {
            params,
            detail: relief::detail_noise(params, &stream),
            wander: (wander("wander x"), wander("wander y")),
            blend: Fbm2::new(stream.child("blend"), params.shape, BLEND_WAVELENGTH, 3, 0.5),
            planet,
        }
    }

    pub fn params(&self) -> GenParams {
        self.params
    }

    pub fn planet(&self) -> &Planet {
        &self.planet
    }

    /// What the column at a block position is like.
    pub fn column(&self, x: i32, y: i32) -> Column {
        self.area(x, y, x + 1, y + 1).column(x, y)
    }

    /// Every column of a chunk, row by row (the same as [`column`](Self::column) gives).
    pub fn columns(&self, pos: ChunkPos) -> Vec<Column> {
        let o = pos.origin(0);
        let area = self.area(o.x, o.y, o.x + CHUNK_SIZE, o.y + CHUNK_SIZE);
        (0..CHUNK_SIZE)
            .flat_map(|ly| (0..CHUNK_SIZE).map(move |lx| (lx, ly)))
            .map(|(lx, ly)| area.column(o.x + lx, o.y + ly))
            .collect()
    }

    /// The columns from `(x0, y0)` up to `(x1, y1)` (blocks, the end excluded; X needn't be
    /// canonical, but the columns asked of the area must use the same frame), with the planet
    /// cells and river courses they need read once: far cheaper per column than
    /// [`column`](Self::column) for many columns.
    pub fn area(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Area<'_> {
        // The columns, in a frame where cell (0, 0)'s corner is the origin.
        let south = self.params.shape.min_block_y() as i64;
        let (bx0, by0, bx1, by1) = (x0 as i64, y0 as i64 - south, x1 as i64 - 1, y1 as i64 - 1 - south);
        // The cells they read: those the river search reads, and their own.
        let reads = |lo: i64, hi: i64| {
            let (a, b) = water::cells_read(lo, hi);
            let (c, d) = own_cells_read(lo, hi);
            (a.min(c), b.max(d))
        };
        let ((cx0, cx1), (cy0, cy1)) = (reads(bx0, bx1), reads(by0, by1));
        let (w, h) = (cx1 - cx0 + 1, cy1 - cy0 + 1);
        let patch = (0..w * h).map(|k| self.cell(cx0 + k % w, cy0 + k / w)).collect();
        let mut area = Area { model: self, x0: cx0, y0: cy0, w, h, patch, rivers: water::Nearby::default() };
        area.rivers = water::Nearby::around(bx0, by0, bx1, by1, &|cx, cy| courses(cx, cy, &|x, y| area.cell(x, y)));
        area
    }

    /// The planet cell at cell coordinates, wrapping in X and clamped at the walls.
    fn cell(&self, cx: i64, cy: i64) -> Cell {
        let (w, h) = self.planet.size();
        self.planet.cell(cx.rem_euclid(w as i64) as usize, cy.clamp(0, h as i64 - 1) as usize)
    }

    /// A column, reading cells (by cell coordinates, not wrapped) through `cells`, near the
    /// river courses `rivers`.
    fn column_from(&self, x: i32, y: i32, cells: &dyn Fn(i64, i64) -> Cell, rivers: &water::Nearby) -> Column {
        let shape = self.params.shape;
        let polar = y < shape.min_block_y() + POLAR_WALL_WIDTH || y >= shape.max_block_y() - POLAR_WALL_WIDTH;
        // Block centres, in a frame where cell (0, 0)'s corner is the origin.
        let (fx, fy) = (x as f64 + 0.5, (y - shape.min_block_y()) as f64 + 0.5);
        let river = rivers.nearest(fx, fy);
        let detail = river.as_ref().map_or(1.0, |r| r.detail());
        let relief = relief::Relief::at(fx, fy, cells, &self.detail, detail, (x, y));
        let (wx, wy) = (x as f64 + 0.5, y as f64 + 0.5);
        let threshold = (0.5 + 0.5 * self.blend.get(wx, wy)).clamp(0.0, 1.0);
        let water = water::at(fx, fy, relief.height, threshold, cells, river.as_ref());
        let ground = (water.ground.round() as i32).clamp(MIN_Z + HEIGHT_MARGIN, MAX_Z - HEIGHT_MARGIN);

        // Rock and soil from the cells around, blended irregularly: at a wandering position,
        // each cell's share of the interpolation against a smooth random threshold, so that
        // boundaries meander instead of following the cell grid.
        let jx = fx + BOUNDARY_WANDER * self.wander.0.get(wx, wy);
        let jy = fy + BOUNDARY_WANDER * self.wander.1.get(wx, wy);
        let c = blended(jx, jy, threshold, cells);
        let wet = water.level > ground;
        let beach =
            !wet && water.seaward > threshold && (ground as f64) <= BEACH_HEIGHT + BEACH_VARIATION * (threshold - 0.5);
        Column {
            ground,
            water: if wet { water.level } else { ground },
            body: if wet { water.body } else { Water::None },
            rock: c.rock,
            soil: if wet { Soil::None } else { c.soil },
            sediment: relief.sediment.round() as i32,
            slope: relief.slope as f32,
            beach,
            polar,
        }
    }
}

/// The planet's cells and river courses around a rectangle of block columns, read once: all
/// that the columns in it need (see [`Model::area`]).
pub(crate) struct Area<'a> {
    model: &'a Model,
    /// The first cell of the patch (cell coordinates from the south wall, X unwrapped) and the
    /// patch's size, in cells.
    x0: i64,
    y0: i64,
    w: i64,
    h: i64,
    patch: Vec<Cell>,
    rivers: water::Nearby,
}

impl Area<'_> {
    /// What a column of the area is like.
    pub fn column(&self, x: i32, y: i32) -> Column {
        self.model.column_from(x, y, &|cx, cy| self.cell(cx, cy), &self.rivers)
    }

    fn cell(&self, cx: i64, cy: i64) -> Cell {
        let (dx, dy) = (cx - self.x0, cy - self.y0);
        // A read outside would take another cell's data: the reach of every reader must be
        // counted in `Model::area`.
        assert!((0..self.w).contains(&dx) && (0..self.h).contains(&dy), "cell {cx}, {cy} outside the area");
        self.patch[(dy * self.w + dx) as usize]
    }
}

/// The cells (the first and the last, along one axis) a column reads itself, for the columns
/// from `lo` to `hi` (blocks, from cell (0, 0)'s corner, both included): the 4 × 4 the relief
/// is interpolated from and the standing water looks at, and the 2 × 2 its rock and soil are
/// blended from at its wandering position.
fn own_cells_read(lo: i64, hi: i64) -> (i64, i64) {
    let cell = |v: f64| (v / CELL_SIZE as f64).floor() as i64;
    // Wandering noise stays within ±1; the blend reads from half a cell back to one ahead.
    let reach = (BOUNDARY_WANDER / CELL_SIZE as f64).ceil() + 2.0;
    (cell(lo as f64) - reach as i64, cell(hi as f64) + reach as i64)
}

/// The cell whose share of the bilinear interpolation at `(fx, fy)` covers `threshold` (0–1),
/// counting the four cells around in a fixed order.
fn blended(fx: f64, fy: f64, threshold: f64, cells: &dyn Fn(i64, i64) -> Cell) -> Cell {
    let size = CELL_SIZE as f64;
    let (gx, gy) = (fx / size - 0.5, fy / size - 0.5);
    let (x0, y0) = (gx.floor(), gy.floor());
    let (tx, ty) = (gx - x0, gy - y0);
    let weights = [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty];
    let mut total = 0.0;
    let mut k = 3;
    for (i, w) in weights.iter().enumerate() {
        total += w;
        if threshold < total {
            k = i;
            break;
        }
    }
    cells(x0 as i64 + (k & 1) as i64, y0 as i64 + (k >> 1) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    #[test]
    fn a_chunks_columns_are_the_columns_one_by_one() {
        let params = GenParams { seed: 5, shape: WorldShape::new(128, 64).unwrap() };
        let model = Model::new(params, Arc::new(Planet::simulate(params).unwrap()));
        // Across the seam, near the south wall, and somewhere inland.
        for pos in [ChunkPos::new(0, 0), ChunkPos::new(127, -32), ChunkPos::new(40, 10)] {
            let origin = pos.origin(0);
            let columns = model.columns(pos);
            for (k, c) in columns.iter().enumerate() {
                let (x, y) = (origin.x + k as i32 % CHUNK_SIZE, origin.y + k as i32 / CHUNK_SIZE);
                assert_eq!(*c, model.column(x, y), "{x}, {y}");
            }
        }
    }
}
