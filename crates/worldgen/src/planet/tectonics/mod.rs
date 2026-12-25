//! Stages 1 and 2 of the planet simulation: plate tectonics, and the level the crust stands at
//! (isostasy).
//!
//! A kinematic model: nothing moves, but the plates' motions decide what each boundary does.
//!
//! - **Continents** (`crust`) are assembled from terranes (crustal blocks) grown from seeds
//!   around each continent's centre; where two terranes meet they collided long ago, leaving a
//!   worn old mountain belt (a suture). Small fragments (microcontinents) lie in the oceans.
//!   The rest of the planet is oceanic crust.
//! - **Plates** (`plates`) are grown from their own seeds, independently of the continents,
//!   and given motions. Each boundary converges, diverges or slides, and what it builds
//!   depends on the crust on either side: continents collide into mountain belts; oceanic
//!   crust subducts under a trench, with a volcanic arc on the overriding plate; continents
//!   rift into grabens; oceans spread from ridges and deepen with the age of their floor.
//! - **Volcanoes** (`volcanoes`) rise along arcs and over hotspots.
//!
//! Active mountain belts are given as a rate of uplift, not a height: erosion decides how high
//! they stand, and carves their peaks and valleys. Everything else is the level the crust
//! stands at, which the land rises to.
//!
//! The plates and boundaries are worked out on a coarse grid of their own; the result is
//! interpolated to the planet's grid, where the volcanoes are added.
//!
//! Sizes are for the default world (65.5 × 32.8 km). It has about four times as many plates
//! and continents as Earth (about 60 and 25), each a quarter of the area Earth's shrunk with
//! the planet would cover, so that a player finds variety within reach. Landforms are wider
//! than Earth's shrunk by the same factor would be, and lower, so that they fit the world's
//! height range and erosion at real scale can shape them.

mod crust;
mod plates;
mod volcanoes;

use super::Rock;
use super::erosion;
use super::grid::{Grid, NONE};
use crate::GenParams;
use crate::noise::Fbm2;
use crate::rng::Stream;
use crate::rock::{Structure, between};
use crust::{Crust, OLD_OROGEN_HEIGHT};
use plates::Plates;

/// Edge length of the tectonic grid's cells, in blocks.
pub(super) const TECTONIC_CELL: i32 = 64;
/// Wavelength of the largest irregularities of continents' edges, in blocks.
const COAST_WAVELENGTH: f64 = 2048.0;
/// Octaves of continents' edges' irregularity, down to a few cells.
const COAST_OCTAVES: u32 = 5;
/// Wavelength of the irregularities of plate boundaries, in blocks.
const PLATE_WAVELENGTH: f64 = 3072.0;
/// Octaves of plate boundary irregularity.
const PLATE_OCTAVES: u32 = 4;

