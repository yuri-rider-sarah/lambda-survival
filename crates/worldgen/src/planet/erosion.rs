//! Stage 4 of the planet simulation: erosion, at real scale.
//!
//! The land rises to the level the crust stands at, and rivers cut it down as it rises (so the
//! drainage networks organise as the relief grows, cutting back from the coasts): fluvial
//! erosion follows the stream-power law (`E = K·A^m·S`, with the drainage area `A` weighted by
//! rainfall), solved implicitly in linear time over the drainage tree (Braun & Willett 2013),
//! so long time steps are stable. The drainage area spreads over every way downhill (multiple
//! flow directions), so open slopes erode evenly and channels form where the ground converges.
//! Slopes also creep (hillslope diffusion), and fail in landslides where rivers have cut them
//! steeper than the critical slope. Run for a few million years, this
//! comes close to a steady state between uplift and erosion: drainage networks, valleys and
//! ridges.
//!
//! Water drains to the sea. Depressions fill to their spill point first (priority flood), as
//! lakes do. The eroded sediment builds deltas at the river mouths. What was deposited is
//! recorded as the sediment's thickness.

use super::CELL_SIZE;
use super::flow::{FLOODED, Flow};
use super::grid::{Grid, STEP};
use crate::GenParams;
use crate::noise::Fbm2;
use crate::rng::Stream;
use std::collections::VecDeque;

/// Simulated time, in years.
const DURATION: f64 = 5.0e6;
/// Time step, in years (the implicit solver is stable at any step).
const TIME_STEP: f64 = 2.0e5;
/// Erodibility `K` of the stream-power law, with the usual exponents `m` = 0.5 (of the
/// drainage area) and `n` = 1 (of the slope), in yr⁻¹ (Earth's: 10⁻⁶ for hard rock to 10⁻⁴
/// for soft).
const ERODIBILITY: f64 = 1.5e-5;
/// Slopes steeper than this (rise over run) fail in landslides (Earth's: about 0.6 to 0.8).
const CRITICAL_SLOPE: f64 = 0.7;
/// Rainfall at which a cell's area counts fully towards drainage, in mm/yr.
const REFERENCE_RAINFALL: f64 = 1000.0;
/// Hillslope diffusivity, in m²/yr.
const DIFFUSIVITY: f64 = 0.002;
/// Largest stable explicit diffusion step, as `D·dt/dx²`.
const DIFFUSION_LIMIT: f64 = 0.2;
/// Sediment builds deltas up to this depth below sea level, in metres.
const DELTA_DEPTH: f64 = 1.0;
/// Most cells a delta spreads over in one time step.
const DELTA_CELLS: usize = 64;
/// The land starts nearly flat, this high (m) plus its roughness, and rises to the crust's
/// level.
const INITIAL_HEIGHT: f64 = 1.0;
/// Rate at which the land rises until it reaches the crust's level, in m/yr (mountain belts
/// on Earth: about 0.5 to 10 mm/yr). All land rises at the same rate, as a block, so rivers
/// cut their networks back from the coasts into it, branching as they go.
const UPLIFT_RATE: f64 = 5.0e-4;
/// Roughness of the crust's level and the initial land surface (m, either way): the hills
/// that the uplift's smooth profile lacks (resistant and weak rock, old landforms). It
/// decides where the first channels run.
const ROUGHNESS: f64 = 15.0;
/// Wavelength of the largest irregularities of the initial surface, in blocks.
const ROUGHNESS_WAVELENGTH: f64 = 2048.0;

pub(super) struct Eroded {
    /// Ground elevation, in metres.
    pub elevation: Vec<f32>,
    /// Thickness of the sediment deposited, in metres.
    pub sediment: Vec<f32>,
}

