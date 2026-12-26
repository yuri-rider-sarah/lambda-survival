//! What the passes know about the world without reading blocks: the planet's data refined to
//! block resolution. Passes ask the model ("what is this column like?") rather than other
//! chunks' blocks, which keeps generation independent of order.
//!
//! - `relief`: the ground's height, interpolated smoothly between the planet's cells, with
//!   detail below their size; `cliffs`: rock outcrops on steep ground.
//! - `cover`: what covers the ground (soil, sand, bare rock …).
//! - `deposits`: ores in the soil, sediment and river gravel.
//! - `water`: rivers (channels carved along the planet's river courses) and lakes.
//!
//! Everything here is a pure function of the planet and the position, computed with exact
//! arithmetic or `libm`, so chunks generate identically everywhere.

mod cliffs;
mod cover;
mod deposits;
mod relief;
mod water;

use crate::GenParams;
use crate::noise::Fbm2;
use crate::planet::{CELL_SIZE, Cell, Planet, Soil, courses};
use crate::rng::Stream;
use crate::rock::{ChunkStrata, ColumnStrata, Fill, Fissured, Ground, Strata, Surface};
use lambda_world::ChunkPos;
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use std::sync::Arc;

pub(crate) use cover::{BARE_SLOPE, Cover, Material};
pub(crate) use deposits::{Deposit, Lens};
pub(crate) use water::SEA_LEVEL;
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
/// Wavelength of the independent noise that varies beach height and inland reach, in blocks.
const BEACH_WAVELENGTH: f64 = 64.0;
/// Minimum sea share required for dry coastal ground to count as a beach.
const BEACH_SEAWARD: f64 = 0.2;
/// Land by the sea up to this height (metres) is beach, varying by ±[`BEACH_VARIATION`].
const BEACH_HEIGHT: f64 = 2.0;
const BEACH_VARIATION: f64 = 1.5;

/// What one block column is like.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Column {
    /// The ground's top: ground blocks are those with `z < ground`.
    pub ground: i32,
    /// Water fills the blocks from the ground up to below this (none if it isn't above the
    /// ground).
    pub water: i32,
    pub body: Water,
    pub soil: Soil,
    /// Thickness of loose sediment (alluvium) under the soil, in blocks.
    pub sediment: i32,
    /// Steepness of the ground at block scale (rise over run): its relief's, detail and
    /// outcrops included, or the valley walls' where a river reshaped it; 0 under water.
    pub steepness: f32,
    /// In a river's valley, where the ground was brought down to the river.
    pub riverside: bool,
    /// Above the treeline: too cold in summer for trees.
    pub alpine: bool,
    /// A beach: low ground by the sea.
    pub beach: bool,
    /// By or under a closed lake, whose water leaves its salt behind.
    pub salt: bool,
    /// A deposit in the soil or sediment.
    pub lens: Option<Lens>,
    /// In a polar ice wall.
    pub polar: bool,
}

pub(crate) struct Model {
    params: GenParams,
    planet: Arc<Planet>,
    detail: relief::Detail,
    strata: Strata,
    cliffs: cliffs::Cliffs,
    wander: (Fbm2, Fbm2),
    blend: Fbm2,
    beach: Fbm2,
    deposits: deposits::Deposits,
}

