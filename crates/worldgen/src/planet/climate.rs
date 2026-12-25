//! Stages 3 and 5 of the planet simulation: the climate, on a coarse grid of its own (climate
//! varies over kilometres; finer grids interpolate it).
//!
//! - **Temperature** at sea level falls from the equator to the poles, as Earth's zonal mean
//!   does; the ground is colder with height at the standard lapse rate. Its seasonal swing
//!   grows with latitude and with distance downwind of the sea, which moderates it.
//! - **Precipitation** comes from moisture the prevailing winds carry (trade winds,
//!   westerlies, polar easterlies, each with its northward or southward part), solved as a
//!   steady state of transport: the wind carries the air's moisture, eddies mix it (diffusion),
//!   the air takes it up over the sea (the more the warmer the sea: Clausius–Clapeyron) and
//!   rains it out, more where large-scale air rises (the tropics and the storm tracks) than
//!   under the subtropical highs, more where the wind climbs the terrain and less where it
//!   descends: windward slopes are wet and their lee lies in a rain shadow. Part of the rain on
//!   land evaporates again and feeds the air.
//!
//! Distances moisture travels are Earth's, shrunk as the continents are (by about 1200). The
//! winds vary smoothly with latitude, so the fields have no seams.

use super::RELIEF_SCALE;
use super::grid::Grid;

/// Edge length of the climate's cells, in blocks.
pub(super) const CLIMATE_CELL: i32 = 128;

/// Mean sea-level temperature at the equator, in °C.
const EQUATOR_TEMPERATURE: f64 = 27.0;
/// Mean sea-level temperature at the poles, in °C.
const POLE_TEMPERATURE: f64 = -20.0;
/// Shape of the fall from the equator to the poles: temperature falls with the latitude to
/// this power (fitted to Earth's zonal means).
const LATITUDE_EXPONENT: f64 = 1.8;
/// Fall of temperature with height (the standard atmosphere's), in °C per metre of the height
/// mountains stand for ([`RELIEF_SCALE`]).
const LAPSE_RATE: f64 = 0.0065;
/// Ground whose warmest month is colder than this (°C) is above the treeline: no trees grow,
/// and soils are tundra's (the treeline's warmest month: about 10 °C on Earth).
pub(crate) const TREELINE_SUMMER: f64 = 10.0;
/// Seasonal swing (half the yearly range) over the sea: at the equator, and added at the
/// poles (× sin² latitude), in °C.
const SEA_SWING: (f64, f64) = (1.0, 7.0);
/// Seasonal swing far inland: at the equator, and added at the poles, in °C.
const LAND_SWING: (f64, f64) = (2.0, 26.0);

