//! Stages 1 and 2 of the planet simulation: plate tectonics, and the elevation the crust
//! stands at (isostasy).
//!
//! A kinematic model: nothing moves, but the plates' motions decide what each boundary does.
//!
//! - **Continents** are assembled from terranes (crustal blocks) grown from seeds around each
//!   continent's centre; where two terranes meet they collided long ago, leaving a worn old
//!   mountain belt (a suture). The rest of the planet is oceanic crust.
//! - **Plates** are grown from their own seeds, independently of the continents, and given
//!   motions. Each boundary converges, diverges or slides, and what it builds depends on the
//!   crust on either side: continents collide into high ranges; oceanic crust subducts under a
//!   trench, with a volcanic arc on the overriding plate; continents rift into grabens;
//!   oceans spread from ridges and deepen with the age of their floor.
//!
//! Sizes are for the default world (65.5 × 32.8 km), whose proportions are about Earth's: it
//! has about as many plates and continents. Landforms are wider than Earth's shrunk by the
//! same factor would be, and lower, so that they fit the world's height range and erosion at
//! real scale can shape them.

use super::Rock;
use super::grid::{Grid, NONE};
use crate::GenParams;
use crate::noise::Fbm2;
use crate::rng::{Rng, Stream};

/// Average area of a plate, in blocks². The default world has about 15, like Earth.
const PLATE_AREA: f64 = 12_000.0 * 12_000.0;
/// Share of the surface on continental crust, shelves included (Earth: about 40 %).
const CONTINENTAL_FRACTION: f64 = 0.4;
/// Average area of a continent, in blocks².
const CONTINENT_AREA: f64 = 12_000.0 * 12_000.0;
/// Range of a continent's size, as a factor on the radius of [`CONTINENT_AREA`]'s circle.
const CONTINENT_SIZE: (f64, f64) = (0.7, 1.3);
/// Continents' centres are the best of this many random candidates (the farthest from the
/// others), which keeps them apart.
const CENTRE_CANDIDATES: u32 = 8;
/// Most terranes a continent is assembled from.
const MAX_TERRANES: u32 = 4;
/// How far from its continent's centre a terrane's seed may lie, as a share of its radius.
const TERRANE_SPREAD: f64 = 0.6;
/// Attempts to seed an oceanic plate in the ocean.
const PLATE_SEED_TRIES: u32 = 20;
/// Seeds keep this share of the half-span away from the walls.
const SEED_LATITUDE_LIMIT: f64 = 0.8;
/// Range of the factor on a region's growth speed (bigger and smaller plates and terranes).
const GROWTH_SPEED: (f64, f64) = (0.6, 1.4);
/// Wavelength of the largest irregularities of coastlines (continents' edges), in blocks.
const COAST_WAVELENGTH: f64 = 4096.0;
/// Octaves of coastline irregularity, down to a few cells.
const COAST_OCTAVES: u32 = 6;
/// How much irregularity bends continents' edges: growth costs vary by `e^(±this)`.
const COAST_ROUGHNESS: f64 = 3.0;
/// Wavelength of the irregularities of plate boundaries, in blocks.
const PLATE_WAVELENGTH: f64 = 6144.0;
/// Octaves of plate boundary irregularity.
const PLATE_OCTAVES: u32 = 4;
/// How much irregularity bends plate boundaries.
const PLATE_ROUGHNESS: f64 = 2.0;

/// Plate speeds, in cm/yr (Earth's range).
const PLATE_SPEED: (f64, f64) = (1.0, 8.0);
/// Continental plates are slower: a plate's speed is reduced by this share of its
/// continental fraction.
const CONTINENTAL_DRAG: f64 = 0.6;
/// Radius over which a boundary's direction is measured, in cells.
const NORMAL_RADIUS: i32 = 5;
/// Plates closing or opening slower than this (cm/yr) slide past each other (transform).
const TRANSFORM_RATE: f64 = 0.8;
/// Convergence or divergence rate (cm/yr) at which a boundary builds half its full relief.
const HALF_RATE: f64 = 3.0;