/// Half-width of a collision belt, on each side of the boundary, in blocks.
const COLLISION_WIDTH: f32 = 1500.0;
/// Rate at which a collision belt rises at its crest, at the fastest convergence, in m/yr
/// (Earth's young belts: about 1 to 10 mm/yr).
const COLLISION_UPLIFT: f32 = 0.35e-3;
/// Uplift varies along mountain belts (segments rising faster and slower) by this share,
/// either way, at about [`UPLIFT_WAVELENGTH`] (blocks): the crest has massifs and passes.
const UPLIFT_VARIATION: f64 = 0.6;
const UPLIFT_WAVELENGTH: f64 = 1500.0;
/// Distance of a volcanic arc from its trench, in blocks.
const ARC_DISTANCE: f32 = 800.0;
/// Width (standard deviation) of a volcanic arc, in blocks.
const ARC_WIDTH: f32 = 300.0;
/// Rate at which an arc on continental crust rises at its crest (a cordillera), at the
/// fastest subduction, in m/yr.
const ARC_UPLIFT: f32 = 0.25e-3;
/// Level an oceanic arc's crest stands at, in metres, and how far it varies along the arc,
/// either way, at about [`ARC_SEGMENT_WAVELENGTH`] (blocks): a chain of islands with straits
/// between them. Segments above the mean also rise (at [`ARC_UPLIFT`]).
const ARC_CREST: f32 = -25.0;
const ARC_CREST_VARIATION: f32 = 90.0;
const ARC_SEGMENT_WAVELENGTH: f64 = 2000.0;
/// Width (standard deviation) of an oceanic arc's crest, in blocks: the islands' breadth.
const ARC_ISLAND_WIDTH: f32 = 500.0;
/// A back-arc basin lies this far behind the trench (blocks), this wide, and its floor stands
/// at this level (m).
const BACKARC_DISTANCE: f32 = 1300.0;
const BACKARC_WIDTH: f32 = 1200.0;
const BACKARC_LEVEL: f32 = -180.0;
/// Width of a trench (e-folding from the boundary), on the subducting plate, in blocks.
const TRENCH_WIDTH: f32 = 250.0;
/// Width of the forearc slope down to the trench (e-folding), on the overriding plate, in
/// blocks.
const FOREARC_WIDTH: f32 = 125.0;
/// Depth a trench adds at the boundary, in metres.
const TRENCH_DEPTH: f32 = 140.0;
/// Half-width of a continental rift's graben, in blocks.
const RIFT_WIDTH: f32 = 350.0;
/// Depth of a rift's graben, in metres.
const RIFT_DEPTH: f32 = 120.0;
/// Height of a rift's uplifted shoulders, in metres.
const RIFT_SHOULDER: f32 = 120.0;
/// Distance of a rift's shoulders from its axis, in graben half-widths.
const RIFT_SHOULDER_DISTANCE: f32 = 1.5;
/// Half-width of an old (sutured) mountain belt, in blocks.
const OLD_OROGEN_WIDTH: f32 = 900.0;

/// The middle of a belt or basin is where its profile is above this share of its crest's.
const BELT_CORE: f32 = 0.5;
/// Volcanic rock covers an arc where its relief profile is above this share of the crest's.
const ARC_VOLCANIC: f32 = 0.25;
/// Continental crust is a shield (bare granite and gneiss) where the cover noise (-1 to 1) is
/// below this, and under platform sediments elsewhere.
const SHIELD_COVER: f32 = -0.22;
/// Wavelength of the pattern of granite batholiths, in blocks.
const PLUTON_WAVELENGTH: f64 = 1250.0;
/// Batholiths are where their noise pattern exceeds this (-1 to 1: higher is rarer).
const PLUTON_THRESHOLD: f32 = 0.35;

/// Thickness of the sediments on a platform, in blocks, where the cover noise is at least
/// [`FULL_COVER`] above [`SHIELD_COVER`]; they thin out towards the shields.
const PLATFORM_COVER: f32 = 260.0;
const FULL_COVER: f32 = 0.5;
/// Thickness of the sediments that filled the sea where a mountain belt rose, and of its
/// foreland basins, in blocks; it is reached where the belt's profile is this.
const BELT_COVER: f32 = 1500.0;
const BELT_COVER_AT: f32 = 0.3;
/// Thickness of the sediments at a continent's edge, in blocks: they thin out landward over the
/// shelf and seaward down the slope.
const MARGIN_COVER: f32 = 300.0;
/// Rock is fully folded where a belt's profile is this.
const FOLDED_AT: f32 = 0.4;
/// Rock eroded from the crest of an old mountain belt since it rose, in blocks: from one that
/// still has much of its relief, and from one worn flat long ago, which shows its roots.
const OLD_OROGEN_EROSION: (f32, f32) = (300.0, 1100.0);
/// Share of its relief a belt keeps that counts as much.
const LITTLE_WORN: f32 = 0.5;
/// Thickness of the lava along an oceanic arc's crest between its volcanoes, at the fastest
/// subduction, and in a rift's graben, in blocks.
const ARC_LAVA: f32 = 120.0;
const RIFT_LAVA: f32 = 130.0;
/// How basaltic an arc's lava is on oceanic crust (on a continent, it is andesite, 0).
const OCEANIC_ARC_MAFIC: f32 = 0.47;
/// Flood basalts: where a plume from the deep mantle first reached a continent, lava buried a
/// whole region. One per this area of the world (blocks²), where the best of a few random
/// places is a continent's interior; their radius, and thickness in the middle, in blocks; and
/// the share of the thickness by which they raise the land (the rest fills it in, and sinks).
const FLOOD_AREA: f64 = 26_000.0 * 26_000.0;
const FLOOD_CANDIDATES: u32 = 6;
const FLOOD_RADIUS: (f64, f64) = (900.0, 1900.0);
const FLOOD_LAVA: f32 = 260.0;
const FLOOD_RISE: f32 = 0.6;
/// Share of the height active belts rose by that their land keeps, roughly.
const UPLIFT_KEPT: f32 = 0.3;
/// How steeply batholiths' sides fall away: blocks per unit of their noise pattern.
const PLUTON_SIDES: f32 = 900.0;
/// How far below its level the pattern of batholiths is where there are no roots of mountains.
const PLUTON_ABSENT: f32 = 0.7;