impl Model {
    pub fn new(params: GenParams, planet: Arc<Planet>) -> Self {
        let stream = Stream::new(params.seed, "terrain");
        let wander = |name| Fbm2::new(stream.child(name), params.shape, BOUNDARY_WAVELENGTH, BOUNDARY_OCTAVES, 0.5);
        Model {
            params,
            detail: relief::Detail::new(params, &stream),
            strata: Strata::new(params),
            cliffs: cliffs::Cliffs::new(params, &stream),
            wander: (wander("wander x"), wander("wander y")),
            blend: Fbm2::new(stream.child("blend"), params.shape, BLEND_WAVELENGTH, 3, 0.5),
            beach: Fbm2::new(stream.child("beach"), params.shape, BEACH_WAVELENGTH, 2, 0.5),
            deposits: deposits::Deposits::new(params, &stream),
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

    /// The columns from `(x0, y0)` up to `(x1, y1)` (blocks, the end excluded; X needn't be
    /// canonical, but the columns asked of the area must use the same frame), with the planet
    /// cells and river courses they need read once: far cheaper per column than
    /// [`column`](Self::column) for many columns.
    pub fn area(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Area<'_> {
        assert!(x0 < x1 && y0 < y1, "empty or inverted area ({x0}, {y0})..({x1}, {y1})");
        Area { model: self, patch: self.patch(x0, y0, x1, y1) }
    }

    /// The planet's cells and river courses the columns from `(x0, y0)` up to `(x1, y1)`
    /// (blocks, the end excluded) need.
    fn patch(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Patch {
        let south = self.params.shape.min_block_y() as i64;
        let (bx0, by0, bx1, by1) = (x0 as i64, y0 as i64 - south, x1 as i64 - 1, y1 as i64 - 1 - south);
        let reads = |lo: i64, hi: i64| {
            let (a, b) = water::cells_read(lo, hi);
            let (c, d) = own_cells_read(lo, hi);
            (a.min(c), b.max(d))
        };
        let ((cx0, cx1), (cy0, cy1)) = (reads(bx0, bx1), reads(by0, by1));
        let (w, h) = (cx1 - cx0 + 1, cy1 - cy0 + 1);
        let (_, planet_h) = self.planet.size();
        let cells = (0..w * h).map(|k| self.cell(cx0 + k % w, cy0 + k / w)).collect();
        let mut patch =
            Patch { x0: cx0, y0: cy0, w, h, planet_h: planet_h as i64, cells, rivers: water::Nearby::default() };
        patch.rivers =
            water::Nearby::around(bx0, by0, bx1, by1, &|cx, cy| courses(cx, cy, &|x, y| patch.cell_opt(x, y)));
        patch
    }

    /// The planet cell at cell coordinates, wrapping in X and clamped at the walls.
    fn cell(&self, cx: i64, cy: i64) -> Cell {
        let (w, h) = self.planet.size();
        self.planet.cell(cx.rem_euclid(w as i64) as usize, cy.clamp(0, h as i64 - 1) as usize)
    }

    /// What a column is like, from the planet's cells and river courses around it.
    fn column_from(&self, x: i32, y: i32, patch: &Patch) -> Column {
        let shape = self.params.shape;
        let (fx, fy) = (x as f64 + 0.5, (y - shape.min_block_y()) as f64 + 0.5);
        let (wx, wy) = (x as f64 + 0.5, y as f64 + 0.5);
        let threshold = (0.5 + 0.5 * self.blend.get(wx, wy)).clamp(0.0, 1.0);

        // Fetch the 4×4 surrounding cells once and share references with standing water,
        // relief, and outcrops.
        let size = CELL_SIZE as f64;
        let (gx, gy) = (fx / size - 0.5, fy / size - 0.5);
        let (x0, y0) = (gx.floor(), gy.floor());
        let (tx, ty) = (gx - x0, gy - y0);
        let (ix, iy) = (x0 as i64, y0 as i64);
        let grid4: [[&Cell; 4]; 4] =
            std::array::from_fn(|j| std::array::from_fn(|i| patch.cell(ix + i as i64 - 1, iy + j as i64 - 1)));
        let inner = [grid4[1][1], grid4[1][2], grid4[2][1], grid4[2][2]];
        let weights = bilinear(tx, ty);
        let rocks = std::array::from_fn(|i| (inner[i].rock, weights[i]));

        // Rock and soil from the cells around, blended irregularly at a wandering position.
        let jx = fx + BOUNDARY_WANDER * self.wander.0.get(wx, wy);
        let jy = fy + BOUNDARY_WANDER * self.wander.1.get(wx, wy);
        let cell = blended(jx, jy, threshold, patch);

        let rivers = patch.rivers.local(fx, fy);
        let detail = rivers.detail();
        let standing = water::Standing::near(inner, tx, ty);
        let waterline = standing.waterline();
        let relief = relief::Relief::at(&grid4, (tx, ty), &self.detail, detail, (x, y), waterline);
        // (World coordinates: geology and bedding aren't read from the patch.)
        let rock = cliffs::Rocks { strata: &self.strata, map: self.planet.geology(), provinces: rocks };
        let (height, gradient) = self.cliffs.apply(&relief, &rock, (wx, wy), detail, waterline);
        let steepness = libm::sqrt(gradient[0] * gradient[0] + gradient[1] * gradient[1]);

        let polar = y < shape.min_block_y() + POLAR_WALL_WIDTH || y >= shape.max_block_y() - POLAR_WALL_WIDTH;
        let water = water::at((height, steepness), threshold, standing, &rivers);
        let ground = (water.ground.round() as i32).clamp(MIN_Z + HEIGHT_MARGIN, MAX_Z - HEIGHT_MARGIN);
        let wet = water.level > ground;
        let steepness = if wet { 0.0 } else { water.steepness };
        let beach_height = BEACH_HEIGHT + BEACH_VARIATION * self.beach.get(wx, wy);
        let beach = !wet && water.seaward > BEACH_SEAWARD && (ground as f64) <= beach_height;
        let mut column = Column {
            ground,
            water: if wet { water.level } else { ground },
            body: if wet { water.body } else { Water::None },
            soil: if wet { Soil::None } else { cell.soil },
            sediment: if steepness > BARE_SLOPE { 0 } else { relief.sediment.round() as i32 },
            steepness: steepness as f32,
            riverside: !wet && water.riverside,
            alpine: cell.above_treeline(ground as f64),
            beach,
            salt: inner.iter().any(|c| c.salt),
            lens: None,
            polar,
        };
        column.lens = self.deposits.at(&column, &std::array::from_fn(|i| (inner[i], weights[i])), (wx, wy));
        column
    }
}

/// Columns read together (see [`Model::area`]).
pub(crate) struct Area<'a> {
    model: &'a Model,
    patch: Patch,
}

impl Area<'_> {
    pub fn params(&self) -> GenParams {
        self.model.params
    }

    /// What the rock of a column of the world is like.
    pub fn column_strata(&self, x: i32, y: i32) -> ColumnStrata {
        self.model.strata.column(self.model.planet.geology(), x as f64 + 0.5, y as f64 + 0.5)
    }

    /// The rock of chunk `pos`, from height `bottom` up to below `top`.
    pub fn chunk_strata(&self, pos: ChunkPos, bottom: i32, top: i32) -> ChunkStrata<'_> {
        let o = pos.origin(0);
        ChunkStrata::new(&self.model.strata, self.model.planet.geology(), (o.x, o.y), (bottom, top))
    }

