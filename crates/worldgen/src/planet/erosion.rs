//! Stage 4 of the planet simulation: erosion, at real scale.
//!
//! The land rises (the crust's level, which the land rises to as a block, and active mountain
//! belts, which keep rising), and rivers cut it down as it rises, so the drainage networks
//! organise as the relief grows, cutting back from the coasts. Fluvial erosion follows the
//! stream-power law (`E = K·A^m·S`, with the drainage area `A` weighted by rainfall), solved
//! implicitly in linear time over the drainage tree (Braun & Willett 2013), so long time steps
//! are stable. The drainage area spreads over every way downhill (multiple flow directions),
//! so open slopes erode evenly and channels form where the ground converges. Slopes also creep
//! (hillslope diffusion), and fail in landslides where rivers have cut them steeper than their
//! rock's critical slope (hard rock stands steeper). Mountain belts come close to a steady state between uplift and erosion:
//! how high they stand, and their peaks, ridges and valleys, are erosion's.
//!
//! Through the ice ages the sea stood lower than today, and rivers cut their valleys down to
//! it, across what is now the continental shelf. The simulation runs with the sea there; the
//! sea's rise since drowns the valleys' mouths into inlets and makes islands of coastal hills.
//!
//! Water drains to the sea. Depressions fill to their spill point first (priority flood), as
//! lakes do. The eroded sediment leaves the land; it builds the margins of the continents, at
//! the pace they subside, and the deltas the drainage stage builds at today's river mouths.

use super::Rock;
use super::flow::{FLOODED, Flow};
use super::grid::{Grid, STEP};
use crate::GenParams;
use crate::math::smoothstep;
use crate::noise::Fbm2;
use crate::rng::Stream;

/// Simulated time, in years.
pub(super) const DURATION: f64 = 5.0e6;
/// The last part of it, which runs on the planet's grid (the rest on a coarser one), in years.
const FINE_DURATION: f64 = 1.0e6;
/// The coarser grid's cells are this many times as wide as the planet's.
const COARSE_FACTOR: i32 = 2;
/// Time step, in years (the implicit solver is stable at any step).
const TIME_STEP: f64 = 2.0e5;
/// Erodibility `K` of an average rock in the stream-power law, with the usual exponents
/// `m` = 0.5 (of the drainage area) and `n` = 1 (of the slope), in yr⁻¹ (Earth's: 10⁻⁶ for
/// hard rock to 10⁻⁴ for soft). Each rock's is this times its own factor.
const ERODIBILITY: f64 = 1.5e-5;
/// Rainfall at which a cell's area counts fully towards drainage, in mm/yr.
const REFERENCE_RAINFALL: f64 = 1000.0;
/// Hillslope diffusivity, in m²/yr.
const DIFFUSIVITY: f64 = 0.002;
/// Largest stable explicit diffusion step, as `D·dt/dx²`.
const DIFFUSION_LIMIT: f64 = 0.2;
/// The land starts nearly flat, this high (m) plus its roughness, and rises to the crust's
/// level.
const INITIAL_HEIGHT: f64 = 1.0;
/// Rate at which the land rises until it reaches the crust's level, in m/yr (Earth's broad
/// uplift away from mountain belts: about 0.01 to 0.1 mm/yr). All land rises at the same
/// rate, as a block, so rivers cut their networks back from the coasts into it, branching as
/// they go; slowly enough that they dissect uplands as they rise, rather than cutting gorges
/// into a block risen faster than they can follow and leaving flat tops between them. (Active
/// mountain belts rise on top of this, at their own rate.)
const UPLIFT_RATE: f64 = 1.0e-4;
/// Roughness of the crust's level and the initial land surface (m, either way): the hills
/// that the uplift's smooth profile lacks (resistant and weak rock, old landforms). It
/// decides where the first channels run.
const ROUGHNESS: f64 = 15.0;
/// Extra roughness near sea level (m, either way): coasts are where the sea meets this relief,
/// so they wind, with headlands, bays and islands.
const COAST_ROUGHNESS: f64 = 25.0;
/// Height range (m) about sea level over which the coastal roughness fades (e-folding of its
/// square).
const COAST_BAND: f64 = 40.0;
/// Below this depth (m) the sea floor has no roughness (it is buried in sediment), and above
/// this one it has all of it.
const SMOOTH_FLOOR: (f64, f64) = (-200.0, -100.0);
/// Wavelength of the largest irregularities of the initial surface, in blocks.
const ROUGHNESS_WAVELENGTH: f64 = 1024.0;
/// Amplitude ratio between successive octaves of the roughness: about a fractal coast's.
const ROUGHNESS_GAIN: f64 = 0.55;
/// Sea level through the erosion (an ice age's), in metres.
const LOWSTAND: f64 = -30.0;