/// Depth of the continental shelf's edge, in metres.
const SHELF_BREAK_DEPTH: f32 = 100.0;
/// Average width of the continental shelf, in blocks.
const SHELF_WIDTH: f32 = 600.0;
/// The shelf's width varies by this factor, either way.
const SHELF_VARIATION: f64 = 0.8;
/// Width of the continental slope, from the shelf's edge down to the ocean floor, in blocks.
const SLOPE_WIDTH: f32 = 450.0;
/// Height of continents' interiors, far from the sea, in metres.
const INTERIOR_HEIGHT: f32 = 150.0;
/// Level of a microcontinent's interior, in metres: most of it is a bank just under the sea,
/// with islands where its relief rises above it.
const MICROCONTINENT_HEIGHT: f32 = -12.0;
/// Distance inland over which the land rises to the interior's height (e-folding), in blocks.
const INTERIOR_RISE: f32 = 1750.0;
/// Wavelength of broad swells and basins of the continents (mantle flow), in blocks.
const SWELL_WAVELENGTH: f64 = 5_000.0;
/// Height of the swells, either way, in metres.
const SWELL_HEIGHT: f64 = 100.0;

/// Depth of the ocean floor at a ridge, in metres.
const RIDGE_DEPTH: f32 = -140.0;
/// Real metres per block of planet-wide distance: Earth's lengths shrunk to the default
/// world's plates (twice Earth's circumference over the world's: its plates cover a quarter
/// of the area Earth's would). Converts distances from ridges into the ocean floor's age.
const GEO_SCALE: f64 = 2.0 * 40_075_000.0 / 65_536.0;
/// The ocean floor subsides as it cools, on Earth by this many metres × √(age in Myr).
const SUBSIDENCE: f64 = 345.0;
/// The world's oceans are shallower than Earth's by this factor.
const OCEAN_DEPTH_SCALE: f64 = 0.065;
/// Floor older than this (Myr) no longer subsides.
const OCEAN_MAX_AGE: f64 = 100.0;
/// The ocean floor's depth is smoothed over about this distance, in blocks: the floor's age
/// is worked out per plate, and differs across boundaries where the floor itself, buried in
/// sediment, has no steps.
const OCEAN_SMOOTHING: f64 = 250.0;
/// The deep ocean floor is smoothed over about this distance (blocks) once every landform is
/// built, so that it has no steps where landforms of either side of a boundary meet.
const BOUNDARY_SMOOTHING: f64 = 150.0;

/// What the tectonic stages give the rest of the simulation, per cell of the planet's grid.
pub(super) struct Tectonics {
    /// Level the crust stands at, in metres: the land rises to it.
    pub level: Vec<f32>,
    /// Rate at which active mountain belts rise, on top of the level, in m/yr.
    pub uplift: Vec<f32>,
    /// What it built in each cell, where the geology alone doesn't tell: kinds of volcanic rock,
    /// and old mountain belts.
    pub rock: Vec<Rock>,
    /// Each cell's plate (for the map viewer).
    pub plate: Vec<u32>,
    /// The geology's structure, on the tectonic grid.
    pub structure: Vec<Structure>,
    pub structure_grid: Grid,
}