/// Half-width of a collision belt, on each side of the boundary, in blocks.
const COLLISION_WIDTH: f32 = 3000.0;
/// Height a collision belt adds at its crest, at the fastest convergence, in metres.
const COLLISION_HEIGHT: f32 = 1000.0;
/// Distance of a volcanic arc from its trench, in blocks.
const ARC_DISTANCE: f32 = 1600.0;
/// Width (standard deviation) of a volcanic arc, in blocks.
const ARC_WIDTH: f32 = 600.0;
/// Height an arc adds at its crest, in metres.
const ARC_HEIGHT: f32 = 550.0;
/// Width of a trench (e-folding from the boundary), in blocks.
const TRENCH_WIDTH: f32 = 500.0;
/// Depth a trench adds at the boundary, in metres.
const TRENCH_DEPTH: f32 = 140.0;
/// Half-width of a continental rift's graben, in blocks.
const RIFT_WIDTH: f32 = 700.0;
/// Depth of a rift's graben, in metres.
const RIFT_DEPTH: f32 = 150.0;
/// Height of a rift's uplifted shoulders, in metres.
const RIFT_SHOULDER: f32 = 160.0;
/// Distance of a rift's shoulders from its axis, in graben half-widths.
const RIFT_SHOULDER_DISTANCE: f32 = 1.5;
/// Half-width of an old (sutured) mountain belt, in blocks.
const OLD_OROGEN_WIDTH: f32 = 1800.0;
/// Height an old mountain belt had when young, in metres.
const OLD_OROGEN_HEIGHT: f32 = 700.0;
/// Ages of old collisions, in millions of years.
const OLD_OROGEN_AGE: (f64, f64) = (150.0, 1200.0);
/// Time over which an old belt's relief wears down by a factor e, in millions of years.
const OLD_OROGEN_DECAY: f64 = 350.0;

/// A mountain belt's core (metamorphic rock) is where its relief profile is above this share of
/// its crest's; its flanks (fold belts) down to [`BELT_FLANK`], and beyond, its foreland basins.
const BELT_CORE: f32 = 0.5;
const BELT_FLANK: f32 = 0.15;
/// Volcanic rock covers an arc where its relief profile is above this share of the crest's.
const ARC_VOLCANIC: f32 = 0.25;
/// Continental crust is a shield (bare granite and gneiss) where the cover noise (-1 to 1) is
/// below this, and under platform sediments elsewhere.
const SHIELD_COVER: f32 = -0.1;
/// Wavelength of the pattern of granite batholiths, in blocks.
const PLUTON_WAVELENGTH: f64 = 2500.0;
/// Batholiths are where their noise pattern exceeds this (-1 to 1: higher is rarer).
const PLUTON_THRESHOLD: f32 = 0.3;

/// Depth of the continental shelf's edge, in metres.
const SHELF_BREAK_DEPTH: f32 = 100.0;
/// Average width of the continental shelf, in blocks.
const SHELF_WIDTH: f32 = 1200.0;
/// The shelf's width varies by this factor, either way.
const SHELF_VARIATION: f64 = 0.8;
/// Width of the continental slope, from the shelf's edge down to the ocean floor, in blocks.
const SLOPE_WIDTH: f32 = 900.0;
/// Height of continents' interiors, far from the sea, in metres.
const INTERIOR_HEIGHT: f32 = 260.0;
/// Distance inland over which the land rises to the interior's height (e-folding), in blocks.
const INTERIOR_RISE: f32 = 3500.0;
/// Wavelength of broad swells and basins of the continents (mantle flow), in blocks.
const SWELL_WAVELENGTH: f64 = 10_000.0;
/// Height of the swells, either way, in metres.
const SWELL_HEIGHT: f64 = 140.0;

/// Depth of the ocean floor at a ridge, in metres.
const RIDGE_DEPTH: f32 = -140.0;
/// Real metres per block of planet-wide distance: Earth's circumference over the default
/// world's. Converts distances from ridges into the ocean floor's age.
const GEO_SCALE: f64 = 40_075_000.0 / 65_536.0;
/// The ocean floor subsides as it cools, on Earth by this many metres × √(age in Myr).
const SUBSIDENCE: f64 = 345.0;
/// The world's oceans are shallower than Earth's by this factor.
const OCEAN_DEPTH_SCALE: f64 = 0.065;
/// Floor older than this (Myr) no longer subsides.
const OCEAN_MAX_AGE: f64 = 100.0;