/// Potential evapotranspiration at 0 °C, in mm/yr.
const PET_AT_ZERO: f64 = 330.0;
/// Rise of the potential evapotranspiration per °C, in mm/yr.
const PET_PER_DEGREE: f64 = 45.0;
/// Air over warm sea holds moisture for this much yearly precipitation at 15 °C (at the base
/// rain rate), in mm.
const MOISTURE_15C: f64 = 1500.0;
/// Air holds about 7 % more moisture per °C (Clausius–Clapeyron).
const MOISTURE_PER_DEGREE: f64 = 0.07;
/// Distance over which air at the strongest wind rains out its moisture at the base rate
/// (e-folding), in blocks (Earth's ~5000 km, shrunk).
const MOISTURE_LENGTH: f64 = 4000.0;
/// Distance over which air over the sea at the strongest wind takes up moisture, in blocks.
const EVAPORATION_LENGTH: f64 = 1250.0;
/// Share of the rain on land that evaporates again and feeds the air.
const RECYCLING: f64 = 0.35;
/// Eddy diffusivity of the air, in blocks² per block travelled at the strongest wind: mixing
/// spreads moisture about √(this × distance) across the wind.
const EDDY_DIFFUSIVITY: f64 = 150.0;
/// Latitudes (degrees) and widths of the bands where large-scale air rises: the tropical
/// convergence zone and the storm tracks; and their strengths.
const RISING_BANDS: [(f64, f64, f64); 2] = [(0.0, 10.0, 1.0), (52.0, 12.0, 0.9)];
/// Rain factor where air neither rises nor sinks much (the poles).
const BASE_RAIN: f64 = 0.25;
/// Latitude (degrees) and width of the band where air sinks under the subtropical highs, and
/// how much it takes from the rain factor there: the subtropical deserts.
const SINKING_BAND: (f64, f64, f64) = (26.0, 9.0, 0.22);
/// Strength of the northward or southward part of the winds, relative to the east–west part.
const MERIDIONAL_WIND: f64 = 0.5;
/// Extra rain per unit of slope the wind climbs (forced ascent), or less where it descends.
const OROGRAPHIC: f64 = 8.0;
/// Most and least that the terrain multiplies the rain by.
const OROGRAPHIC_RANGE: (f64, f64) = (0.35, 4.0);
/// Distance over which the sea's influence on seasons fades downwind over land (e-folding),
/// in blocks.
const MARINE_LENGTH: f64 = 1000.0;
/// Distance over which air over the sea takes on its influence, in blocks.
const MARINE_RECOVERY: f64 = 250.0;
/// The transport solver stops when no cell changes by more than this share.
const TOLERANCE: f64 = 1.0e-5;
/// Most sweeps of the transport solver.
const MAX_SWEEPS: usize = 2000;

/// The climate on its grid.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Climate {
    pub grid: Grid,
    /// Mean temperature at sea level, in °C (1D by latitude row, length `grid.h`).
    pub temperature: Vec<f32>,
    /// Seasonal swing of temperature (half the yearly range), in °C. The warmest time is
    /// midsummer of the cell's hemisphere.
    pub swing: Vec<f32>,
    /// Yearly precipitation, in mm.
    pub precipitation: Vec<f32>,
}

/// The climate over a terrain (`elevation` on `terrain`'s grid, in metres; the sea is below 0).
pub(super) fn simulate(terrain: &Grid, elevation: &[f32]) -> Climate {
    let grid = Grid::covering(terrain.shape, CLIMATE_CELL);
    let (land, sea) = coarsen(&grid, terrain, elevation);
    let bands: Vec<Band> = (0..grid.h).map(|y| Band::new(&grid, y)).collect();
    let n = grid.len();
    let wind: Vec<(f64, f64)> = (0..n).map(|i| bands[i / grid.w].wind).collect();

    // How readily each cell's air rains: the latitude's rising air, and the terrain's lift.
    let rain_rate: Vec<f64> = (0..n)
        .map(|i| {
            let (u, v) = wind[i];
            let (gx, gy) = gradient(&grid, &land, i);
            let lift = OROGRAPHIC * (u * gx + v * gy);
            bands[i / grid.w].rising * (1.0 + lift).clamp(OROGRAPHIC_RANGE.0, OROGRAPHIC_RANGE.1)
        })
        .collect();
    // Moisture: taken up over the sea towards what the air holds, rained out everywhere, part
    // of it given back over land.
    let moisture = transport(&grid, &wind, |i| {
        let t = bands[i / grid.w].sea_level_t;
        let s = sea[i] as f64;
        let rain = rain_rate[i] / MOISTURE_LENGTH;
        Exchange {
            rate: s / EVAPORATION_LENGTH,
            target: moisture_capacity(t),
            loss: rain * (1.0 - (1.0 - s) * RECYCLING),
        }
    });
    // The sea's influence on seasons.
    let marine = transport(&grid, &wind, |i| {
        let s = sea[i] as f64;
        Exchange { rate: s / MARINE_RECOVERY, target: 1.0, loss: (1.0 - s) / MARINE_LENGTH }
    });
    Climate {
        temperature: bands.iter().map(|b| b.sea_level_t as f32).collect(),
        swing: (0..n)
            .map(|i| {
                let b = &bands[i / grid.w];
                (b.sea_swing + (1.0 - marine[i].clamp(0.0, 1.0)) * (b.land_swing - b.sea_swing)) as f32
            })
            .collect(),
        precipitation: (0..n).map(|i| (moisture[i] * rain_rate[i]) as f32).collect(),
        grid,
    }
}