pub(super) fn simulate(params: GenParams, fine: &Grid) -> Tectonics {
    let grid = &Grid::covering(params.shape, TECTONIC_CELL);
    let stream = Stream::new(params.seed, "planet/tectonics");
    let noise = |name: &str, wavelength, octaves| {
        let n = Fbm2::new(stream.child(name), params.shape, wavelength, octaves, 0.5);
        grid.field(|i| {
            let (x, y) = grid.center(i);
            n.get(x, y) as f32
        })
    };

    let crust = Crust::new(grid, &stream, &noise("coast", COAST_WAVELENGTH, COAST_OCTAVES));
    let plates = Plates::new(grid, &stream, &noise("plates", PLATE_WAVELENGTH, PLATE_OCTAVES), &crust);
    let b = plates::boundaries(grid, &stream, &crust, &plates);

    // Distance fields from each kind of boundary, spreading only within the source's plate.
    let within_plate = |sources: &[(usize, f32)], max: f32| {
        distances(grid, sources, max, |n, source| plates.plate[n] == plates.plate[source])
    };
    let collision = within_plate(&b.collision, COLLISION_WIDTH);
    // Arcs, with the index of their boundary cell (whose back-arc basin may open).
    let arc =
        nearest(grid, &b.arc, BACKARC_DISTANCE + BACKARC_WIDTH, |n, source| plates.plate[n] == plates.plate[source]);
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

    // Which side of a belt's axis a cell is on (−1 or 1): that of the axis cell nearest to it.
    let side = |region: &[u32], cell: usize| {
        let own = region[cell];
        let other = grid.neighbours(cell).map(|(_, n)| region[n]).find(|&o| o != own && o != NONE);
        if other.is_some_and(|o| o < own) { -1.0 } else { 1.0 }
    };
    let sides = |sources: &[(usize, f32)], region: &[u32]| -> Vec<(usize, f32)> {
        sources.iter().map(|&(cell, _)| (cell, side(region, cell))).collect()
    };
    let collision_side = within_plate(&sides(&b.collision, &plates.plate), COLLISION_WIDTH);
    let old_side = distances(grid, &sides(&sutures, &crust.terrane), OLD_OROGEN_WIDTH, |n, _| crust.continental[n]);

    let shelf_noise = noise("shelf", COAST_WAVELENGTH, 3);
    let swell_noise = noise("swell", SWELL_WAVELENGTH, 3);
    let cover_noise = noise("cover", SWELL_WAVELENGTH / 2.0, 3);
    let pluton_noise = noise("plutons", PLUTON_WAVELENGTH, 3);
    let uplift_noise = noise("uplift", UPLIFT_WAVELENGTH, 3);
    let arc_noise = noise("arc segments", ARC_SEGMENT_WAVELENGTH, 3);

    let flood = floods(grid, &stream, &inland, &shelf_noise);

    // The ocean floor, deepening with its age (distance from the ridge over the spreading
    // rate), smoothed across plate boundaries.
    let floor: Vec<f32> = (0..grid.len())
        .map(|i| {
            ridge[i].map_or(ocean_depth(OCEAN_MAX_AGE), |(d, rate)| {
                // Distance (m) over the half-spreading rate (cm/yr), in millions of years.
                ocean_depth(d as f64 * GEO_SCALE / (rate as f64 * 1e4))
            })
        })
        .collect();
    let floor = grid.smooth(&floor, OCEAN_SMOOTHING, |i| !crust.continental[i]);

    let mut level = vec![0.0; grid.len()];
    let mut uplift = vec![0.0; grid.len()];
    let mut rock = vec![Rock::OceanCrust; grid.len()];
    // Each cell's arc profile and strength, for placing the arcs' volcanoes.
    let mut arc_profile = vec![(0.0, 0.0); grid.len()];
    let mut structure = vec![Structure::default(); grid.len()];
    for i in 0..grid.len() {
        let continental = crust.continental[i];
        let near_arc = arc[i].map(|(d, _)| d);
        // The crust's own level.
        let mut e = if continental {
            // Active margins have hardly any shelf.
            let active = near_arc.map_or(1.0, |d| (d / ARC_DISTANCE).min(1.0));
            let shelf = SHELF_WIDTH * (1.0 + SHELF_VARIATION as f32 * shelf_noise[i]) * active;
            let d = inland[i].map_or(0.0, |(d, _)| d);
            if crust.micro[i] {
                // A bank, from the shelf's break up to its interior's level.
                -SHELF_BREAK_DEPTH + (MICROCONTINENT_HEIGHT + SHELF_BREAK_DEPTH) * smoothstep(d / shelf.max(1.0))
            } else if d < shelf {
                -SHELF_BREAK_DEPTH * (1.0 - d / shelf.max(1.0))
            } else {
                let rise = 1.0 - libm::expf(-(d - shelf) / INTERIOR_RISE);
                (INTERIOR_HEIGHT + (SWELL_HEIGHT * swell_noise[i] as f64) as f32) * rise
            }
        } else {
            // The continental slope.
            let t = smoothstep(offshore[i].map_or(f32::INFINITY, |(d, _)| d) / SLOPE_WIDTH);
            -SHELF_BREAK_DEPTH + (floor[i] + SHELF_BREAK_DEPTH) * t
        };
        let mut u = 0.0;
        // The geology: how far a belt folded the rock here, what an old one lost, lava.
        let (mut belt, mut worn, mut lava, mut mafic) = (0.0f32, 0.0, 0.0f32, !continental as u8 as f32);
        let mut r = if continental { Rock::Platform } else { Rock::OceanCrust };

        if let Some((d, relief)) = old[i] {
            let p = bump(d / OLD_OROGEN_WIDTH);
            e += relief * p;
            belt = p;
            let kept = (relief / OLD_OROGEN_HEIGHT / LITTLE_WORN).min(1.0);
            worn = p * (OLD_OROGEN_EROSION.1 + (OLD_OROGEN_EROSION.0 - OLD_OROGEN_EROSION.1) * kept);
            if p > BELT_CORE {
                r = Rock::OldOrogen;
            }
        }
        if let Some((d, rate)) = rift[i] {
            let x = d / RIFT_WIDTH;
            e += -RIFT_DEPTH * bump(x) + RIFT_SHOULDER * bump((x - RIFT_SHOULDER_DISTANCE).abs()) * rate;
            if x < 1.0 {
                (lava, mafic) = (RIFT_LAVA * bump(x), 1.0);
                r = Rock::Rift;
            }
        }
        if let Some((d, rate)) = trench[i] {
            e -= TRENCH_DEPTH * rate * libm::expf(-d / TRENCH_WIDTH);
        }
        if let Some((d, k)) = arc[i] {
            let rate = b.arc[k].1;
            // Behind a retreating arc, the overriding plate is stretched into a basin: a
            // continental margin's arc splits off as an island arc.
            if b.backarc[k] {
                let x = (d - BACKARC_DISTANCE - 0.5 * BACKARC_WIDTH) / (0.5 * BACKARC_WIDTH);
                let p = bump(x.abs());
                e += (BACKARC_LEVEL - e) * p;
                if p > BELT_CORE {
                    r = if continental { Rock::Rift } else { Rock::OceanCrust };
                }
            }
            // The forearc slopes down to the trench, which the other side of the boundary
            // shares.
            e -= TRENCH_DEPTH * rate * libm::expf(-d / FOREARC_WIDTH);
            let x = (d - ARC_DISTANCE) / ARC_WIDTH;
            let p = libm::expf(-0.5 * x * x);
            // Its crust thickened by magma, an arc stands near sea level, higher and lower
            // along its length, and its high segments keep rising.
            let segment = arc_noise[i];
            if !continental {
                // (Fading out towards the trench, so the floor has no step at the boundary.)
                let x = (d - ARC_DISTANCE) / ARC_ISLAND_WIDTH;
                let pull = libm::expf(-0.5 * x * x) * smoothstep(d / ARC_DISTANCE);
                e += (ARC_CREST + ARC_CREST_VARIATION * segment - e) * pull;
            }
            u += ARC_UPLIFT * rate * p * (if continental { 1.0 } else { segment.max(0.0) });
            arc_profile[i] = (p, rate);
            // (On a continent, the land between the volcanoes keeps its own rock.)
            if !continental && ARC_LAVA * p * rate > lava {
                (lava, mafic) = (ARC_LAVA * p * rate, OCEANIC_ARC_MAFIC);
            }
            if p * rate > ARC_VOLCANIC {
                r = Rock::Volcanic;
            }
        }
        if let Some((d, rate)) = collision[i] {
            let p = bump(d / COLLISION_WIDTH);
            u += COLLISION_UPLIFT * rate * p;
            belt = belt.max(p);
            r = Rock::Platform;
        }
        if flood[i] > lava {
            (lava, mafic) = (flood[i], 1.0);
            e += FLOOD_RISE * flood[i];
            r = Rock::Basalt;
        }
        level[i] = e;
        uplift[i] = u * (1.0 + UPLIFT_VARIATION as f32 * uplift_noise[i]).max(0.0);

        let cover = if continental {
            let platform = PLATFORM_COVER * between(SHIELD_COVER, SHIELD_COVER + FULL_COVER, cover_noise[i]);
            let margin = MARGIN_COVER * bump(inland[i].map_or(f32::INFINITY, |(d, _)| d) / (2.0 * SHELF_WIDTH));
            platform.max(margin)
        } else {
            MARGIN_COVER * bump(offshore[i].map_or(f32::INFINITY, |(d, _)| d) / SLOPE_WIDTH)
        };
        // Batholiths are the roots of mountain belts, and shields are such roots laid bare.
        let folding = between(0.0, FOLDED_AT, belt);
        let shield = between(SHIELD_COVER + 0.5 * FULL_COVER, SHIELD_COVER, cover_noise[i]);
        let roots = if continental { folding.max(shield) } else { 0.0 };
        let raised = uplift[i] * erosion::DURATION as f32;
        structure[i] = Structure {
            surface: raised + worn,
            cover: cover.max(BELT_COVER * between(0.0, BELT_COVER_AT, belt)),
            folding,
            across: [collision_side[i], old_side[i]]
                .iter()
                .flatten()
                .map(|(d, side)| d * side)
                .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                .unwrap_or(COLLISION_WIDTH),
            mafic,
            oceanic: !continental as u8 as f32,
            // (Under the lava that raised the land.)
            footing: UPLIFT_KEPT * raised - FLOOD_RISE * flood[i],
            volcanic: lava,
            granite: PLUTON_SIDES * (pluton_noise[i] - PLUTON_THRESHOLD - PLUTON_ABSENT * (1.0 - roots)),
        };
        rock[i] = r;
    }

    // Each side of a boundary builds its own landforms, which needn't meet exactly: the deep
    // ocean floor, buried in sediment, is smoothed across.
    let deep: Vec<bool> = (0..grid.len()).map(|i| !crust.continental[i] && level[i] < -SHELF_BREAK_DEPTH).collect();
    let level = grid.smooth(&level, BOUNDARY_SMOOTHING, |i| deep[i]);

    // On the planet's grid, with the volcanoes.
    let mut out = Tectonics {
        level: fine.resample(grid, &level),
        uplift: fine.resample(grid, &uplift),
        rock: fine.nearest(grid, &rock),
        plate: fine.nearest(grid, &plates.plate),
        structure: Vec::new(),
        structure_grid: *grid,
    };
    let mut cones =
        volcanoes::arcs(grid, &stream, &arc_profile, |i| if crust.continental[i] { 0.0 } else { OCEANIC_ARC_MAFIC });
    cones.extend(volcanoes::hotspots(grid, &stream, &plates, &crust.continental));
    volcanoes::build(fine, &cones, &mut out.level, &mut out.rock);
    let piles = volcanoes::piles(grid, &cones);
    let oceanic = grid.smooth(&structure.iter().map(|s| s.oceanic).collect::<Vec<_>>(), grid.cell, |_| true);
    for (i, s) in structure.iter_mut().enumerate() {
        s.surface += level[i];
        s.footing += level[i];
        s.oceanic = oceanic[i];
        let pile = &piles[i];
        if pile.height + s.volcanic > 0.0 {
            s.mafic = (s.mafic * s.volcanic + pile.basalt) / (pile.height + s.volcanic);
        }
        s.volcanic += pile.height;
    }
    out.structure = structure;
    log::debug!("tectonics: {} volcanoes", cones.len());
    out
}