/// What the tectonic stages give the rest of the simulation.
pub(super) struct Tectonics {
    /// Elevation the crust stands at, in metres (before erosion).
    pub elevation: Vec<f32>,
    pub rock: Vec<Rock>,
    /// Each cell's plate (for the map viewer).
    pub plate: Vec<u32>,
}

pub(super) fn simulate(params: GenParams, grid: &Grid) -> Tectonics {
    let stream = Stream::new(params.seed, "planet/tectonics");
    let area = grid.len() as f64 * (super::CELL_SIZE * super::CELL_SIZE) as f64;
    let noise = |name: &str, wavelength, octaves| {
        let n = Fbm2::new(stream.child(name), params.shape, wavelength, octaves, 0.5);
        grid.field(|i| {
            let (x, y) = grid.center(i);
            n.get(x, y) as f32
        })
    };

    let crust = Crust::new(grid, &stream, area, &noise("coast", COAST_WAVELENGTH, COAST_OCTAVES));
    let plates = Plates::new(grid, &stream, area, &noise("plates", PLATE_WAVELENGTH, PLATE_OCTAVES), &crust);
    let b = boundaries(grid, &crust, &plates);

    // Distance fields from each kind of boundary, spreading only within the source's plate.
    let within_plate = |sources: &[(usize, f32)], max: f32| {
        distances(grid, sources, max, |n, source| plates.plate[n] == plates.plate[source])
    };
    let collision = within_plate(&b.collision, COLLISION_WIDTH);
    let arc = within_plate(&b.arc, ARC_DISTANCE + 4.0 * ARC_WIDTH);
    let trench = within_plate(&b.trench, 5.0 * TRENCH_WIDTH);
    let rift = within_plate(&b.rift, 3.0 * RIFT_WIDTH);
    let ridge = within_plate(&b.ridge, f32::INFINITY);

    // Distances from the continents' edges, inside and out.
    let edge: Vec<(usize, f32)> = (0..grid.len())
        .filter(|&i| crust.continental[i] && grid.neighbours(i).any(|(_, n)| !crust.continental[n]))
        .map(|i| (i, 0.0))
        .collect();
    let inland = distances(grid, &edge, f32::INFINITY, |n, _| crust.continental[n]);
    let offshore = distances(grid, &edge, SLOPE_WIDTH, |n, _| !crust.continental[n]);
    // Old belts along the sutures between terranes, with the relief each still has.
    let sutures: Vec<(usize, f32)> = (0..grid.len())
        .filter_map(|i| {
            let t = crust.terrane[i];
            let other = grid.neighbours(i).map(|(_, n)| crust.terrane[n]).find(|&o| o != t && o != NONE)?;
            (t != NONE).then(|| (i, crust.suture_relief(&stream, t, other)))
        })
        .collect();
    let old = distances(grid, &sutures, OLD_OROGEN_WIDTH, |n, _| crust.continental[n]);

    let shelf_noise = noise("shelf", COAST_WAVELENGTH, 3);
    let swell_noise = noise("swell", SWELL_WAVELENGTH, 3);
    let cover_noise = noise("cover", SWELL_WAVELENGTH / 2.0, 3);
    let pluton_noise = noise("plutons", PLUTON_WAVELENGTH, 3);

    let mut elevation = vec![0.0; grid.len()];
    let mut rock = vec![Rock::OceanCrust; grid.len()];
    for i in 0..grid.len() {
        let near_arc = arc[i].map(|(d, _)| d);
        // The crust's own level.
        let mut e = if crust.continental[i] {
            // Active margins have hardly any shelf.
            let active = near_arc.map_or(1.0, |d| (d / ARC_DISTANCE).min(1.0));
            let shelf = SHELF_WIDTH * (1.0 + SHELF_VARIATION as f32 * shelf_noise[i]) * active;
            let d = inland[i].map_or(0.0, |(d, _)| d);
            if d < shelf {
                -SHELF_BREAK_DEPTH * (1.0 - d / shelf.max(1.0))
            } else {
                let rise = 1.0 - libm::expf(-(d - shelf) / INTERIOR_RISE);
                (INTERIOR_HEIGHT + (SWELL_HEIGHT * swell_noise[i] as f64) as f32) * rise
            }
        } else {
            let floor = ridge[i].map_or(ocean_depth(OCEAN_MAX_AGE), |(d, rate)| {
                // Distance (m) over the half-spreading rate (cm/yr), in millions of years.
                ocean_depth(d as f64 * GEO_SCALE / (rate as f64 * 1e4))
            });
            // The continental slope.
            let t = smoothstep(offshore[i].map_or(f32::INFINITY, |(d, _)| d) / SLOPE_WIDTH);
            -SHELF_BREAK_DEPTH + (floor + SHELF_BREAK_DEPTH) * t
        };
        let mut r = if crust.continental[i] {
            if cover_noise[i] < SHIELD_COVER { Rock::Shield } else { Rock::Platform }
        } else {
            Rock::OceanCrust
        };

        if let Some((d, relief)) = old[i] {
            let p = bump(d / OLD_OROGEN_WIDTH);
            e += relief * p;
            if p > BELT_CORE {
                r = Rock::OldOrogen;
            }
        }
        if let Some((d, rate)) = rift[i] {
            let x = d / RIFT_WIDTH;
            e += -RIFT_DEPTH * bump(x) + RIFT_SHOULDER * bump((x - RIFT_SHOULDER_DISTANCE).abs()) * rate;
            if x < 1.0 {
                r = Rock::Rift;
            }
        }
        if let Some((d, rate)) = trench[i] {
            e -= TRENCH_DEPTH * rate * libm::expf(-d / TRENCH_WIDTH);
        }
        if let Some((d, rate)) = arc[i] {
            let x = (d - ARC_DISTANCE) / ARC_WIDTH;
            let p = libm::expf(-0.5 * x * x) * rate;
            e += ARC_HEIGHT * p;
            if p > ARC_VOLCANIC {
                r = Rock::Volcanic;
            }
        }
        if let Some((d, rate)) = collision[i] {
            let p = bump(d / COLLISION_WIDTH);
            e += COLLISION_HEIGHT * rate * p;
            r = if p > BELT_CORE {
                Rock::Metamorphic
            } else if p > BELT_FLANK {
                Rock::FoldBelt
            } else {
                Rock::Basin
            };
        }
        // Granite batholiths: the roots of mountain belts, old and young, and of shields.
        if matches!(r, Rock::Metamorphic | Rock::OldOrogen | Rock::Shield) && pluton_noise[i] > PLUTON_THRESHOLD {
            r = Rock::Granite;
        }
        elevation[i] = e;
        rock[i] = r;
    }
    Tectonics { elevation, rock, plate: plates.plate }
}