/// How much colder the air is this much higher (m), in °C.
pub(crate) fn cooling(height: f64) -> f64 {
    LAPSE_RATE * RELIEF_SCALE * height
}

/// The climate of each cell of a finer grid.
pub(super) struct Local {
    /// Mean temperature, in °C (at the cell's height).
    pub temperature: Vec<f32>,
    /// Seasonal swing of temperature, in °C.
    pub swing: Vec<f32>,
    /// Yearly precipitation, in mm.
    pub precipitation: Vec<f32>,
}

impl Climate {
    /// The climate at a world position (blocks) whose ground stands at `elevation` (m):
    /// the mean temperature (°C), its seasonal swing (°C) and the yearly precipitation (mm).
    pub fn at(&self, x: f64, y: f64, elevation: f32) -> (f32, f32, f32) {
        let g = &self.grid;
        let fx = x / g.cell - 0.5;
        let fy = (y - g.shape.min_block_y() as f64) / g.cell - 0.5;
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let c0 = (x0 as i64).rem_euclid(g.w as i64) as usize;
        let c1 = (x0 as i64 + 1).rem_euclid(g.w as i64) as usize;
        let r0 = (y0 as i64).clamp(0, g.h as i64 - 1) as usize;
        let r1 = (y0 as i64 + 1).clamp(0, g.h as i64 - 1) as usize;
        let (i00, i10, i01, i11) = (r0 * g.w + c0, r0 * g.w + c1, r1 * g.w + c0, r1 * g.w + c1);
        let bilinear = |field: &[f32]| -> f32 {
            let a = field[i00] as f64 + (field[i10] as f64 - field[i00] as f64) * tx;
            let b = field[i01] as f64 + (field[i11] as f64 - field[i01] as f64) * tx;
            (a + (b - a) * ty) as f32
        };
        let t0 = self.temperature[r0] as f64;
        let t1 = self.temperature[r1] as f64;
        let sea_temp = (t0 + (t1 - t0) * ty) as f32;
        (sea_temp - cooling(elevation.max(0.0) as f64) as f32, bilinear(&self.swing), bilinear(&self.precipitation))
    }

    /// The climate of each cell of `grid`, whose ground stands at `elevation` (m).
    pub fn local(&self, grid: &Grid, elevation: &[f32]) -> Local {
        let n = grid.len();
        let mut temperature = vec![0.0f32; n];
        let mut swing = vec![0.0f32; n];
        let mut precipitation = vec![0.0f32; n];
        let threads = std::thread::available_parallelism().map_or(1, |k| k.get());
        let chunk = n.div_ceil(threads).max(1);
        std::thread::scope(|s| {
            for (k, ((t, sw), pr)) in temperature
                .chunks_mut(chunk)
                .zip(swing.chunks_mut(chunk))
                .zip(precipitation.chunks_mut(chunk))
                .enumerate()
            {
                let start = k * chunk;
                s.spawn(move || {
                    for j in 0..t.len() {
                        let i = start + j;
                        let (x, y) = grid.center(i);
                        (t[j], sw[j], pr[j]) = self.at(x, y, elevation[i]);
                    }
                });
            }
        });
        Local { temperature, swing, precipitation }
    }
}

impl Local {
    /// Logs how precipitation is distributed over the land (`elevation` above 0), for tuning.
    pub fn log_land_precipitation(&self, elevation: &[f32]) {
        if !log::log_enabled!(log::Level::Debug) {
            return;
        }
        let land: Vec<f32> =
            self.precipitation.iter().zip(elevation).filter(|&(_, &e)| e > 0.0).map(|(&p, _)| p).collect();
        let bins = [0.0, 250.0, 500.0, 1000.0, 1500.0, 2500.0, 4000.0, f32::INFINITY];
        let shares: Vec<String> = bins
            .windows(2)
            .map(|b| {
                let count = land.iter().filter(|&&p| p >= b[0] && p < b[1]).count();
                format!("{}–{}: {:.0} %", b[0], b[1], 100.0 * count as f64 / land.len().max(1) as f64)
            })
            .collect();
        let max = land.iter().fold(0.0f32, |a, &b| a.max(b));
        log::debug!("climate: precipitation on land (max {max:.0} mm): {}", shares.join(", "));
    }
}