/// Thickness of the flood basalts in each cell, in blocks. `inland` is the distance from the
/// continents' edges, `rough` a noise that bends the floods' own.
fn floods(grid: &Grid, stream: &Stream, inland: &[Option<(f32, f32)>], rough: &[f32]) -> Vec<f32> {
    let stream = stream.child("flood basalts");
    // (A small world has one with the chance its area gives.)
    let count = (grid.len() as f64 * grid.area() / FLOOD_AREA + stream.rng2(-1, 0).unit()).floor() as i64;
    let mut out = vec![0.0f32; grid.len()];
    for k in 0..count {
        let mut rng = stream.rng2(k, 0);
        let depth = |i: usize| inland[i].map_or(0.0, |(d, _)| d);
        let candidates = (0..FLOOD_CANDIDATES).map(|_| rng.below(grid.len() as u32) as usize);
        let centre = candidates.max_by(|&a, &b| depth(a).total_cmp(&depth(b))).expect("candidates");
        let radius = FLOOD_RADIUS.0 + rng.unit() * (FLOOD_RADIUS.1 - FLOOD_RADIUS.0);
        for (i, lava) in out.iter_mut().enumerate().filter(|(i, _)| inland[*i].is_some()) {
            let (dx, dy) = grid.delta(centre, i);
            let d = libm::sqrt((dx * dx + dy * dy) as f64) * grid.cell / radius;
            // Lava lies level: about as thick over most of its extent, thinning at the edge.
            let edge = (1.0 + 0.5 * rough[i] - d as f32) / 0.45;
            *lava = lava.max(FLOOD_LAVA * smoothstep(edge) * smoothstep(depth(i) / SHELF_WIDTH));
        }
    }
    out
}

