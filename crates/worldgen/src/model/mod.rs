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
use crate::planet::{CELL_SIZE, Cell, Course, Planet, Rock, Soil, course};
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
        let cells = |cx, cy| self.cell(cx, cy);
        self.column_from(x, y, &cells, &|cx, cy| course(cx, cy, &cells))
    }

    /// Every column of a chunk, row by row (the same as [`column`](Self::column) gives, but
    /// reading each planet cell once).
    pub fn columns(&self, pos: ChunkPos) -> Vec<Column> {
        let origin = pos.origin(0);
        let cell = CELL_SIZE as i64;
        // The cells any column of the chunk reads: the courses of rivers up to two cells away,
        // which read up to two more (the cells after next downstream).
        // (Cell coordinates count from the south wall.)
        let south = self.params.shape.min_block_y() as i64;
        let reach = 2 * water::RIVER_SEARCH;
        let (x0, y0) = ((origin.x as i64).div_euclid(cell) - reach, (origin.y as i64 - south).div_euclid(cell) - reach);
        let span = (CHUNK_SIZE as i64 + cell - 1) / cell + 1 + 2 * reach;
        let patch: Vec<Cell> = (0..span * span).map(|k| self.cell(x0 + k % span, y0 + k / span)).collect();
        let index = |cx: i64, cy: i64| {
            let (dx, dy) = (cx - x0, cy - y0);
            debug_assert!((0..span).contains(&dx) && (0..span).contains(&dy), "outside the patch");
            (dy * span + dx) as usize
        };
        let lookup = |cx: i64, cy: i64| patch[index(cx, cy)];
        // Each course once (those near enough to the chunk's columns).
        let near = |d: i64| (reach - water::RIVER_SEARCH..span - reach + water::RIVER_SEARCH).contains(&d);
        let courses: Vec<Option<Course>> = (0..span * span)
            .map(|k| {
                (near(k % span) && near(k / span)).then(|| course(x0 + k % span, y0 + k / span, &lookup)).flatten()
            })
            .collect();
        (0..CHUNK_SIZE)
            .flat_map(|ly| (0..CHUNK_SIZE).map(move |lx| (lx, ly)))
            .map(|(lx, ly)| self.column_from(origin.x + lx, origin.y + ly, &lookup, &|cx, cy| courses[index(cx, cy)]))
            .collect()
    }

    /// The planet cell at cell coordinates, wrapping in X and clamped at the walls.
    fn cell(&self, cx: i64, cy: i64) -> Cell {
        let (w, h) = self.planet.size();
        self.planet.cell(cx.rem_euclid(w as i64) as usize, cy.clamp(0, h as i64 - 1) as usize)
    }

    /// A column, reading cells and river courses (by cell coordinates, not wrapped) through
    /// `cells` and `courses`.
    fn column_from(&self, x: i32, y: i32, cells: &dyn Fn(i64, i64) -> Cell, courses: &water::Courses) -> Column {
        let shape = self.params.shape;
        let polar = y < shape.min_block_y() + POLAR_WALL_WIDTH || y >= shape.max_block_y() - POLAR_WALL_WIDTH;
        // Block centres, in a frame where cell (0, 0)'s corner is the origin.
        let (fx, fy) = (x as f64 + 0.5, (y - shape.min_block_y()) as f64 + 0.5);
        let relief = relief::Relief::at(fx, fy, cells, &self.detail, (x, y));
        let (wx, wy) = (x as f64 + 0.5, y as f64 + 0.5);
        let threshold = (0.5 + 0.5 * self.blend.get(wx, wy)).clamp(0.0, 1.0);
        let water = water::at(fx, fy, relief.height, threshold, cells, courses);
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
