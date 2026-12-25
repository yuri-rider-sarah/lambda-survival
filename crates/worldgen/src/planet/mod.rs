//! The planet: whole-world data on a grid of cells, simulated once when the world is created
//! and stored with it (`planet.bin`, design doc §7). Chunk generation reads it.
//!
//! Everything here is frozen once a world exists: a change to the simulation or to what it
//! stores is a terrain change (`OLDEST_COMPATIBLE`). The stored data is authoritative, so the
//! simulation itself needn't be bit-identical across platforms; reading it must be.
//!
//! - `sim`: the simulation, in stages: `tectonics`, `climate`, `erosion`, `drainage`, `soils`
//!   and `ores`.
//! - `flow`: where water goes (erosion and drainage share it).
//! - `cell`: what the planet knows about a cell; `layers`: how it is stored.
//! - `course`: rivers' courses as smooth curves.
//! - `geology`: what the crust is built of.
//! - `grid`: the cell grid and the algorithms the stages share.
//! - `codec`: the stored format.

mod cell;
mod climate;
mod coast;
mod codec;
mod course;
mod delta;
mod drainage;
mod erosion;
mod flow;
mod geology;
mod grid;
mod layers;
mod ores;
mod sim;
mod soils;
mod tectonics;

pub use cell::{Cell, Ores, Rock, Soil};
pub use codec::PlanetError;
pub use course::{COURSE_PIECES, Course, MAX_CHANNEL_WIDTH};
pub(crate) use course::{COURSE_READS, MOUTH_REACH, courses};
pub(crate) use geology::Geology;

use crate::GenParams;
use climate::Climate;
use geology::GeologyMap;
use grid::Grid;
use lambda_world::WorldShape;
use layers::Layers;

/// Mountains stand for ones this many times higher (design doc §7, Scale): their peaks of
/// 600–750 m for Earth's high ranges. What height does through the atmosphere (it cools the air)
/// acts on heights scaled by it, so mountains have the climate, and the alpine zones, of the
/// mountains they stand for.
pub(crate) const RELIEF_SCALE: f64 = 5.0;

/// Edge length of a planet cell, in blocks. The planet grid of the default world is
/// 4096 × 2048 cells.
pub const CELL_SIZE: i32 = 16;

/// Whole-world data, one value per cell and layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Planet {
    shape: WorldShape,
    grid: Grid,
    layers: Layers,
    /// The climate, read from the layers.
    climate: Climate,
    geology: GeologyMap,
}

impl Planet {
    /// Runs the planet simulation for a new world.
    pub fn simulate(params: GenParams) -> Result<Self, PlanetError> {
        Ok(sim::simulate(params, planet_grid(params.shape)?))
    }

    /// The planet of a world of `shape` from its layers (which must fit it).
    fn from_layers(shape: WorldShape, layers: Layers, geology: GeologyMap) -> Result<Self, PlanetError> {
        let grid = planet_grid(shape)?;
        let climate_grid = Grid::covering(shape, climate::CLIMATE_CELL);
        layers
            .validate(grid.len(), climate_grid.h, climate_grid.len())
            .map_err(|msg| PlanetError::Corrupt(msg.into()))?;
        Ok(Planet { shape, grid, climate: layers.climate(climate_grid), layers, geology })
    }

    pub fn shape(&self) -> WorldShape {
        self.shape
    }

    /// Grid size in cells: around the world, and from pole to pole.
    pub fn size(&self) -> (usize, usize) {
        (self.grid.w, self.grid.h)
    }

    /// World position (blocks) of a cell's centre.
    pub fn cell_center(&self, cx: usize, cy: usize) -> (f64, f64) {
        self.grid.center(self.grid.index(cx, cy))
    }

    /// Everything about one cell.
    pub fn cell(&self, cx: usize, cy: usize) -> Cell {
        self.layers.cell(self.grid.index(cx, cy), self.cell_center(cx, cy), &self.climate)
    }

    /// What the crust is built of at a world position.
    pub(crate) fn geology(&self, x: f64, y: f64) -> Geology {
        self.geology.at(x, y)
    }

    /// The cell containing a world position (wrapping in X, clamped at the walls).
    pub fn cell_at(&self, x: f64, y: f64) -> (usize, usize) {
        self.grid.xy(self.grid.at((x, y)))
    }

    /// Elevation at a world position, in metres: interpolated between cell centres (wrapping
    /// in X, clamped at the walls).
    pub fn elevation(&self, x: f64, y: f64) -> f64 {
        self.grid.interpolate(x, y, |i| self.layers.elevation(i) as f64)
    }
}

/// The grid the geology is kept on.
fn geology_grid(shape: WorldShape) -> Grid {
    Grid::covering(shape, tectonics::TECTONIC_CELL)
}

/// The planet's grid for a world, if the world is a whole number of cells.
fn planet_grid(shape: WorldShape) -> Result<Grid, PlanetError> {
    Grid::new(shape, CELL_SIZE).ok_or(PlanetError::Shape)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_and_wraps() {
        let shape = WorldShape::new(4, 2).unwrap();
        let planet = Planet::simulate(GenParams { seed: 3, shape }).unwrap();
        let (w, h) = planet.size();
        assert_eq!((w, h), (4 * 32 / CELL_SIZE as usize, 2 * 32 / CELL_SIZE as usize));
        let (x, y) = planet.cell_center(1, 1);
        assert_eq!(planet.elevation(x, y), planet.cell(1, 1).elevation as f64);
        // Halfway between the last and the first column, across the seam.
        let (x, y) = planet.cell_center(w - 1, 0);
        let mid = (planet.cell(w - 1, 0).elevation as f64 + planet.cell(0, 0).elevation as f64) / 2.0;
        assert!((planet.elevation(x + CELL_SIZE as f64 / 2.0, y) - mid).abs() < 1e-4);
        assert!((planet.elevation(x - shape.circumference_blocks() as f64, y) - planet.elevation(x, y)).abs() < 1e-9);
    }
}
