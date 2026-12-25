//! Continental crust: continents assembled from terranes, and small continental fragments
//! (microcontinents) in the oceans.

use super::super::grid::{Grid, NONE};
use crate::rng::{Rng, Stream};

/// Share of the surface on continental crust, shelves included (Earth: about 40 %).
const CONTINENTAL_FRACTION: f64 = 0.4;
/// Average area of a continent, in blocks².
const CONTINENT_AREA: f64 = 6_000.0 * 6_000.0;
/// Range of a continent's size, as a factor on the radius of [`CONTINENT_AREA`]'s circle.
const CONTINENT_SIZE: (f64, f64) = (0.7, 1.3);
/// Microcontinents per continent, on average (Earth has a few dozen fragments: Madagascar,
/// New Zealand, the Seychelles bank …).
const MICROCONTINENTS: f64 = 0.8;
/// Range of a microcontinent's size, as a factor on a continent's radius.
const MICROCONTINENT_SIZE: (f64, f64) = (0.15, 0.3);
/// Range of a continent's elongation (the ratio of its length to its width), and of a
/// microcontinent's (they are mostly slivers).
const CONTINENT_ASPECT: (f64, f64) = (1.0, 2.0);
const MICROCONTINENT_ASPECT: (f64, f64) = (1.5, 4.0);
/// Continents' centres are the best of this many random candidates (the farthest from the
/// others), which keeps them apart.
const CENTRE_CANDIDATES: u32 = 8;
/// Most terranes a continent is assembled from.
const MAX_TERRANES: u32 = 5;
/// Range of a terrane's size (as a factor on its continent's radius) and of its elongation:
/// each has an outline of its own, so a continent of several has peninsulas and bays.
const TERRANE_SIZE: (f64, f64) = (0.45, 0.8);
const TERRANE_ASPECT: (f64, f64) = (1.5, 3.5);
/// How far from its continent's centre a terrane's seed may lie, as a share of its radius.
const TERRANE_SPREAD: f64 = 0.6;
/// Seeds keep this share of the half-span away from the walls.
const SEED_LATITUDE_LIMIT: f64 = 0.8;
/// Range of the factor on a region's growth speed (bigger and smaller plates and terranes).
pub(super) const GROWTH_SPEED: (f64, f64) = (0.6, 1.4);
/// How much irregularity bends continents' edges: growth costs vary by `e^(±this)`.
const COAST_ROUGHNESS: f64 = 3.0;

/// Height an old mountain belt had when young, in metres.
pub(super) const OLD_OROGEN_HEIGHT: f32 = 500.0;
/// Ages of old collisions, in millions of years.
const OLD_OROGEN_AGE: (f64, f64) = (150.0, 1200.0);
/// Time over which an old belt's relief wears down by a factor e, in millions of years.
const OLD_OROGEN_DECAY: f64 = 350.0;

/// Continental crust and its terranes.
pub(super) struct Crust {
    pub continental: Vec<bool>,
    /// Each cell's terrane, or `NONE` under the oceans.
    pub terrane: Vec<u32>,
    /// Each continent's centre (microcontinents' aren't included).
    pub centres: Vec<usize>,
    /// Whether a cell is on a microcontinent.
    pub micro: Vec<bool>,
}