/// For every cell, the distance (blocks) to the nearest source and that source's value, if
/// within `max`. Distances are measured through cells where `passable(cell, source's cell)`.
fn distances(
    grid: &Grid,
    sources: &[(usize, f32)],
    max: f32,
    passable: impl Fn(usize, usize) -> bool,
) -> Vec<Option<(f32, f32)>> {
    nearest(grid, sources, max, passable).into_iter().map(|n| n.map(|(d, k)| (d, sources[k].1))).collect()
}

/// For every cell, the distance (blocks) to the nearest source and that source's index, as
/// [`distances`] measures them.
fn nearest(
    grid: &Grid,
    sources: &[(usize, f32)],
    max: f32,
    passable: impl Fn(usize, usize) -> bool,
) -> Vec<Option<(f32, usize)>> {
    let seeds = sources.iter().enumerate().map(|(k, &(cell, _))| (cell, k as u32));
    let g =
        grid.grow(seeds, max, usize::MAX, |n, k| if passable(n, sources[k as usize].0) { 1.0 } else { f32::INFINITY });
    g.region.iter().zip(&g.cost).map(|(&r, &d)| (r != NONE).then_some((d, r as usize))).collect()
}

/// Depth of the ocean floor of an age, in metres (half-space cooling).
fn ocean_depth(age_myr: f64) -> f32 {
    RIDGE_DEPTH - (OCEAN_DEPTH_SCALE * SUBSIDENCE * libm::sqrt(age_myr.min(OCEAN_MAX_AGE))) as f32
}

/// A smooth bump: 1 at 0, falling to 0 at 1 (and beyond).
fn bump(x: f32) -> f32 {
    smoothstep(1.0 - x)
}

fn smoothstep(x: f32) -> f32 {
    crate::math::smoothstep(x as f64) as f32
}
