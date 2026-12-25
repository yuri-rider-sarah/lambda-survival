//! Stage 6 of the planet simulation: drainage.
//!
//! Runoff is what rain leaves after evapotranspiration (Budyko's curve, in Fu's form, from the
//! potential evapotranspiration of the temperature). It flows down the drainage tree, through
//! lakes where the ground has depressions (shallow ones have silted up into flats). A lake
//! whose inflow can't make up for what evaporates from it at its spill level shrinks until it
//! does, and has no outflow: a closed basin, salt. Rivers carry the accumulated discharge; their courses are smoothed through the
//! cells, so that chunk generation can carve channels that meet across chunk borders.

use super::climate::{self, Local};
use super::flow::{FLOODED, Flow, SEA_LEVEL};
use super::grid::{Grid, OFFSETS};
use super::{coast, delta};
use crate::GenParams;
use crate::noise::Fbm2;
use crate::rng::Stream;

/// A depression at least this deep (m) holds a lake; shallower ones have silted up into flats.
const LAKE_DEPTH: f64 = 3.0;
/// Depth of a closed lake over its lowest flooded ground, at least, in metres.
const CLOSED_LAKE_DEPTH: f64 = 1.0;
/// Open water evaporates this much more than the potential evapotranspiration of land.
const OPEN_WATER_EVAPORATION: f64 = 1.1;
/// Seconds in a year.
const YEAR: f64 = 365.25 * 86_400.0;
/// Rivers carry the flow of catchments this many times larger than their own. The planet is
/// tiny (1/611 of Earth's circumference), and its whole land gives off a few cubic metres of
/// water a second: real runoff from its catchments would make creeks of all its rivers. They
/// stand for the rivers of larger catchments, as its mountains stand for larger mountains
/// (about the geometric mean of its catchments' areas and Earth's). Every gain and loss of
/// water is scaled alike, lakes' evaporation too, so lakes balance as they would unscaled
/// (the sediment rivers carry is scaled less: `delta::SEDIMENT_SCALE`).
const RIVER_SCALE: f64 = 400.0;
/// Cells with at least this discharge (m³/s) carry a river, whose course is smoothed.
pub(crate) const RIVER_DISCHARGE: f32 = 0.5;
/// Passes of smoothing of the rivers' courses.
const COURSE_SMOOTHING: usize = 4;
/// A river's course stays this far inside its cell (share of the cell's half-width), so that
/// neighbouring courses don't cross.
const COURSE_LIMIT: f64 = 0.9;
/// How far rivers wander from the cells' centres, in cells.
const MEANDER: f64 = 0.4;
/// Wavelength of rivers' wandering, in blocks.
const MEANDER_WAVELENGTH: f64 = 160.0;
/// The flow direction of cells that drain nowhere (the sea, closed lakes' lowest points).
pub(crate) const NO_FLOW: u8 = 8;

pub(super) struct Drainage {
    /// The ground, with shallow depressions silted up to their spill level (m).
    pub ground: Vec<f32>,
    /// Thickness of loose sediment (deltas, and silt in depressions), in metres.
    pub sediment: Vec<f32>,
    /// Water's surface, in metres: 0 over the sea, a lake's level, or (no water) the ground.
    pub water: Vec<f32>,
    /// Flow direction (an index into [`OFFSETS`]), or [`NO_FLOW`].
    pub flow: Vec<u8>,
    /// Where a distributary leaves its river into the cell: the direction of the cell it
    /// leaves (an index into [`OFFSETS`]), or [`NO_FLOW`].
    pub source: Vec<u8>,
    /// Discharge leaving each cell, in m³/s.
    pub discharge: Vec<f32>,
    /// Where a river crosses each cell, as an offset from its centre in blocks.
    pub course: Vec<[i8; 2]>,
    /// Whether a cell lies under a closed (salt) lake.
    pub salt: Vec<bool>,
    /// Whether a cell is sea.
    pub sea: Vec<bool>,
    /// The land's cells, each before the cells upstream of it.
    pub order: Vec<u32>,
}

