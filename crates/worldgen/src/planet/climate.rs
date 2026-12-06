//! Stages 3 and 5 of the planet simulation: the climate.
//!
//! - **Temperature** at sea level falls from the equator to the poles, as Earth's zonal mean
//!   does, and with height at the standard lapse rate. Its seasonal swing grows with latitude
//!   and away from the sea, which moderates it.
//! - **Precipitation** comes from moisture the prevailing winds carry along each latitude
//!   (trade winds, westerlies, polar easterlies). Over the sea the air takes up moisture, the
//!   more the warmer it is; it rains out along the way, more where large-scale air rises (the
//!   tropics and the storm tracks) than under the subtropical highs, and much more where the
//!   wind is forced up a slope: windward slopes are wet, and their lee lies in a rain shadow.
//!
//! Distances moisture travels are Earth's, shrunk with the planet (by about 600).

use super::CELL_SIZE;
use super::grid::Grid;

/// Mean sea-level temperature at the equator, in °C.
const EQUATOR_TEMPERATURE: f64 = 27.0;
/// Mean sea-level temperature at the poles, in °C.
const POLE_TEMPERATURE: f64 = -20.0;
/// Shape of the fall from the equator to the poles: temperature falls with the latitude to
/// this power (fitted to Earth's zonal means).
const LATITUDE_EXPONENT: f64 = 1.8;
/// Fall of temperature with height (the standard atmosphere's), in °C per metre.
const LAPSE_RATE: f64 = 0.0065;
/// Seasonal swing (half the yearly range) over the sea: at the equator, and added at the
/// poles (× sin² latitude), in °C.
const SEA_SWING: (f64, f64) = (1.0, 7.0);
/// Seasonal swing far inland: at the equator, and added at the poles, in °C.
const LAND_SWING: (f64, f64) = (2.0, 26.0);

/// Potential evapotranspiration at 0 °C, in mm/yr.
const PET_AT_ZERO: f64 = 330.0;
/// Rise of the potential evapotranspiration per °C, in mm/yr.
const PET_PER_DEGREE: f64 = 45.0;
/// Air over warm sea holds moisture for this much yearly precipitation at 15 °C, in mm.
const MOISTURE_15C: f64 = 2000.0;
/// Air holds about 7 % more moisture per °C (Clausius–Clapeyron).
const MOISTURE_PER_DEGREE: f64 = 0.07;
/// Distance over which air at full wind speed rains out its moisture (e-folding), in blocks
/// (Earth's ~5000 km, shrunk).
const MOISTURE_LENGTH: f64 = 8000.0;
/// Distance over which air over the sea takes up moisture, in blocks.
const EVAPORATION_LENGTH: f64 = 2500.0;
/// Share of the rain on land that evaporates again and feeds the air.
const RECYCLING: f64 = 0.5;
/// Slower winds carry moisture less far; the wind speed (0–1) counts as at least this.
const MIN_WIND: f64 = 0.5;
/// Extra rain per unit of slope the wind climbs (forced ascent).
const OROGRAPHIC: f64 = 40.0;
/// Distance over which the air's sea influence on seasons fades inland (e-folding), in
/// blocks.
const MARINE_LENGTH: f64 = 2000.0;
/// Latitudes (degrees) and widths of the bands where large-scale air rises: the tropical
/// convergence zone and the storm tracks; and their strengths.
const RISING_BANDS: [(f64, f64, f64); 2] = [(0.0, 10.0, 1.35), (52.0, 12.0, 0.85)];
/// Rain factor where air neither rises nor sinks much (subtropical highs, poles).
const BASE_RAIN: f64 = 0.25;
/// East–west wind speed (in units of the strongest) below which air moves either way.
const CALM_WIND: f64 = 0.5;
/// Strength of the northward or southward part of the winds, relative to the east–west part.
const MERIDIONAL_WIND: f64 = 0.5;
/// Passes of smoothing of the results (air mixing across the wind), one cell each.
const MIXING_PASSES: usize = 16;

