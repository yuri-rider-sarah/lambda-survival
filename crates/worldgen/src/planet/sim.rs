//! The planet simulation.
//!
//! Placeholder until milestone 6b: elevation is fractal noise. The real simulation (tectonics,
//! climate, erosion, drainage, soils, ore provinces) replaces it.

use crate::GenParams;
use crate::noise::Fbm2;
use crate::rng::Stream;

/// Wavelength of the largest landforms (continents), in blocks.
const CONTINENT_WAVELENGTH: f64 = 4096.0;
/// Octaves of the elevation noise, from continents down to a few cells.
const OCTAVES: u32 = 7;
/// Amplitude ratio between successive octaves.
const GAIN: f64 = 0.5;
/// Elevation at noise 0, in metres: a little below sea level, so about half is sea.
const BASE_ELEVATION: f64 = -20.0;
/// Elevation per unit of noise, in metres.
const RELIEF: f64 = 900.0;
/// Bounds of the elevation, in metres, inside the world's height range.
const ELEVATION_RANGE: (f64, f64) = (-400.0, 900.0);

/// Elevation of each cell centre, in metres, row-major from the south-west.
pub(super) fn elevation(params: GenParams, width: usize, height: usize) -> Vec<f32> {
    let noise =
        Fbm2::new(Stream::new(params.seed, "planet/elevation"), params.shape, CONTINENT_WAVELENGTH, OCTAVES, GAIN);
    let mut out = Vec::with_capacity(width * height);
    for cy in 0..height {
        for cx in 0..width {
            let (x, y) = super::cell_center(params.shape, cx, cy);
            let e = BASE_ELEVATION + RELIEF * noise.get(x, y);
            out.push(e.clamp(ELEVATION_RANGE.0, ELEVATION_RANGE.1) as f32);
        }
    }
    out
}