    /// What the ground is like at one place of a column (which [`chunk_strata`](Self::chunk_strata) gives far
    /// more cheaply for many).
    pub fn ground(&self, column: &ColumnStrata, at: (i32, i32, i32), loose: bool) -> Ground {
        self.model.strata.at(self.model.planet.geology(), column, at, loose)
    }

    /// What fissures there are along the faults near a column whose surface is like this.
    pub fn fissured(&self, x: i32, y: i32, surface: Surface) -> Fissured {
        self.model.strata.fissured(x, y, surface)
    }

    /// What a fault left at a place, if one passes near: then `column` gives its column's fissures.
    pub fn fissure(&self, at: (i32, i32, i32), column: impl FnOnce() -> Fissured) -> Option<Fill> {
        self.model.strata.fissure_at(self.model.planet.geology(), at, column)
    }

    /// What a column of the area is like.
    pub fn column(&self, x: i32, y: i32) -> Column {
        self.model.column_from(x, y, &self.patch)
    }

    /// Every column of chunk `pos`, row by row.
    pub fn chunk_columns(&self, pos: ChunkPos) -> Vec<Column> {
        let o = pos.origin(0);
        (0..CHUNK_SIZE)
            .flat_map(|ly| (0..CHUNK_SIZE).map(move |lx| (lx, ly)))
            .map(|(lx, ly)| self.column(o.x + lx, o.y + ly))
            .collect()
    }
}

