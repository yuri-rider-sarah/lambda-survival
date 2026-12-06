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
//! - `grid`: the cell grid and the algorithms the stages share.
//! - `codec`: the stored format.

mod cell;
mod climate;
mod codec;
mod course;
mod drainage;
mod erosion;
mod flow;
mod grid;
mod layers;
mod ores;
mod sim;
mod soils;
mod tectonics;

pub use cell::{Cell, Ores, Rock, Soil};
pub use codec::PlanetError;
pub(crate) use course::course;
pub use course::{COURSE_PIECES, Course};

use crate::GenParams;
use lambda_world::WorldShape;
use layers::Layers;

/// Edge length of a planet cell, in blocks. The planet grid of the default world is
/// 2048 × 1024 cells.
pub const CELL_SIZE: i32 = 32;

/// Whole-world data, one value per cell and layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Planet {
    shape: WorldShape,
    /// Cells around the world (X).
    width: usize,
    /// Cells from the south wall to the north wall (Y).
    height: usize,
    layers: Layers,
}

impl Planet {
    /// Runs the planet simulation for a new world.
    pub fn simulate(params: GenParams) -> Result<Self, PlanetError> {
        let (width, height) = grid_size(params.shape)?;
        Ok(sim::simulate(params, grid::Grid::new(params.shape, width, height)))
    }

    pub fn shape(&self) -> WorldShape {
        self.shape
    }

    /// Grid size in cells: around the world, and from pole to pole.
    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// World position (blocks) of a cell's centre.
    pub fn cell_center(&self, cx: usize, cy: usize) -> (f64, f64) {
        cell_center(self.shape, cx, cy)
    }

    /// Everything about one cell.
    pub fn cell(&self, cx: usize, cy: usize) -> Cell {
        self.layers.cell(cy * self.width + cx)
    }

    /// The cell containing a world position (wrapping in X, clamped at the walls).
    pub fn cell_at(&self, x: f64, y: f64) -> (usize, usize) {
        let cx = (x / CELL_SIZE as f64).floor() as i64;
        let cy = ((y - self.shape.min_block_y() as f64) / CELL_SIZE as f64).floor() as i64;
        (cx.rem_euclid(self.width as i64) as usize, cy.clamp(0, self.height as i64 - 1) as usize)
    }

    /// Elevation at a world position, in metres: interpolated between cell centres (wrapping
    /// in X, clamped at the walls).
    pub fn elevation(&self, x: f64, y: f64) -> f64 {
        let fx = x / CELL_SIZE as f64 - 0.5;
        let fy = (y - self.shape.min_block_y() as f64) / CELL_SIZE as f64 - 0.5;
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let w = self.width as i64;
        let col = |i: i64| (x0 as i64 + i).rem_euclid(w) as usize;
        let row = |j: i64| (y0 as i64 + j).clamp(0, self.height as i64 - 1) as usize;
        let at = |i, j| self.layers.elevation(row(j) * self.width + col(i)) as f64;
        let a = at(0, 0) + (at(1, 0) - at(0, 0)) * tx;
        let b = at(0, 1) + (at(1, 1) - at(0, 1)) * tx;
        a + (b - a) * ty
    }
}

fn grid_size(shape: WorldShape) -> Result<(usize, usize), PlanetError> {
    let (w, h) = (shape.circumference_blocks(), shape.max_block_y() - shape.min_block_y());
    if w % CELL_SIZE != 0 || h % CELL_SIZE != 0 {
        return Err(PlanetError::Shape);
    }
    Ok(((w / CELL_SIZE) as usize, (h / CELL_SIZE) as usize))
}

fn cell_center(shape: WorldShape, cx: usize, cy: usize) -> (f64, f64) {
    let half = CELL_SIZE as f64 / 2.0;
    (cx as f64 * CELL_SIZE as f64 + half, shape.min_block_y() as f64 + cy as f64 * CELL_SIZE as f64 + half)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_and_wraps() {
        let shape = WorldShape::new(4, 2).unwrap();
        let planet = Planet::simulate(GenParams { seed: 3, shape }).unwrap();
        let (w, h) = planet.size();
        assert_eq!((w, h), (4, 2));
        let (x, y) = planet.cell_center(1, 1);
        assert_eq!(planet.elevation(x, y), planet.cell(1, 1).elevation as f64);
        // Halfway between the last and the first column, across the seam.
        let (x, y) = planet.cell_center(3, 0);
        let mid = (planet.cell(3, 0).elevation as f64 + planet.cell(0, 0).elevation as f64) / 2.0;
        assert!((planet.elevation(x + CELL_SIZE as f64 / 2.0, y) - mid).abs() < 1e-4);
        assert!((planet.elevation(x - shape.circumference_blocks() as f64, y) - planet.elevation(x, y)).abs() < 1e-9);
    }
}
