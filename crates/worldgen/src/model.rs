//! What the passes know about the world without reading blocks: the planet's data refined to
//! block resolution. Passes ask the model ("what's the ground height here?") rather than other
//! chunks' blocks, which keeps generation independent of order.

use crate::GenParams;
use crate::noise::Fbm2;
use crate::planet::{CELL_SIZE, Planet};
use crate::rng::Stream;
use lambda_world::coords::{MAX_Z, MIN_Z};
use std::sync::Arc;

/// Wavelength of the largest terrain detail below the planet's cells, in blocks.
const DETAIL_WAVELENGTH: f64 = 4.0 * CELL_SIZE as f64;
/// Octaves of the terrain detail.
const DETAIL_OCTAVES: u32 = 4;
/// Amplitude ratio between successive octaves of the terrain detail.
const DETAIL_GAIN: f64 = 0.5;
/// Amplitude of the terrain detail, in metres.
const DETAIL_AMPLITUDE: f64 = 6.0;
/// Width of the polar ice walls, in blocks.
pub(crate) const POLAR_WALL_WIDTH: i32 = 32;
/// Ground heights stay this far inside the world's height range, in blocks.
const HEIGHT_MARGIN: i32 = 64;

pub(crate) struct Model {
    params: GenParams,
    planet: Arc<Planet>,
    detail: Fbm2,
}

impl Model {
    pub fn new(params: GenParams, planet: Arc<Planet>) -> Self {
        let detail = Fbm2::new(
            Stream::new(params.seed, "terrain/detail"),
            params.shape,
            DETAIL_WAVELENGTH,
            DETAIL_OCTAVES,
            DETAIL_GAIN,
        );
        Model { params, planet, detail }
    }

    pub fn params(&self) -> GenParams {
        self.params
    }

    pub fn planet(&self) -> &Planet {
        &self.planet
    }

    /// Height of the ground's top surface at a block column, in metres: ground blocks are the
    /// ones with `z < surface`. Below 0 the ground is under the sea.
    pub fn surface(&self, x: i32, y: i32) -> i32 {
        let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
        let h = self.planet.elevation(fx, fy) + DETAIL_AMPLITUDE * self.detail.get(fx, fy);
        (h.round() as i32).clamp(MIN_Z + HEIGHT_MARGIN, MAX_Z - HEIGHT_MARGIN)
    }

    /// Whether a block Y lies in a polar ice wall.
    pub fn is_polar(&self, y: i32) -> bool {
        let shape = self.params.shape;
        y < shape.min_block_y() + POLAR_WALL_WIDTH || y >= shape.max_block_y() - POLAR_WALL_WIDTH
    }
}