pub(super) struct Climate {
    /// Mean temperature, in °C.
    pub temperature: Vec<f32>,
    /// Seasonal swing of temperature (half the yearly range), in °C. The warmest time is
    /// midsummer of the cell's hemisphere.
    pub swing: Vec<f32>,
    /// Yearly precipitation, in mm.
    pub precipitation: Vec<f32>,
}

/// The climate over a terrain (`elevation` in metres; the sea is below 0).
pub(super) fn simulate(grid: &Grid, elevation: &[f32]) -> Climate {
    let n = grid.len();
    let mut rows: Vec<Band> = (0..grid.h).map(|y| Band::new(grid, y)).collect();
    // Where winds blow apart (two rows each upwind of the other, at 30°), neither takes air
    // from the other.
    for y in 0..rows.len() {
        if let Some(u) = rows[y].upwind_row
            && rows[u].upwind_row == Some(y)
        {
            rows[y].upwind_row = None;
            rows[u].upwind_row = None;
        }
    }
    let mut temperature = vec![0.0; n];
    let mut swing = vec![0.0; n];
    let mut precipitation = vec![0.0; n];
    // The air leaving each cell.
    let mut air = vec![Air::default(); n];
    for y in row_order(&rows) {
        let band = &rows[y];
        let row = grid.index(0, y);
        // Near the calm latitudes the wind is weak and variable: blend air moving either way.
        let east = (1.0 + (band.u / CALM_WIND).clamp(-1.0, 1.0)) / 2.0;
        let mut out = vec![Air::default(); grid.w];
        for (dir, share) in [(1, east), (-1, 1.0 - east)] {
            if share > 0.0 {
                let upwind = band.upwind_row.map(|u| {
                    let r = grid.index(0, u)..grid.index(0, u) + grid.w;
                    (&air[r.clone()], &elevation[r])
                });
                let run = march(band, &elevation[row..row + grid.w], upwind, dir);
                for (o, r) in out.iter_mut().zip(run) {
                    o.add(r, share);
                }
            }
        }
        for (x, o) in out.into_iter().enumerate() {
            let i = row + x;
            air[i] = o;
            precipitation[i] = o.rain as f32;
            temperature[i] = (band.sea_level_t - LAPSE_RATE * elevation[i].max(0.0) as f64) as f32;
            swing[i] = (band.sea_swing + (1.0 - o.marine) * (band.land_swing - band.sea_swing)) as f32;
        }
    }
    for _ in 0..MIXING_PASSES {
        precipitation = blur(grid, &precipitation);
        swing = blur(grid, &swing);
    }
    Climate { temperature, swing, precipitation }
}

/// The air leaving a cell, and the rain it left there.
#[derive(Copy, Clone, Default)]
struct Air {
    /// Moisture, as the yearly rain it would give at the base rate (mm).
    moisture: f64,
    /// The sea's influence (1 over the sea, fading inland).
    marine: f64,
    rain: f64,
}

impl Air {
    fn add(&mut self, other: Air, share: f64) {
        self.moisture += other.moisture * share;
        self.marine += other.marine * share;
        self.rain += other.rain * share;
    }
}