impl Crust {
    /// `roughness`: noise (about −1 to 1) that bends the continents' edges.
    pub fn new(grid: &Grid, stream: &Stream, roughness: &[f32]) -> Self {
        let area = grid.len() as f64 * grid.area();
        let continents = (area * CONTINENTAL_FRACTION / CONTINENT_AREA).round().max(1.0) as u32;
        let micro = (continents as f64 * MICROCONTINENTS).round() as u32;
        let mut centres: Vec<usize> = Vec::new();
        // Per terrane: its seed, growth speed, and its outline's centre, axis (a unit vector)
        // and half-length and half-width along and across it (cells).
        let mut terranes = Vec::new();
        for k in 0..continents + micro {
            let small = k >= continents;
            let mut rng = stream.child(if small { "microcontinent" } else { "continent" }).rng2(k as i64, 0);
            // The best of a few candidates: the farthest from the continents placed so far.
            let spread = |c: usize| {
                centres.iter().map(|&o| grid.delta(c, o)).map(|(dx, dy)| (dx * dx + dy * dy) as u64).min().unwrap_or(0)
            };
            let centre = (0..CENTRE_CANDIDATES).map(|_| seed_cell(grid, &mut rng)).max_by_key(|&c| spread(c)).unwrap();
            let size = if small { MICROCONTINENT_SIZE } else { CONTINENT_SIZE };
            let radius = libm::sqrt(CONTINENT_AREA / std::f64::consts::PI) * (size.0 + rng.unit() * (size.1 - size.0));
            let aspect = if small { MICROCONTINENT_ASPECT } else { CONTINENT_ASPECT };
            let aspect = aspect.0 + rng.unit() * (aspect.1 - aspect.0);
            let angle = rng.unit() * std::f64::consts::PI;
            let axis = (libm::cos(angle) as f32, libm::sin(angle) as f32);
            let half =
                ((radius * libm::sqrt(aspect) / grid.cell) as f32, (radius / libm::sqrt(aspect) / grid.cell) as f32);
            if small {
                // A single sliver.
                let speed = GROWTH_SPEED.0 + rng.unit() * (GROWTH_SPEED.1 - GROWTH_SPEED.0);
                terranes.push((centre, speed, centre, axis, half, true));
            }
            for _ in 0..if small { 0 } else { 1 + rng.below(MAX_TERRANES) } {
                // Within the continent's outline, with an outline of its own.
                let (a, b) = ((rng.unit() * 2.0 - 1.0) * TERRANE_SPREAD, (rng.unit() * 2.0 - 1.0) * TERRANE_SPREAD);
                let (along, across) = (a as f32 * half.0, b as f32 * half.1);
                let (dx, dy) = (along * axis.0 - across * axis.1, along * axis.1 + across * axis.0);
                let seed = grid.offset(centre, dx as i32, dy as i32).unwrap_or(centre);
                let speed = GROWTH_SPEED.0 + rng.unit() * (GROWTH_SPEED.1 - GROWTH_SPEED.0);
                let r = radius * (TERRANE_SIZE.0 + rng.unit() * (TERRANE_SIZE.1 - TERRANE_SIZE.0));
                let aspect = TERRANE_ASPECT.0 + rng.unit() * (TERRANE_ASPECT.1 - TERRANE_ASPECT.0);
                let angle = rng.unit() * std::f64::consts::PI;
                let own_axis = (libm::cos(angle) as f32, libm::sin(angle) as f32);
                let own_half =
                    ((r * libm::sqrt(aspect) / grid.cell) as f32, (r / libm::sqrt(aspect) / grid.cell) as f32);
                terranes.push((seed, speed, seed, own_axis, own_half, false));
            }
            if !small {
                centres.push(centre);
            }
        }
        let limit = (grid.len() as f64 * CONTINENTAL_FRACTION) as usize;
        let seeds = terranes.iter().enumerate().map(|(t, &(seed, ..))| (seed, t as u32));
        let g = grid.grow(seeds, f32::INFINITY, limit, |n, t| {
            let (_, speed, centre, axis, half, _) = terranes[t as usize];
            // Growth slows beyond the terrane's outline (an ellipse), keeping continents
            // apart.
            let (dx, dy) = grid.delta(centre, n);
            let (along, across) = ((dx * axis.0 + dy * axis.1) / half.0, (dy * axis.0 - dx * axis.1) / half.1);
            let r = along * along + across * across;
            (libm::exp(COAST_ROUGHNESS * roughness[n] as f64) / speed) as f32 * (1.0 + r * r)
        });
        Crust {
            continental: g.region.iter().map(|&r| r != NONE).collect(),
            micro: g.region.iter().map(|&r| r != NONE && terranes[r as usize].5).collect(),
            terrane: g.region,
            centres,
        }
    }

    /// The relief an old suture between two terranes still has, in metres.
    pub fn suture_relief(&self, stream: &Stream, a: u32, b: u32) -> f32 {
        let (a, b) = (a.min(b), a.max(b));
        let mut rng = stream.child("suture").rng2(a as i64, b as i64);
        let age = OLD_OROGEN_AGE.0 + rng.unit() * (OLD_OROGEN_AGE.1 - OLD_OROGEN_AGE.0);
        OLD_OROGEN_HEIGHT * libm::exp(-age / OLD_OROGEN_DECAY) as f32
    }
}

/// A random seed cell away from the walls.
pub(super) fn seed_cell(grid: &Grid, rng: &mut Rng) -> usize {
    let x = rng.below(grid.w as u32) as usize;
    let margin = (1.0 - SEED_LATITUDE_LIMIT) / 2.0;
    let y = ((margin + rng.unit() * SEED_LATITUDE_LIMIT) * grid.h as f64) as usize;
    grid.index(x, y.min(grid.h - 1))
}