/// Mean land height (m, the sea counting as 0) and share of sea of each climate cell, from a
/// finer terrain.
fn coarsen(grid: &Grid, terrain: &Grid, elevation: &[f32]) -> (Vec<f64>, Vec<f32>) {
    let mut land = vec![0.0f64; grid.len()];
    let mut sea = vec![0.0f32; grid.len()];
    let mut count = vec![0u32; grid.len()];
    for (i, &e) in elevation.iter().enumerate() {
        let c = grid.at(terrain.center(i));
        land[c] += e.max(0.0) as f64;
        sea[c] += (e < 0.0) as u32 as f32;
        count[c] += 1;
    }
    for c in 0..grid.len() {
        let k = count[c].max(1);
        land[c] /= k as f64;
        sea[c] /= k as f32;
    }
    (land, sea)
}

/// The terrain's gradient at a cell (rise over run, east and north), from its neighbours.
fn gradient(grid: &Grid, h: &[f64], i: usize) -> (f64, f64) {
    let at = |d| grid.neighbour(i, d).map(|n| h[n]);
    let diff = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => (a - b) / (2.0 * grid.cell),
        (Some(a), None) => (a - h[i]) / grid.cell,
        (None, Some(b)) => (h[i] - b) / grid.cell,
        (None, None) => 0.0,
    };
    (diff(at(0), at(4)), diff(at(2), at(6)))
}

/// What a cell's air exchanges with the surface: it relaxes towards `target` at `rate`, and
/// loses a share `loss` of what it holds (both per block travelled at the strongest wind).
struct Exchange {
    rate: f64,
    target: f64,
    loss: f64,
}

/// The steady state of a quantity the wind carries (`wind`: east and north, in units of the
/// strongest) and eddies mix, with each cell's exchange: upwind differences, solved by
/// Gauss–Seidel sweeps in alternating directions (fast where the wind carries it far).
fn transport(grid: &Grid, wind: &[(f64, f64)], exchange: impl Fn(usize) -> Exchange) -> Vec<f64> {
    let n = grid.len();
    let dx = grid.cell;
    let d = EDDY_DIFFUSIVITY / (dx * dx);
    let ex: Vec<Exchange> = (0..n).map(exchange).collect();
    let mut q: Vec<f64> = ex.iter().map(|e| if e.rate > 0.0 { e.target } else { 0.0 }).collect();
    let (w, h) = (grid.w, grid.h);
    for sweep in 0..MAX_SWEEPS {
        let mut change: f64 = 0.0;
        let (east, north) = (sweep % 2 == 0, sweep % 4 < 2);
        for k in 0..h {
            let y = if north { k } else { h - 1 - k };
            for j in 0..w {
                let x = if east { j } else { w - 1 - j };
                let i = y * w + x;
                let (u, v) = wind[i];
                let e = &ex[i];
                // Upwind neighbours (in X, wrapping; in Y, none past a wall).
                let upx = if u > 0.0 { (x + w - 1) % w } else { (x + 1) % w };
                let upy = if v > 0.0 { y.checked_sub(1) } else { (y + 1 < h).then_some(y + 1) };
                let (ax, ay) = (u.abs() / dx, upy.map_or(0.0, |_| v.abs() / dx));
                let mut num = ax * q[y * w + upx] + upy.map_or(0.0, |uy| ay * q[uy * w + x]) + e.rate * e.target;
                let mut den = ax + ay + e.rate + e.loss;
                for nb in [Some(y * w + (x + 1) % w), Some(y * w + (x + w - 1) % w)]
                    .into_iter()
                    .chain([y.checked_sub(1), (y + 1 < h).then_some(y + 1)].map(|r| r.map(|r| r * w + x)))
                    .flatten()
                {
                    num += d * q[nb];
                    den += d;
                }
                let new = if den > 0.0 { num / den } else { q[i] };
                change = change.max((new - q[i]).abs() / new.abs().max(1e-9));
                q[i] = new;
            }
        }
        if change < TOLERANCE {
            log::debug!("climate: transport converged in {} sweeps", sweep + 1);
            break;
        }
    }
    q
}

