//! Pictures of the map, as RGB pixels, north up: of an area at any scale, or of the whole
//! world, one pixel per planet cell.
//!
//! The blocks layer, and zoomed in far enough the elevation and water layers, show the surface
//! exactly as the game generates it (top blocks, river channels, lakes, the terrain's detail),
//! from the generator.

use crate::Loaded;
use crate::layer::{self, Layer};
use lambda_worldgen::Water;
use lambda_worldgen::planet::CELL_SIZE;

/// Zoomed in to this many blocks per pixel or fewer, the elevation and water layers show the
/// generated surface rather than the planet's cells.
pub const SURFACE_SCALE: f64 = 8.0;
/// At this many blocks per pixel or fewer, rivers' own channels show on the surface, so they
/// needn't be drawn over it.
pub const CHANNEL_SCALE: f64 = 2.0;

/// Whether rivers are drawn over a layer at a scale (blocks per pixel).
pub fn draws_rivers(layer: Layer, scale: f64) -> bool {
    layer.shows_rivers() && !(shows_surface(layer, scale) && scale <= CHANNEL_SCALE)
}

/// Colour of the generated surface's sea, and how much darker it gets with depth at most.
const SEA: [u8; 3] = [40, 90, 170];
const SEA_DARKENING: i32 = 30;
/// Water over a block: how much of the water's colour it takes at the surface, more per block
/// of depth, and at most.
const WATER_CLEAR: f32 = 0.45;
const WATER_PER_BLOCK: f32 = 0.06;
const WATER_OPAQUE: f32 = 0.9;
/// Colour of the polar walls.
const POLAR: [u8; 3] = [235, 240, 250];

/// Whether a layer at a scale (blocks per pixel) shows the generated surface.
pub fn shows_surface(layer: Layer, scale: f64) -> bool {
    layer == Layer::Blocks || matches!(layer, Layer::Elevation | Layer::Water) && scale <= SURFACE_SCALE
}

/// The whole world, one pixel per cell.
pub fn world(loaded: &Loaded, layer: Layer) -> ([usize; 2], Vec<u8>) {
    let (w, h) = loaded.planet.size();
    let (x0, y0) = loaded.planet.cell_center(0, h - 1);
    ([w, h], area(loaded, layer, [w, h], [x0, y0], CELL_SIZE as f64))
}

/// An area: `size` pixels `scale` blocks apart, the first (north-west) one's centre at `first`.
pub fn area(loaded: &Loaded, layer: Layer, size: [usize; 2], first: [f64; 2], scale: f64) -> Vec<u8> {
    if shows_surface(layer, scale) {
        return surface(loaded, layer, size, first, scale);
    }
    let [w, h] = size;
    parallel_rows(h, w, |row, out| {
        for col in 0..w {
            let (x, y) = (first[0] + col as f64 * scale, first[1] - row as f64 * scale);
            out.extend_from_slice(&layer.color(&loaded.planet, x, y));
        }
    })
}

/// A picture of the generated surface: pixels `spacing` blocks apart, the first (north-west)
/// one's centre at `first`. The blocks layer shows the top blocks, the others the ground's
/// height; both hill-shaded, with water over them.
fn surface(loaded: &Loaded, layer: Layer, [w, h]: [usize; 2], first: [f64; 2], spacing: f64) -> Vec<u8> {
    // With a margin of one pixel, for the shading.
    let stride = w + 2;
    let surfaces = parallel_rows(h + 2, stride, |row, out: &mut Vec<_>| {
        for col in 0..stride {
            let (x, y) = (first[0] + (col as f64 - 1.0) * spacing, first[1] - (row as f64 - 1.0) * spacing);
            out.push(loaded.generator.surface(x.floor() as i32, y.floor() as i32));
        }
    });
    parallel_rows(h, w, |row, out| {
        for col in 0..w {
            let s = surfaces[(row + 1) * stride + col + 1];
            let g = |dc: usize, dr: usize| surfaces[(row + dr) * stride + col + dc].ground as f64;
            let (gx, gy) = ((g(2, 1) - g(0, 1)) / (2.0 * spacing), (g(1, 0) - g(1, 2)) / (2.0 * spacing));
            let depth = s.water - s.ground;
            let c = if s.polar {
                POLAR
            } else if layer == Layer::Blocks {
                let ground = layer::shaded(loaded.block_colors[s.block.index()], gx, gy);
                if depth > 0 { under_water(ground, depth) } else { ground }
            } else if depth > 0 {
                match s.body {
                    // Darker with depth.
                    Water::Sea => SEA.map(|v| v.saturating_sub((depth / 4).min(SEA_DARKENING) as u8)),
                    Water::Lake => layer::LAKE,
                    _ => crate::rivers::COLOR,
                }
            } else {
                layer::shaded(layer::elevation_color(s.ground as f64), gx, gy)
            };
            out.extend_from_slice(&c);
        }
    })
}

/// A colour seen through water `depth` blocks deep.
fn under_water(floor: [u8; 3], depth: i32) -> [u8; 3] {
    let t = (WATER_CLEAR + WATER_PER_BLOCK * depth as f32).min(WATER_OPAQUE);
    std::array::from_fn(|k| (floor[k] as f32 * (1.0 - t) + SEA[k] as f32 * t) as u8)
}

/// Fills rows in parallel: `fill(row, out)` appends one row's values (`width` of them, or
/// their bytes) to `out`.
pub fn parallel_rows<T: Send>(rows: usize, width: usize, fill: impl Fn(usize, &mut Vec<T>) + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let per = rows.div_ceil(threads).max(1);
    let parts: Vec<Vec<T>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..rows)
            .step_by(per)
            .map(|start| {
                let fill = &fill;
                s.spawn(move || {
                    let mut out = Vec::with_capacity(per * width * 3);
                    for row in start..(start + per).min(rows) {
                        fill(row, &mut out);
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("render thread")).collect()
    });
    parts.into_iter().flatten().collect()
}