/// The planet's cells and river courses around a rectangle of block columns, read once: all
/// that the columns in it need.
struct Patch {
    x0: i64,
    y0: i64,
    w: i64,
    h: i64,
    /// Number of valid planet cell rows (`0..planet_h`), so rivers never mirror across walls.
    planet_h: i64,
    cells: Vec<Cell>,
    rivers: water::Nearby,
}

impl Patch {
    #[inline]
    fn cell(&self, cx: i64, cy: i64) -> &Cell {
        let (dx, dy) = (cx - self.x0, cy - self.y0);
        assert!((0..self.w).contains(&dx) && (0..self.h).contains(&dy), "cell {cx}, {cy} outside the patch");
        &self.cells[(dy * self.w + dx) as usize]
    }

    /// Like [`cell`](Self::cell), but returns `None` outside the planet's north/south walls so
    /// river courses do not fabricate ghost reflections past the poles.
    #[inline]
    fn cell_opt(&self, cx: i64, cy: i64) -> Option<Cell> {
        (0..self.planet_h).contains(&cy).then(|| *self.cell(cx, cy))
    }
}

fn own_cells_read(lo: i64, hi: i64) -> (i64, i64) {
    let cell = |v: f64| (v / CELL_SIZE as f64).floor() as i64;
    let reach = (BOUNDARY_WANDER / CELL_SIZE as f64).ceil() + 2.0;
    (cell(lo as f64) - reach as i64, cell(hi as f64) + reach as i64)
}

/// The shares of four cells (south-west, south-east, north-west, north-east) at a position
/// between their centres.
fn bilinear(tx: f64, ty: f64) -> [f64; 4] {
    [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty]
}

/// The cell whose share of the bilinear interpolation at `(fx, fy)` covers `threshold` (0–1),
/// counting the four cells around in a fixed order.
fn blended(fx: f64, fy: f64, threshold: f64, patch: &Patch) -> &Cell {
    let size = CELL_SIZE as f64;
    let (gx, gy) = (fx / size - 0.5, fy / size - 0.5);
    let (x0, y0) = (gx.floor(), gy.floor());
    let (tx, ty) = (gx - x0, gy - y0);
    let weights = bilinear(tx, ty);
    let mut total = 0.0;
    let mut k = 3;
    for (i, w) in weights.iter().enumerate() {
        total += w;
        if threshold < total {
            k = i;
            break;
        }
    }
    patch.cell(x0 as i64 + (k & 1) as i64, y0 as i64 + (k >> 1) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    #[test]
    fn a_chunks_columns_are_the_columns_one_by_one() {
        let params = GenParams { seed: 5, shape: WorldShape::new(128, 64).unwrap() };
        let model = Model::new(params, Arc::new(Planet::simulate(params).unwrap()));
        for pos in [ChunkPos::new(0, 0), ChunkPos::new(127, -32), ChunkPos::new(40, 10)] {
            let origin = pos.origin(0);
            let columns =
                model.area(origin.x, origin.y, origin.x + CHUNK_SIZE, origin.y + CHUNK_SIZE).chunk_columns(pos);
            for (k, c) in columns.iter().enumerate() {
                let (x, y) = (origin.x + k as i32 % CHUNK_SIZE, origin.y + k as i32 / CHUNK_SIZE);
                assert_eq!(*c, model.column(x, y), "{x}, {y}");
            }
        }
    }
}