/// What a latitude's climate starts from.
struct Band {
    sea_level_t: f64,
    sea_swing: f64,
    land_swing: f64,
    /// Surface wind (east, north), in units of the strongest.
    wind: (f64, f64),
    /// How readily the air rains: more where it rises on a large scale, less where it sinks.
    rising: f64,
}

impl Band {
    fn new(grid: &Grid, y: usize) -> Self {
        let lat = grid.latitude(grid.index(0, y));
        let deg = lat.abs().to_degrees();
        let sin2 = libm::sin(lat) * libm::sin(lat);
        // East to west in the trades and polar easterlies, west to east in the westerlies;
        // calm at the equator, at 30° and at 60°. The trades and polar easterlies also blow
        // towards the equator, the westerlies away from it.
        let u = -libm::sin(6.0 * lat.abs());
        let v = -MERIDIONAL_WIND * libm::sin(6.0 * lat);
        Band {
            sea_level_t: EQUATOR_TEMPERATURE
                - (EQUATOR_TEMPERATURE - POLE_TEMPERATURE) * libm::pow(deg / 90.0, LATITUDE_EXPONENT),
            sea_swing: SEA_SWING.0 + SEA_SWING.1 * sin2,
            land_swing: LAND_SWING.0 + LAND_SWING.1 * sin2,
            wind: (u, v),
            rising: {
                let band = |(at, width, s): (f64, f64, f64)| {
                    let z = (deg - at) / width;
                    s * libm::exp(-0.5 * z * z)
                };
                BASE_RAIN + RISING_BANDS.into_iter().map(band).sum::<f64>() - band(SINKING_BAND)
            },
        }
    }
}

/// Potential evapotranspiration at a mean temperature (°C), in mm/yr: how much water the
/// ground and plants would give off if they had it.
pub(super) fn evapotranspiration(t: f64) -> f64 {
    (PET_AT_ZERO + PET_PER_DEGREE * t).max(0.0)
}

/// How much moisture air over the sea takes up at a temperature, as yearly precipitation in
/// mm.
fn moisture_capacity(t: f64) -> f64 {
    MOISTURE_15C * libm::exp(MOISTURE_PER_DEGREE * (t - 15.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    #[test]
    fn windward_slopes_are_wetter_than_their_lee() {
        // A north–south range across the westerlies, in an ocean.
        let shape = WorldShape::new(256, 256).unwrap();
        let terrain = Grid::new(shape, 64).unwrap();
        let ridge_x = shape.circumference_blocks() as f64 / 2.0;
        let lat_y = |deg: f64| libm::sin(deg.to_radians()) * shape.max_block_y() as f64;
        let elevation: Vec<f32> = (0..terrain.len())
            .map(|i| {
                let (x, y) = terrain.center(i);
                let d = (x - ridge_x).abs();
                if d < 3000.0 && (y - lat_y(45.0)).abs() < 2500.0 { 600.0 - d as f32 * 0.15 } else { -200.0 }
            })
            .collect();
        let c = simulate(&terrain, &elevation);
        let p = |x: f64| c.grid.sample(&c.precipitation, x, lat_y(45.0));
        let (windward, lee, sea) = (p(ridge_x - 1500.0), p(ridge_x + 2000.0), p(ridge_x - 15000.0));
        assert!(windward > 1.5 * sea && lee < 0.7 * windward, "{windward} {lee} {sea}");
        assert!(c.precipitation.iter().all(|&p| p.is_finite() && p >= 0.0));
    }
}
