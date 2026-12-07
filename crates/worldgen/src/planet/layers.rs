//! The planet's layers as stored: fixed-point integers, which keeps `planet.bin` small and
//! makes a freshly simulated planet identical to one read back. Most layers have a value per
//! cell of the planet's grid; the climate has its own, coarser grid.

use super::cell::{Cell, Ores, Rock, Soil};
use super::climate::Climate;
use super::drainage::NO_FLOW;
use super::grid::{Grid, OFFSETS};

/// Stored unit of heights (elevation, water level), in metres.
const HEIGHT_UNIT: f32 = 0.1;
/// Stored unit of sediment thickness, in metres.
const SEDIMENT_UNIT: f32 = 0.01;
/// Stored unit of temperatures, in °C.
const TEMPERATURE_UNIT: f32 = 0.01;
/// Stored unit of precipitation, in mm/yr.
const PRECIPITATION_UNIT: f32 = 1.0;
/// Stored unit of discharge, in m³/s.
const DISCHARGE_UNIT: f32 = 1.0e-3;
/// Bits of the `water_flags` layer.
const SEA: u8 = 1;
const SALT: u8 = 2;

/// The simulation's results, one value per cell, row-major from the south-west (the climate's
/// on its own grid).
pub(super) struct Fields {
    pub elevation: Vec<f32>,
    pub rock: Vec<Rock>,
    pub plate: Vec<u16>,
    pub sediment: Vec<f32>,
    pub sea: Vec<bool>,
    pub water: Vec<f32>,
    /// Index into the neighbour offsets, or `NO_FLOW`.
    pub flow: Vec<u8>,
    /// Index into the neighbour offsets, or `NO_FLOW`.
    pub source: Vec<u8>,
    pub discharge: Vec<f32>,
    pub course: Vec<[i8; 2]>,
    pub salt: Vec<bool>,
    pub soil: Vec<Soil>,
    pub ores: Vec<Ores>,
    pub climate: Climate,
}

/// The planet's layers, each row-major from the south-west, in the units above. This is what
/// `planet.bin` stores: any change to it needs a new `PLANET_FORMAT_VERSION`.
#[derive(Clone, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Layers {
    elevation: Vec<i16>,
    rock: Vec<Rock>,
    plate: Vec<u16>,
    sediment: Vec<u16>,
    water: Vec<i16>,
    /// `SEA` and `SALT`.
    water_flags: Vec<u8>,
    /// The flow direction in the low four bits, a distributary's source in the high four.
    drain: Vec<u8>,
    discharge: Vec<u32>,
    course: Vec<[i8; 2]>,
    soil: Vec<Soil>,
    ores: Vec<Ores>,
    /// On the climate's grid: mean temperature at sea level, its seasonal swing, and the
    /// yearly precipitation.
    sea_level_temperature: Vec<i16>,
    swing: Vec<u16>,
    precipitation: Vec<u16>,
}

fn to_i16(v: &[f32], unit: f32) -> Vec<i16> {
    v.iter().map(|&x| (x / unit).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16).collect()
}

fn to_u16(v: &[f32], unit: f32) -> Vec<u16> {
    v.iter().map(|&x| (x / unit).round().clamp(0.0, u16::MAX as f32) as u16).collect()
}

fn direction(code: u8) -> Option<(i32, i32)> {
    (code != NO_FLOW).then(|| OFFSETS[code as usize])
}

impl Layers {
    pub fn quantise(f: Fields) -> Self {
        Layers {
            elevation: to_i16(&f.elevation, HEIGHT_UNIT),
            rock: f.rock,
            plate: f.plate,
            sediment: to_u16(&f.sediment, SEDIMENT_UNIT),
            water: to_i16(&f.water, HEIGHT_UNIT),
            water_flags: f
                .sea
                .iter()
                .zip(&f.salt)
                .map(|(&sea, &salt)| (sea as u8 * SEA) | (salt as u8 * SALT))
                .collect(),
            drain: f.flow.iter().zip(&f.source).map(|(&flow, &source)| flow | source << 4).collect(),
            discharge: f
                .discharge
                .iter()
                .map(|&q| (q / DISCHARGE_UNIT).round().clamp(0.0, u32::MAX as f32) as u32)
                .collect(),
            course: f.course,
            soil: f.soil,
            ores: f.ores,
            sea_level_temperature: to_i16(&f.climate.temperature, TEMPERATURE_UNIT),
            swing: to_u16(&f.climate.swing, TEMPERATURE_UNIT),
            precipitation: to_u16(&f.climate.precipitation, PRECIPITATION_UNIT),
        }
    }

    /// Whether every layer has `n` cells, and the climate's `climate` cells.
    pub fn have_len(&self, n: usize, climate: usize) -> bool {
        let Layers {
            elevation,
            rock,
            plate,
            sediment,
            water,
            water_flags,
            drain,
            discharge,
            course,
            soil,
            ores,
            sea_level_temperature,
            swing,
            precipitation,
        } = self;
        [
            elevation.len(),
            rock.len(),
            plate.len(),
            sediment.len(),
            water.len(),
            water_flags.len(),
            drain.len(),
            discharge.len(),
            course.len(),
            soil.len(),
            ores.len(),
        ]
        .iter()
        .all(|&len| len == n)
            && [sea_level_temperature.len(), swing.len(), precipitation.len()].iter().all(|&len| len == climate)
    }

    /// The climate, on its grid.
    pub fn climate(&self, grid: Grid) -> Climate {
        let unit = |v: &[u16], u: f32| v.iter().map(|&x| x as f32 * u).collect();
        Climate {
            grid,
            temperature: self.sea_level_temperature.iter().map(|&x| x as f32 * TEMPERATURE_UNIT).collect(),
            swing: unit(&self.swing, TEMPERATURE_UNIT),
            precipitation: unit(&self.precipitation, PRECIPITATION_UNIT),
        }
    }

    /// A cell's elevation, in metres.
    pub fn elevation(&self, i: usize) -> f32 {
        self.elevation[i] as f32 * HEIGHT_UNIT
    }

    /// Everything about cell `i`, whose centre is at `(x, y)` (blocks), under `climate`.
    pub fn cell(&self, i: usize, (x, y): (f64, f64), climate: &Climate) -> Cell {
        let elevation = self.elevation(i);
        let (temperature, swing, precipitation) = climate.at(x, y, elevation);
        Cell {
            elevation,
            rock: self.rock[i],
            plate: self.plate[i],
            sediment: self.sediment[i] as f32 * SEDIMENT_UNIT,
            temperature,
            swing,
            precipitation,
            sea: self.water_flags[i] & SEA != 0,
            water: self.water[i] as f32 * HEIGHT_UNIT,
            flow: direction(self.drain[i] & 0xf),
            source: direction(self.drain[i] >> 4),
            discharge: self.discharge[i] as f32 * DISCHARGE_UNIT,
            course: self.course[i],
            salt: self.water_flags[i] & SALT != 0,
            soil: self.soil[i],
            ores: self.ores[i],
        }
    }
}