/// Erodes the land as it rises to `crust`, the level the crust stands at (m), under
/// `precipitation` (mm/yr).
pub(super) fn erode(grid: &Grid, params: GenParams, crust: &[f32], precipitation: &[f32]) -> Eroded {
    let n = grid.len();
    let noise = Fbm2::new(Stream::new(params.seed, "planet/erosion"), params.shape, ROUGHNESS_WAVELENGTH, 5, 0.5);
    // The crust's level is as rough as the land starts out: drainage never meets smooth ground.
    let roughness: Vec<f64> = grid.field(|i| {
        let (x, y) = grid.center(i);
        ROUGHNESS * noise.get(x, y)
    });
    let ceiling: Vec<f64> = (0..n).map(|i| crust[i] as f64 + if crust[i] > 0.0 { roughness[i] } else { 0.0 }).collect();
    let mut h: Vec<f64> = (0..n)
        .map(|i| if crust[i] <= 0.0 { ceiling[i] } else { (INITIAL_HEIGHT + ROUGHNESS + roughness[i]).min(ceiling[i]) })
        .collect();
    let mut sediment = vec![0.0f64; n];
    let rain_weight: Vec<f64> = precipitation.iter().map(|&p| p as f64 / REFERENCE_RAINFALL).collect();
    let steps = (DURATION / TIME_STEP).round() as usize;
    let dt = TIME_STEP;
    let mut flow = Flow::new(grid, &h);
    let mut stamps = Stamps::new(n);
    let routing = Stream::new(params.seed, "planet/erosion routing");
    for step in 0..steps {
        flow.route(grid, &h, routing.hash2(step as i64, 0));
        let old = h.clone();
        let mut raised = vec![0.0f64; n];
        let drainage = spread_drainage(grid, &flow, &rain_weight);
        // Uplift and stream-power incision, from the outlets up.
        for &i in &flow.order {
            let i = i as usize;
            let u = (UPLIFT_RATE * dt).min((ceiling[i] - h[i]).max(0.0));
            raised[i] = u;
            let r = flow.receiver[i] as usize;
            if flow.water[i] - h[i] > FLOODED || r == i {
                h[i] += u;
                continue;
            }
            let base = if flow.ocean[r] { 0.0 } else { h[r].max(flow.water[r].min(h[i])) };
            let f = ERODIBILITY * dt * libm::sqrt(drainage[i]) / flow.distance[i];
            h[i] = ((h[i] + u + f * base) / (1.0 + f)).max(base.min(h[i] + u));
        }
        landslide(grid, &mut h, &flow);
        diffuse(grid, &mut h, &flow.ocean, dt);
        deposit(grid, &mut h, &old, &raised, &flow, &mut sediment, &mut stamps);
    }
    if log::log_enabled!(log::Level::Debug) {
        let land: Vec<usize> = (0..n).filter(|&i| ceiling[i] > 0.0).collect();
        let cut = land.iter().map(|&i| ceiling[i] - h[i]).sum::<f64>() / land.len().max(1) as f64;
        log::debug!("erosion: the land lies on average {cut:.0} m below the crust's level");
    }
    Eroded { elevation: h.iter().map(|&v| v as f32).collect(), sediment: sediment.iter().map(|&v| v as f32).collect() }
}