/// Drainage over the eroded ground (`elevation`, m), whose rivers carry the sediment of its
/// `erosion` (m/yr) to their deltas.
pub(super) fn simulate(
    params: GenParams,
    grid: &Grid,
    elevation: &[f32],
    erosion: &[f32],
    climate: &Local,
) -> Drainage {
    let n = grid.len();
    let routing = Stream::new(params.seed, "planet/drainage");
    let mut h: Vec<f64> = elevation.iter().map(|&e| e as f64).collect();
    let mut deposits = vec![0.0f64; n];
    let pre_ocean = Flow::new(grid, &h, SEA_LEVEL).ocean;
    coast::shape(grid, &pre_ocean, &mut h, &mut deposits);
    drop(pre_ocean);
    let mut flow = Flow::new(grid, &h, SEA_LEVEL);
    flow.route(grid, &h, routing.hash2(0, 0));
    delta::build(params, grid, &flow, erosion, &mut h, &mut deposits);
    let mut flow = Flow::new(grid, &h, SEA_LEVEL);
    flow.route(grid, &h, routing.hash2(1, 0));
    let area = grid.area();
    // Depressions: connected cells under the filled water's surface.
    let flooded = |i: usize| !flow.ocean[i] && flow.water[i] - h[i] > FLOODED;
    let mut depression = vec![u32::MAX; n];
    let mut depressions: Vec<Vec<usize>> = Vec::new();
    for start in 0..n {
        if flooded(start) && depression[start] == u32::MAX {
            let id = depressions.len() as u32;
            let mut cells = vec![start];
            depression[start] = id;
            let mut k = 0;
            while k < cells.len() {
                for (_, nb) in grid.neighbours(cells[k]) {
                    if flooded(nb) && depression[nb] == u32::MAX {
                        depression[nb] = id;
                        cells.push(nb);
                    }
                }
                k += 1;
            }
            depressions.push(cells);
        }
    }
    // Deep ones hold lakes; shallow ones have silted up into flats at their spill level.
    let mut lake_of = vec![u32::MAX; n];
    let mut lakes: Vec<Vec<usize>> = Vec::new();
    let mut silt = vec![0.0f64; n];
    for cells in depressions {
        if cells.iter().any(|&c| flow.water[c] - h[c] >= LAKE_DEPTH) {
            for &c in &cells {
                lake_of[c] = lakes.len() as u32;
            }
            lakes.push(cells);
        } else {
            for &c in &cells {
                silt[c] = flow.water[c] - h[c];
            }
        }
    }
    let mut ground: Vec<f32> = h.iter().zip(&silt).map(|(&e, &s)| (e + s) as f32).collect();
    let lake = |i: usize| lake_of[i] != u32::MAX;

    // What each cell adds to the flow, in m³/s: runoff from land; rain less evaporation over
    // lakes (which may be negative).
    let gain: Vec<f64> = grid.field(|i| {
        let p = climate.precipitation[i] as f64;
        let pet = climate::evapotranspiration(climate.temperature[i] as f64);
        let mm = if lake(i) {
            p - OPEN_WATER_EVAPORATION * pet
        } else if p > 0.0 {
            p - p * pet / libm::sqrt(p * p + pet * pet)
        } else {
            0.0
        };
        mm * 1e-3 * area / YEAR * RIVER_SCALE
    });

    // Discharge, from the top of the tree down. At a lake's exit, a lake that loses more than
    // it gains closes.
    // Compute each lake's total inflow from surrounding land and total evaporation across all
    // its cells first, so lakes with multiple exit cells under Rho8 balance as a whole.
    let mut discharge = vec![0.0f64; n];
    let mut main_donor = vec![u32::MAX; n];
    let mut water: Vec<f32> = (0..n)
        .map(|i| {
            if flow.ocean[i] {
                SEA_LEVEL as f32
            } else if lake(i) {
                flow.water[i] as f32
            } else {
                ground[i]
            }
        })
        .collect();
    let mut salt = vec![false; n];
    let mut closed = vec![false; lakes.len()];
    let mut lake_inflow = vec![0.0f64; lakes.len()];
    let mut lake_net = vec![0.0f64; lakes.len()];
    for (id, cells) in lakes.iter().enumerate() {
        lake_net[id] = cells.iter().map(|&c| gain[c]).sum();
    }
    for &i in flow.order.iter().rev() {
        let i = i as usize;
        let l = lake_of[i];
        let r = flow.receiver[i] as usize;
        if l != u32::MAX {
            // Accumulate lake balance across all cells; decide once we see an exit.
            let leaves = lake_of[r] != l;
            if leaves {
                let net = lake_inflow[l as usize] + lake_net[l as usize];
                if net < 0.0 {
                    if !closed[l as usize] {
                        closed[l as usize] = true;
                        let spill = lakes[l as usize].iter().map(|&c| flow.water[c]).fold(f64::NEG_INFINITY, f64::max);
                        close_lake(&lakes[l as usize], &h, &gain, net, spill, &mut water, &mut salt);
                    }
                    discharge[i] = 0.0;
                } else {
                    discharge[i] = (discharge[i] + gain[i]).max(0.0);
                }
            } else {
                discharge[i] += gain[i];
            }
        } else {
            discharge[i] += gain[i];
            if lake_of[r] != u32::MAX {
                lake_inflow[lake_of[r] as usize] += discharge[i];
            }
        }
        let closed_lake = l != u32::MAX && closed[l as usize];
        if r != i && !closed_lake {
            discharge[r] += discharge[i];
            if main_donor[r] == u32::MAX || discharge[main_donor[r] as usize] < discharge[i] {
                main_donor[r] = i as u32;
            }
        }
    }
    // Clear discharge inside closed lakes (including dry exposed rim cells) so priority flood's
    // uphill paths never carve rivers running uphill out of a salt basin.
    for (id, cells) in lakes.iter().enumerate() {
        if closed[id] {
            for &c in cells {
                discharge[c] = 0.0;
                main_donor[c] = u32::MAX;
            }
        }
    }

    let mut flow_dir: Vec<u8> = (0..n)
        .map(|i| {
            let r = flow.receiver[i] as usize;
            let closed_cell = lake_of[i] != u32::MAX && closed[lake_of[i] as usize];
            if r == i || flow.ocean[i] || closed_cell { NO_FLOW } else { flow.dir[i] }
        })
        .collect();
    let source = delta::distributaries(
        grid,
        &flow,
        delta::Channels { ground: &mut ground, water: &mut water, flow_dir: &mut flow_dir },
        &deposits,
        &mut discharge,
        &mut main_donor,
    );
    let course = courses(params, grid, &flow_dir, &discharge, &main_donor);
    if log::log_enabled!(log::Level::Debug) {
        let land = (0..n).filter(|&i| !flow.ocean[i]).count().max(1);
        let rivers = |q: f64| (0..n).filter(|&i| !flow.ocean[i] && discharge[i] >= q).count();
        let top = discharge.iter().zip(&flow.ocean).filter(|(_, o)| !**o).map(|(q, _)| *q).fold(0.0, f64::max);
        log::debug!(
            "drainage: rivers on {:.1} % of land cells (≥ 10 m³/s: {:.1} %, ≥ 100: {:.2} %), largest {top:.1} m³/s",
            100.0 * rivers(RIVER_DISCHARGE as f64) as f64 / land as f64,
            100.0 * rivers(10.0) as f64 / land as f64,
            100.0 * rivers(100.0) as f64 / land as f64
        );
    }
    let order = downstream_first(grid, &flow_dir, &flow.ocean);
    Drainage {
        ground,
        sediment: deposits.iter().zip(&silt).map(|(&d, &s)| (d + s) as f32).collect(),
        water,
        flow: flow_dir,
        source,
        discharge: discharge.iter().map(|&q| q.max(0.0) as f32).collect(),
        course,
        salt,
        sea: flow.ocean,
        order,
    }
}