/// Carries air along a row in one direction (`dir` = ±1, east or west), taking in air from the
/// row upwind (`upwind`: its air and elevation, if any) in proportion to the wind's northward or southward part.
fn march(band: &Band, elevation: &[f32], upwind: Option<(&[Air], &[f32])>, dir: i64) -> Vec<Air> {
    let w = elevation.len() as i64;
    let dx = CELL_SIZE as f64;
    let total = band.u.abs() + band.v.abs();
    let across = if upwind.is_some() && total > 0.0 { band.v.abs() / total } else { 0.0 };
    let along = 1.0 - across;
    let reach = MOISTURE_LENGTH * band.speed.max(MIN_WIND);
    let t_at = |x: usize| band.sea_level_t - LAPSE_RATE * elevation[x].max(0.0) as f64;
    let mut out = vec![Air::default(); elevation.len()];

    // Two laps around the world: the first brings the air to equilibrium, the second records.
    let start = (0..w).find(|&x| elevation[x as usize] < 0.0).unwrap_or(0);
    let (mut moisture, mut marine) = (moisture_capacity(t_at(start as usize)), 1.0);
    for k in 1..=2 * w {
        let x = (start + k * dir).rem_euclid(w) as usize;
        let prev = (start + (k - 1) * dir).rem_euclid(w) as usize;
        let mut e_prev = elevation[prev].max(0.0) as f64;
        if let Some((up, up_elevation)) = upwind {
            moisture = along * moisture + across * up[x].moisture;
            marine = along * marine + across * up[x].marine;
            e_prev = along * e_prev + across * up_elevation[x].max(0.0) as f64;
        }
        let e = elevation[x] as f64;
        let lift = ((e.max(0.0) - e_prev) / dx).max(0.0);
        let rain = moisture * band.rising * (1.0 + OROGRAPHIC * lift);
        moisture -= (rain * dx / reach).min(moisture);
        if e < 0.0 {
            moisture += (moisture_capacity(t_at(x)) - moisture) * dx / EVAPORATION_LENGTH;
            marine += (1.0 - marine) * dx / MARINE_LENGTH;
        } else {
            moisture += RECYCLING * rain * dx / reach;
            marine *= 1.0 - dx / MARINE_LENGTH;
        }
        if k > w {
            out[x] = Air { moisture, marine, rain };
        }
    }
    out
}

/// One pass of smoothing over the 4 neighbours (air also mixes across the wind).
fn blur(grid: &Grid, v: &[f32]) -> Vec<f32> {
    grid.field(|i| {
        let at = |d| grid.neighbour(i, d).map_or(v[i], |n| v[n]);
        0.5 * v[i] + 0.125 * (at(0) + at(2) + at(4) + at(6))
    })
}

/// What a latitude's climate starts from.
struct Band {
    sea_level_t: f64,
    sea_swing: f64,
    land_swing: f64,
    /// Surface wind (east, north), in units of the strongest.
    u: f64,
    v: f64,
    speed: f64,
    /// The row the wind's northward or southward part comes from, if any.
    upwind_row: Option<usize>,
    /// How readily the air rains: more where it rises on a large scale.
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
        let v = MERIDIONAL_WIND * u * lat.signum();
        let upwind_row = match v {
            v if v > 0.0 && y > 0 => Some(y - 1),
            v if v < 0.0 && y + 1 < grid.h => Some(y + 1),
            _ => None,
        };
        Band {
            sea_level_t: EQUATOR_TEMPERATURE
                - (EQUATOR_TEMPERATURE - POLE_TEMPERATURE) * libm::pow(deg / 90.0, LATITUDE_EXPONENT),
            sea_swing: SEA_SWING.0 + SEA_SWING.1 * sin2,
            land_swing: LAND_SWING.0 + LAND_SWING.1 * sin2,
            u,
            v,
            speed: libm::sqrt(u * u + v * v),
            upwind_row,
            rising: BASE_RAIN
                + RISING_BANDS
                    .iter()
                    .map(|&(at, width, s)| {
                        let z = (deg - at) / width;
                        s * libm::exp(-0.5 * z * z)
                    })
                    .sum::<f64>(),
        }
    }
}

/// The rows in an order where each comes after the row its wind comes from.
fn row_order(rows: &[Band]) -> Vec<usize> {
    let upwind = |y: usize| rows[y].upwind_row;
    let mut done = vec![false; rows.len()];
    let mut order = Vec::with_capacity(rows.len());
    for y in 0..rows.len() {
        let mut chain = vec![y];
        while let Some(u) = upwind(*chain.last().unwrap()).filter(|&u| !done[u]) {
            chain.push(u);
        }
        for &c in chain.iter().rev() {
            if !done[c] {
                done[c] = true;
                order.push(c);
            }
        }
    }
    order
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