/// Drainage area (m², weighted by rainfall), spread over all the neighbours downhill in
/// proportion to the slope (multiple flow directions, Quinn et al. 1991): smooth over open slopes, concentrated
/// where the ground converges. (Following only the receivers would concentrate it into lines
/// one cell wide, cutting parallel gullies along the grid.)
fn spread_drainage(grid: &Grid, flow: &Flow, rain_weight: &[f64]) -> Vec<f64> {
    let area = (CELL_SIZE * CELL_SIZE) as f64;
    let mut drainage: Vec<f64> = rain_weight.iter().map(|w| w * area).collect();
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

/// Slopes steeper than the critical slope fail: each cell (from the lowest up) stands at most
/// that steeply above its neighbours, so the ground between valleys comes down as they cut.
fn landslide(grid: &Grid, h: &mut [f64], flow: &Flow) {
    for &i in &flow.order {
        let i = i as usize;
        for (d, n) in grid.neighbours(i) {
            let base = if flow.ocean[n] { 0.0 } else { h[n] };
            let limit = base + CRITICAL_SLOPE * STEP[d] as f64 * CELL_SIZE as f64;
            if h[i] > limit && base < h[i] {
                h[i] = limit;
            }
        }
    }
}

/// Marks on cells, cleared all at once.
struct Stamps {
    stamp: Vec<u32>,
    current: u32,
}

impl Stamps {
    fn new(n: usize) -> Self {
        Stamps { stamp: vec![0; n], current: 0 }
    }

    /// Clears every mark.
    fn next(&mut self) {
        self.current += 1;
    }

    /// Marks a cell; whether it wasn't marked.
    fn mark(&mut self, i: usize) -> bool {
        let fresh = self.stamp[i] != self.current;
        self.stamp[i] = self.current;
        fresh
    }
}

/// Hillslope diffusion of the land (explicit, in as many sub-steps as stability needs).
fn diffuse(grid: &Grid, h: &mut Vec<f64>, ocean: &[bool], dt: f64) {
    let dx2 = (CELL_SIZE * CELL_SIZE) as f64;
    let substeps = (DIFFUSIVITY * dt / dx2 / DIFFUSION_LIMIT).ceil().max(1.0) as usize;
    let k = DIFFUSIVITY * dt / substeps as f64 / dx2;
    let w = grid.w;
    for _ in 0..substeps {
        let cur = &*h;
        // The sea's surface bounds the land, not the sea floor.
        let at = |n: usize| if ocean[n] { 0.0 } else { cur[n] };
        *h = grid.field(|i| {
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
    }
}

/// Carries the sediment eroded this step (the ground lowered from `old`, after it was
/// `raised`) down to the sea, where it builds deltas. (It passes through lakes: filling them
/// flat would leave the drainage nothing to follow but the grid. The drainage stage silts up
/// the shallow ones at the end.)
fn deposit(
    grid: &Grid,
    h: &mut [f64],
    old: &[f64],
    raised: &[f64],
    flow: &Flow,
    sediment: &mut [f64],
    stamps: &mut Stamps,
) {
    let area = (CELL_SIZE * CELL_SIZE) as f64;
    let mut load = vec![0.0f64; h.len()];
    for &i in flow.order.iter().rev() {
        let i = i as usize;
        if flow.ocean[i] {
            continue;
        }
        let eroded = (old[i] + raised[i] - h[i]).max(0.0);
        sediment[i] = (sediment[i] - eroded).max(0.0);
        let carried = load[i] + eroded * area;
        let r = flow.receiver[i] as usize;
        if r == i {
            continue;
        }
        if flow.ocean[r] {
            settle_at_sea(grid, h, sediment, &flow.ocean, r, carried, stamps);
        } else {
            load[r] += carried;
        }
    }
}

/// Lets sediment reaching the sea at `mouth` settle as a delta: it fills the sea floor up to
/// the delta's depth, from the mouth outwards.
fn settle_at_sea(
    grid: &Grid,
    h: &mut [f64],
    sediment: &mut [f64],
    ocean: &[bool],
    mouth: usize,
    mut volume: f64,
    stamps: &mut Stamps,
) {
    let area = (CELL_SIZE * CELL_SIZE) as f64;
    stamps.next();
    stamps.mark(mouth);
    let mut queue = VecDeque::from([mouth]);
    let mut seen = 1;
    while let Some(cell) = queue.pop_front() {
        let room = (-DELTA_DEPTH - h[cell]).max(0.0) * area;
        let laid = volume.min(room);
        h[cell] += laid / area;
        sediment[cell] += laid / area;
        volume -= laid;
        if volume <= 0.0 || seen >= DELTA_CELLS {
            // Whatever is left spreads over the open sea floor, too thinly to matter.
            return;
        }
        for (_, n) in grid.neighbours(cell) {
            if ocean[n] && stamps.mark(n) {
                seen += 1;
                queue.push_back(n);
            }
        }
    }
}