/// For every cell, the distance (blocks) to the nearest source and that source's value, if
/// within `max`. Distances are measured through cells where `passable(cell, source's cell)`.
fn distances(
    grid: &Grid,
    sources: &[(usize, f32)],
    max: f32,
    passable: impl Fn(usize, usize) -> bool,
) -> Vec<Option<(f32, f32)>> {
    let seeds = sources.iter().enumerate().map(|(k, &(cell, _))| (cell, k as u32));
    let g =
        grid.grow(seeds, max, usize::MAX, |n, k| if passable(n, sources[k as usize].0) { 1.0 } else { f32::INFINITY });
    g.region.iter().zip(&g.cost).map(|(&r, &d)| (r != NONE).then(|| (d, sources[r as usize].1))).collect()
}

/// Depth of the ocean floor of an age, in metres (half-space cooling).
fn ocean_depth(age_myr: f64) -> f32 {
    RIDGE_DEPTH - (OCEAN_DEPTH_SCALE * SUBSIDENCE * libm::sqrt(age_myr.min(OCEAN_MAX_AGE))) as f32
}

/// A smooth bump: 1 at 0, falling to 0 at 1 (and beyond).
fn bump(x: f32) -> f32 {
    let t = (1.0 - x).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A random seed cell away from the walls.
fn seed_cell(grid: &Grid, rng: &mut Rng) -> usize {
    let x = rng.below(grid.w as u32) as usize;
    let margin = (1.0 - SEED_LATITUDE_LIMIT) / 2.0;
    let y = ((margin + rng.unit() * SEED_LATITUDE_LIMIT) * grid.h as f64) as usize;
    grid.index(x, y.min(grid.h - 1))
}

/// Continental crust and its terranes.
struct Crust {
    continental: Vec<bool>,
    /// Each cell's terrane, or `NONE` under the oceans.
    terrane: Vec<u32>,
    /// Each continent's centre.
    centres: Vec<usize>,
}

impl Crust {
    fn new(grid: &Grid, stream: &Stream, area: f64, roughness: &[f32]) -> Self {
        let continents = (area * CONTINENTAL_FRACTION / CONTINENT_AREA).round().max(1.0) as u32;
        let cell = super::CELL_SIZE as f64;
        let mut centres: Vec<usize> = Vec::new();
        // Per terrane: its seed, growth speed, continent centre and the continent's radius.
        let mut terranes = Vec::new();
        for k in 0..continents {
            let mut rng = stream.child("continent").rng2(k as i64, 0);
            // The best of a few candidates: the farthest from the continents placed so far.
            let spread = |c: usize| {
                centres.iter().map(|&o| grid.delta(c, o)).map(|(dx, dy)| (dx * dx + dy * dy) as u64).min().unwrap_or(0)
            };
            let centre = (0..CENTRE_CANDIDATES).map(|_| seed_cell(grid, &mut rng)).max_by_key(|&c| spread(c)).unwrap();
            centres.push(centre);
            let radius = libm::sqrt(CONTINENT_AREA / std::f64::consts::PI)
                * (CONTINENT_SIZE.0 + rng.unit() * (CONTINENT_SIZE.1 - CONTINENT_SIZE.0));
            for _ in 0..1 + rng.below(MAX_TERRANES) {
                let spread = TERRANE_SPREAD * radius / cell;
                let (dx, dy) = ((rng.unit() * 2.0 - 1.0) * spread, (rng.unit() * 2.0 - 1.0) * spread);
                let seed = grid.offset(centre, dx as i32, dy as i32).unwrap_or(centre);
                let speed = GROWTH_SPEED.0 + rng.unit() * (GROWTH_SPEED.1 - GROWTH_SPEED.0);
                terranes.push((seed, speed, centre, (radius / cell) as f32));
            }
        }
        let limit = (grid.len() as f64 * CONTINENTAL_FRACTION) as usize;
        let seeds = terranes.iter().enumerate().map(|(t, &(seed, ..))| (seed, t as u32));
        let g = grid.grow(seeds, f32::INFINITY, limit, |n, t| {
            let (_, speed, centre, radius) = terranes[t as usize];
            // Growth slows beyond the continent's radius, keeping continents apart.
            let (dx, dy) = grid.delta(centre, n);
            let r = (dx * dx + dy * dy) / (radius * radius);
            (libm::exp(COAST_ROUGHNESS * roughness[n] as f64) / speed) as f32 * (1.0 + r * r)
        });
        Crust { continental: g.region.iter().map(|&r| r != NONE).collect(), terrane: g.region, centres }
    }

    /// The relief an old suture between two terranes still has, in metres.
    fn suture_relief(&self, stream: &Stream, a: u32, b: u32) -> f32 {
        let (a, b) = (a.min(b), a.max(b));
        let mut rng = stream.child("suture").rng2(a as i64, b as i64);
        let age = OLD_OROGEN_AGE.0 + rng.unit() * (OLD_OROGEN_AGE.1 - OLD_OROGEN_AGE.0);
        OLD_OROGEN_HEIGHT * libm::exp(-age / OLD_OROGEN_DECAY) as f32
    }
}

/// The plates and their motions.
struct Plates {
    plate: Vec<u32>,
    /// Velocity of each plate, in cm/yr (east, north).
    velocity: Vec<(f64, f64)>,
    /// Which plate of a pair of oceanic plates subducts under the other: the one with the
    /// lower rank.
    rank: Vec<u64>,
}

impl Plates {
    fn new(grid: &Grid, stream: &Stream, area: f64, roughness: &[f32], crust: &Crust) -> Self {
        // A plate for each continent, carrying it (boundaries mostly run through the oceans
        // and along margins, as on Earth), and the rest seeded in the oceans.
        let count = (area / PLATE_AREA).round().max(crust.centres.len() as f64) as u32;
        let mut seeds: Vec<(usize, u32)> = crust.centres.iter().enumerate().map(|(k, &c)| (c, k as u32)).collect();
        let mut speeds = Vec::new();
        for k in 0..count {
            let mut rng = stream.child("plate").rng2(k as i64, 0);
            if k as usize >= seeds.len() {
                let ocean = (0..PLATE_SEED_TRIES).map(|_| seed_cell(grid, &mut rng)).find(|&c| !crust.continental[c]);
                seeds.push((ocean.unwrap_or_else(|| seed_cell(grid, &mut rng)), k));
            }
            speeds.push(GROWTH_SPEED.0 + rng.unit() * (GROWTH_SPEED.1 - GROWTH_SPEED.0));
        }
        let g = grid.grow(seeds, f32::INFINITY, usize::MAX, |n, p| {
            (libm::exp(PLATE_ROUGHNESS * roughness[n] as f64) / speeds[p as usize]) as f32
        });
        let mut cells = vec![0usize; count as usize];
        let mut continental = vec![0usize; count as usize];
        for (i, &p) in g.region.iter().enumerate() {
            cells[p as usize] += 1;
            continental[p as usize] += crust.continental[i] as usize;
        }
        let (velocity, rank) = (0..count as usize)
            .map(|k| {
                let mut rng = stream.child("plate motion").rng2(k as i64, 0);
                let share = continental[k] as f64 / cells[k].max(1) as f64;
                let speed =
                    (PLATE_SPEED.0 + rng.unit() * (PLATE_SPEED.1 - PLATE_SPEED.0)) * (1.0 - CONTINENTAL_DRAG * share);
                let angle = rng.unit() * std::f64::consts::TAU;
                ((speed * libm::cos(angle), speed * libm::sin(angle)), rng.next_u64())
            })
            .unzip();
        Plates { plate: g.region, velocity, rank }
    }
}

/// Boundary cells by what they build, each with the strength of its process (0–1, from the
/// rate). Each side of a boundary has its own cells.
#[derive(Default)]
struct Boundaries {
    collision: Vec<(usize, f32)>,
    /// On the overriding plate of a subduction zone.
    arc: Vec<(usize, f32)>,
    /// On the subducting plate.
    trench: Vec<(usize, f32)>,
    rift: Vec<(usize, f32)>,
    /// Spreading ridges, with the half-spreading rate in cm/yr (not a strength).
    ridge: Vec<(usize, f32)>,
}

fn boundaries(grid: &Grid, crust: &Crust, plates: &Plates) -> Boundaries {
    let mut b = Boundaries::default();
    let r = NORMAL_RADIUS;
    for i in 0..grid.len() {
        let a = plates.plate[i];
        let Some(other) = grid.neighbours(i).map(|(_, n)| plates.plate[n]).find(|&p| p != a) else { continue };
        // The boundary's normal, towards the other plate, and the crust beyond it.
        let (mut nx, mut ny, mut cont, mut count) = (0.0, 0.0, 0, 0);
        for dy in -r..=r {
            for dx in -r..=r {
                if let Some(k) = grid.offset(i, dx, dy)
                    && plates.plate[k] == other
                {
                    let len = libm::sqrt((dx * dx + dy * dy) as f64);
                    nx += dx as f64 / len;
                    ny += dy as f64 / len;
                    cont += crust.continental[k] as usize;
                    count += 1;
                }
            }
        }
        let len = libm::sqrt(nx * nx + ny * ny);
        if len == 0.0 {
            continue;
        }
        let (va, vb) = (plates.velocity[a as usize], plates.velocity[other as usize]);
        let closing = ((va.0 - vb.0) * nx + (va.1 - vb.1) * ny) / len;
        let strength = (closing.abs() / (closing.abs() + HALF_RATE)) as f32;
        let (own, beyond) = (crust.continental[i], cont * 2 > count);
        if closing > TRANSFORM_RATE {
            let subducts = match (own, beyond) {
                (true, true) => {
                    b.collision.push((i, strength));
                    continue;
                }
                (false, true) => true,
                (true, false) => false,
                (false, false) => plates.rank[a as usize] < plates.rank[other as usize],
            };
            if subducts { &mut b.trench } else { &mut b.arc }.push((i, strength));
        } else if closing < -TRANSFORM_RATE {
            if own {
                b.rift.push((i, strength));
            } else {
                b.ridge.push((i, (-closing / 2.0) as f32));
            }
        }
    }
    b
}