pub(super) struct Eroded {
    /// Ground elevation, in metres.
    pub elevation: Vec<f32>,
    /// Rate at which the ground is being eroded at the end (m/yr), from which the rivers'
    /// sediment load comes.
    pub erosion_rate: Vec<f32>,
}

/// Erodes the land as it rises to `level`, the level the crust stands at (m), and with
/// `uplift` (m/yr) on top, under `precipitation` (mm/yr), in each cell's `rock`.
///
/// Most of the time runs on a grid of cells twice as large, where the large drainage networks
/// organise cheaply; the planet's grid takes the last of it, starting from the coarse result
/// with the roughness the coarse cells couldn't hold, and carves the small valleys.
pub(super) fn erode(
    grid: &Grid,
    params: GenParams,
    level: &[f32],
    uplift: &[f32],
    precipitation: &[f32],
    rock: &[Rock],
) -> Eroded {
    let n = grid.len();
    let octaves = (libm::log2(ROUGHNESS_WAVELENGTH / (2.0 * grid.cell)).floor() as u32 + 1).max(1);
    let noise = Fbm2::new(
        Stream::new(params.seed, "planet/erosion"),
        params.shape,
        ROUGHNESS_WAVELENGTH,
        octaves,
        ROUGHNESS_GAIN,
    );
    // The crust's level is as rough as the land starts out: drainage never meets smooth ground.
    let rough: Vec<f32> = grid.field(|i| {
        let (x, y) = grid.center(i);
        let e = level[i] as f64;
        let floor = smoothstep((e - SMOOTH_FLOOR.0) / (SMOOTH_FLOOR.1 - SMOOTH_FLOOR.0));
        let coast = libm::exp(-(e / COAST_BAND) * (e / COAST_BAND));
        ((ROUGHNESS * floor + COAST_ROUGHNESS * coast) * noise.get(x, y)) as f32
    });
    let routing = Stream::new(params.seed, "planet/erosion routing");
    let erodibility: Vec<f32> = rock.iter().map(|r| (ERODIBILITY * r.erodibility()) as f32).collect();
    let critical: Vec<f32> = rock.iter().map(|r| r.critical_slope() as f32).collect();
    let fine = Land::new(grid, level, uplift, precipitation, &erodibility, &critical, &rough);
    let (mut h, duration) = match Grid::new(grid.shape, grid.cell as i32 * COARSE_FACTOR) {
        Some(coarse) => {
            let at = |field: &[f32]| coarse.resample(grid, field);
            let rough_coarse = at(&rough);
            let land = Land::new(
                &coarse,
                &at(level),
                &at(uplift),
                &at(precipitation),
                &at(&erodibility),
                &at(&critical),
                &rough_coarse,
            );
            let mut h = land.initial();
            land.run(&coarse, &mut h, DURATION - FINE_DURATION, routing.child("coarse"));
            let h: Vec<f32> = h.iter().map(|&v| v as f32).collect();
            let (up, rough_up) = (grid.resample(&coarse, &h), grid.resample(&coarse, &rough_coarse));
            let h = (0..n)
                .map(|i| {
                    let c = fine.ceiling[i];
                    // Preserve island arcs that emerged above lowstand during the coarse run.
                    if c <= LOWSTAND && fine.uplift[i] == 0.0 && up[i] as f64 <= LOWSTAND {
                        c
                    } else {
                        (up[i] + rough[i] - rough_up[i]) as f64
                    }
                })
                .collect();
            (h, FINE_DURATION)
        }
        None => (fine.initial(), DURATION),
    };
    let rate = fine.run(grid, &mut h, duration, routing);
    if log::log_enabled!(log::Level::Debug) {
        let mut land: Vec<f64> = h.iter().copied().filter(|&e| e > 0.0).collect();
        land.sort_by(f64::total_cmp);
        let at = |q: f64| land.get(((land.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(0.0);
        log::debug!(
            "erosion: land {:.0} % of the surface; heights: median {:.0} m, 90 % {:.0}, 99 % {:.0}, 99.9 % {:.0}, highest {:.0}",
            100.0 * land.len() as f64 / n as f64,
            at(0.5),
            at(0.9),
            at(0.99),
            at(0.999),
            at(1.0)
        );
    }
    if log::log_enabled!(log::Level::Debug) {
        let mut r: Vec<f32> = (0..n).filter(|&i| h[i] > 0.0).map(|i| rate[i]).collect();
        r.sort_by(f32::total_cmp);
        let at = |q: f64| r.get(((r.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(0.0) * 1e3;
        log::debug!(
            "erosion: rates on land (mm/yr): 25 % {:.3}, median {:.3}, 75 % {:.3}, 90 % {:.3}, 99 % {:.3}",
            at(0.25),
            at(0.5),
            at(0.75),
            at(0.9),
            at(0.99)
        );
    }
    Eroded { elevation: h.iter().map(|&v| v as f32).collect(), erosion_rate: rate }
}

/// What raises and wears down the land of a grid's cells.
struct Land {
    /// The level the land rises to as a block (m).
    ceiling: Vec<f64>,
    /// Active mountain belts' uplift on top of it (m/yr).
    uplift: Vec<f32>,
    /// Weight of each cell's area in the drainage, from its rainfall.
    rain_weight: Vec<f64>,
    /// The stream-power law's erodibility of each cell's rock (yr⁻¹).
    erodibility: Vec<f32>,
    /// The steepest each cell's rock stands before it fails in landslides (rise over run).
    critical: Vec<f32>,
    /// The roughness of the land when it starts rising (m).
    rough: Vec<f32>,
}

impl Land {
    fn new(
        grid: &Grid,
        level: &[f32],
        uplift: &[f32],
        precipitation: &[f32],
        erodibility: &[f32],
        critical: &[f32],
        rough: &[f32],
    ) -> Self {
        Land {
            ceiling: (0..grid.len()).map(|i| level[i] as f64 + rough[i] as f64).collect(),
            uplift: uplift.to_vec(),
            rain_weight: precipitation.iter().map(|&p| p as f64 / REFERENCE_RAINFALL).collect(),
            erodibility: erodibility.to_vec(),
            critical: critical.to_vec(),
            rough: rough.to_vec(),
        }
    }

    /// The land before it rises: nearly flat, as rough as the crust.
    fn initial(&self) -> Vec<f64> {
        (0..self.ceiling.len())
            .map(|i| {
                let c = self.ceiling[i];
                if c <= LOWSTAND { c } else { (INITIAL_HEIGHT + ROUGHNESS + self.rough[i] as f64).min(c) }
            })
            .collect()
    }

    /// Raises and erodes the land `h` for `duration` years; returns the rate it erodes at
    /// at the end (m/yr).
    fn run(&self, grid: &Grid, h: &mut Vec<f64>, duration: f64, routing: Stream) -> Vec<f32> {
        let n = grid.len();
        let steps = (duration / TIME_STEP).round().max(1.0) as usize;
        let dt = duration / steps as f64;
        // No sediment settles at sea; the sea floor only changes where it rises (arcs).
        let mut flow = Flow::new(grid, h, LOWSTAND);
        let mut rate = vec![0.0f32; n];
        let raised =
            |i: usize, h: f64| self.uplift[i] as f64 * dt + (UPLIFT_RATE * dt).min((self.ceiling[i] - h).max(0.0));
        for step in 0..steps {
            let mut emerged = false;
            for ((h, &ocean), &uplift) in h.iter_mut().zip(&flow.ocean).zip(&self.uplift) {
                if ocean && uplift > 0.0 {
                    *h += uplift as f64 * dt;
                    emerged |= *h >= LOWSTAND;
                }
            }
            if emerged {
                flow = Flow::new(grid, h, LOWSTAND);
            }
            flow.route(grid, h, routing.hash2(step as i64, 0));
            let old = (step + 1 == steps).then(|| h.clone());
            let drainage = spread_drainage(grid, &flow, &self.rain_weight);
            // Uplift and stream-power incision, from the outlets up.
            for &i in &flow.order {
                let i = i as usize;
                let u = raised(i, h[i]);
                let r = flow.receiver[i] as usize;
                if flow.water[i] - h[i] > FLOODED || r == i {
                    h[i] += u;
                    continue;
                }
                let base = if flow.ocean[r] { LOWSTAND } else { h[r].max(flow.water[r].min(h[i])) };
                let f = self.erodibility[i] as f64 * dt * libm::sqrt(drainage[i]) / flow.step_distance(i, grid.cell);
                h[i] = ((h[i] + u + f * base) / (1.0 + f)).max(base.min(h[i] + u));
            }
            landslide(grid, h, &flow, &self.critical);
            diffuse(grid, h, &flow.ocean, LOWSTAND, dt);
            if let Some(old) = old {
                // Erosion is what the land lost against what it was raised by.
                for &i in &flow.order {
                    let i = i as usize;
                    rate[i] = ((old[i] + raised(i, old[i]) - h[i]) / dt).max(0.0) as f32;
                }
            }
        }
        rate
    }
}

/// Drainage area (m², weighted by rainfall), spread over all the neighbours downhill in
/// proportion to the slope (multiple flow directions, Quinn et al. 1991): smooth over open
/// slopes, concentrated where the ground converges. (Following only the receivers would
/// concentrate it into lines one cell wide, cutting parallel gullies along the grid.)
fn spread_drainage(grid: &Grid, flow: &Flow, rain_weight: &[f64]) -> Vec<f64> {
    let mut drainage: Vec<f64> = rain_weight.iter().map(|w| w * grid.area()).collect();
    for &i in flow.order.iter().rev() {
        let i = i as usize;
        let mut down = [(0usize, 0.0f64); 8];
        let (mut count, mut total) = (0, 0.0);
        for (d, n) in grid.neighbours(i) {
            let drop = flow.water[i] - flow.water[n];
            if drop > 0.0 {
                let w = drop / STEP[d] as f64;
                down[count] = (n, w);
                count += 1;
                total += w;
            }
        }
        if total > 0.0 {
            let share = drainage[i] / total;
            for &(n, w) in &down[..count] {
                drainage[n] += share * w;
            }
        }
    }
    drainage
}

/// Slopes steeper than their rock's critical slope fail: each cell (from the lowest up) stands
/// at most that steeply above its neighbours, so the ground between valleys comes down as they
/// cut.
fn landslide(grid: &Grid, h: &mut [f64], flow: &Flow, critical: &[f32]) {
    for &i in &flow.order {
        let i = i as usize;
        let run = critical[i] as f64 * grid.cell;
        for (d, n) in grid.neighbours(i) {
            let base = if flow.ocean[n] { flow.sea_level } else { h[n] };
            let limit = base + run * STEP[d] as f64;
            if h[i] > limit && base < h[i] {
                h[i] = limit;
            }
        }
    }
}

/// Hillslope diffusion of the land (explicit, in as many sub-steps as stability needs).
fn diffuse(grid: &Grid, h: &mut Vec<f64>, ocean: &[bool], sea_level: f64, dt: f64) {
    let dx2 = grid.area();
    let substeps = (DIFFUSIVITY * dt / dx2 / DIFFUSION_LIMIT).ceil().max(1.0) as usize;
    let k = DIFFUSIVITY * dt / substeps as f64 / dx2;
    let w = grid.w;
    let mut next = vec![0.0f64; h.len()];
    for _ in 0..substeps {
        let cur = &*h;
        // The sea's surface bounds the land, not the sea floor.
        let at = |n: usize| if ocean[n] { sea_level } else { cur[n] };
        grid.field_into(&mut next, |i| {
            if ocean[i] {
                return cur[i];
            }
            let (x, y) = (i % w, i / w);
            let east = if x + 1 == w { i + 1 - w } else { i + 1 };
            let west = if x == 0 { i + w - 1 } else { i - 1 };
            let mut lap = at(east) + at(west) - 2.0 * cur[i];
            if y + 1 < grid.h {
                lap += at(i + w) - cur[i];
            }
            if y > 0 {
                lap += at(i - w) - cur[i];
            }
            cur[i] + k * lap
        });
        std::mem::swap(h, &mut next);
    }
}