/// The land's cells, each before the cells upstream of it along `flow` (as the drainage ends
/// up: the deltas' channels have changed some directions since the drainage tree was made).
fn downstream_first(grid: &Grid, flow: &[u8], ocean: &[bool]) -> Vec<u32> {
    let n = flow.len();
    let receiver = |i: usize| (flow[i] != NO_FLOW).then(|| grid.neighbour(i, flow[i] as usize)).flatten();
    // Donors of each cell, grouped by cell (counting sort).
    let mut start = vec![0u32; n + 1];
    for i in 0..n {
        if let Some(r) = receiver(i) {
            start[r + 1] += 1;
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut next = start.clone();
    let mut donors = vec![0u32; start[n] as usize];
    for i in 0..n {
        if let Some(r) = receiver(i) {
            donors[next[r] as usize] = i as u32;
            next[r] += 1;
        }
    }
    // From the outlets (cells draining nowhere on land, or into the sea) upstream.
    let mut order: Vec<u32> =
        (0..n).filter(|&i| !ocean[i] && receiver(i).is_none_or(|r| ocean[r])).map(|i| i as u32).collect();
    let mut k = 0;
    while k < order.len() {
        let i = order[k] as usize;
        order.extend(&donors[start[i] as usize..start[i + 1] as usize]);
        k += 1;
    }
    order
}

/// Lowers a closed lake to where evaporation balances its inflow (`deficit`, m³/s, is how far
/// short the inflow falls at the spill level), clamped below `spill`, and marks it salt.
fn close_lake(
    cells: &[usize],
    h: &[f64],
    gain: &[f64],
    deficit: f64,
    spill: f64,
    water: &mut [f32],
    salt: &mut [bool],
) {
    // The lake's loss at the spill level less the deficit is what the inflow makes up for.
    let loss: f64 = cells.iter().map(|&c| (-gain[c]).max(0.0)).sum();
    let inflow = (loss + deficit).max(0.0);
    let mut by_height = cells.to_vec();
    by_height.sort_by(|&a, &b| h[a].total_cmp(&h[b]));
    // Flood the lowest ground until enough evaporates.
    let mut lost = 0.0;
    let mut level = h[by_height[0]];
    for &c in &by_height {
        if lost >= inflow {
            break;
        }
        lost += (-gain[c]).max(0.0);
        level = (h[c] + CLOSED_LAKE_DEPTH).min(spill);
    }
    for &c in cells {
        let wet = h[c] < level;
        water[c] = if wet { level } else { h[c] } as f32;
        salt[c] = wet;
    }
}

/// Smooths the rivers' courses: each river cell's point moves towards the points of the cells
/// up and down its river.
fn courses(params: GenParams, grid: &Grid, flow: &[u8], discharge: &[f64], main_donor: &[u32]) -> Vec<[i8; 2]> {
    let river = |i: usize| discharge[i] >= RIVER_DISCHARGE as f64 && flow[i] != NO_FLOW;
    let limit = COURSE_LIMIT * 0.5;
    // Rivers wander from the cells' centres, smoothly, so they wind rather than follow the grid.
    let stream = Stream::new(params.seed, "planet/meanders");
    let wander = |name| Fbm2::new(stream.child(name), params.shape, MEANDER_WAVELENGTH, 2, 0.5);
    let (wx, wy) = (wander("x"), wander("y"));
    let mut point: Vec<(f64, f64)> = grid.field(|i| {
        if !river(i) {
            return (0.0, 0.0);
        }
        let (x, y) = grid.center(i);
        (MEANDER * wx.get(x, y), MEANDER * wy.get(x, y))
    });
    let mut next = vec![(0.0, 0.0); point.len()];
    for _ in 0..COURSE_SMOOTHING {
        grid.field_into(&mut next, |i| {
            if !river(i) {
                return point[i];
            }
            let (dx, dy) = OFFSETS[flow[i] as usize];
            let p_down = point_of(grid, &point, i, dx, dy);
            let down = (dx as f64 + p_down.0, dy as f64 + p_down.1);
            let up = match main_donor[i] {
                u32::MAX => (-down.0, -down.1),
                d => {
                    let (ux, uy) = grid.delta(i, d as usize);
                    (ux as f64 + point[d as usize].0, uy as f64 + point[d as usize].1)
                }
            };
            let (x, y) = ((2.0 * point[i].0 + down.0 + up.0) / 4.0, (2.0 * point[i].1 + down.1 + up.1) / 4.0);
            (x.clamp(-limit, limit), y.clamp(-limit, limit))
        });
        std::mem::swap(&mut point, &mut next);
    }
    let scale = grid.cell;
    point.iter().map(|&(x, y)| [(x * scale).round() as i8, (y * scale).round() as i8]).collect()
}

/// The point of the neighbour at an offset (none past a wall: the cell's centre).
fn point_of(grid: &Grid, point: &[(f64, f64)], i: usize, dx: i32, dy: i32) -> (f64, f64) {
    grid.offset(i, dx, dy).map_or((0.0, 0.0), |n| point[n])
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    /// A basin 20 m deep in a plain sloping west to the sea, under a given rainfall.
    fn drain(rain: f32) -> (Grid, Drainage) {
        let shape = WorldShape::new(32, 16).unwrap();
        let grid = Grid::new(shape, 32).unwrap();
        let elevation: Vec<f32> = (0..grid.len())
            .map(|i| {
                let (x, y) = grid.xy(i);
                let (dx, dy) = (x as f32 - 20.0, y as f32 - 8.0);
                let basin = (1.0 - (dx * dx + dy * dy) / 16.0).max(0.0) * 20.0;
                if x < 3 { -40.0 } else { 30.0 + x as f32 - basin }
            })
            .collect();
        let n = grid.len();
        let climate = Local { temperature: vec![20.0; n], swing: vec![5.0; n], precipitation: vec![rain; n] };
        let d = simulate(GenParams { seed: 1, shape }, &grid, &elevation, &vec![0.0; n], &climate);
        (grid, d)
    }

    #[test]
    fn wet_basins_overflow_and_dry_ones_close() {
        let (grid, wet) = drain(2000.0);
        let centre = grid.index(20, 8);
        assert!(wet.water[centre] > 20.0 && !wet.salt[centre], "a lake at its spill level");
        let outlet = grid.index(4, 8);
        assert!(wet.discharge[outlet] > 0.0);

        let (_, dry) = drain(100.0);
        assert!(dry.salt[centre], "a closed salt lake");
        assert!(
            dry.water[centre] < wet.water[centre],
            "below the spill level: {} {}",
            dry.water[centre],
            wet.water[centre]
        );
        // Every land cell comes after the cell it drains to.
        let mut seen = vec![false; grid.len()];
        for &i in &wet.order {
            let i = i as usize;
            if wet.flow[i] != NO_FLOW {
                let r = grid.neighbour(i, wet.flow[i] as usize).unwrap();
                assert!(seen[r] || wet.sea[r], "cell {i} before its receiver");
            }
            seen[i] = true;
        }
        assert_eq!(wet.order.len(), wet.sea.iter().filter(|&&s| !s).count());
        // Rivers' courses stay inside their cells.
        assert!(wet.course.iter().all(|c| c[0].abs() < 16 && c[1].abs() < 16));
    }
}
