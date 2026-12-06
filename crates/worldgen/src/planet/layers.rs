//! The planet's layers as stored: fixed-point integers, which keeps `planet.bin` small and
//! makes a freshly simulated planet identical to one read back.

use super::cell::{Cell, Ores, Rock, Soil};
use super::drainage::NO_FLOW;
use super::grid::OFFSETS;

/// Stored unit of heights (elevation, water level), in metres.
const HEIGHT_UNIT: f32 = 0.1;
/// Stored unit of sediment thickness, in metres.
const SEDIMENT_UNIT: f32 = 0.01;
/// Stored unit of temperatures, in °C.
const TEMPERATURE_UNIT: f32 = 0.01;
/// Stored unit of precipitation, in mm/yr.
const PRECIPITATION_UNIT: f32 = 1.0;
/// Stored unit of discharge, in m³/s.
const DISCHARGE_UNIT: f32 = 1.0e-4;

/// The simulation's results, one value per cell, row-major from the south-west.
pub(super) struct Fields {
    pub elevation: Vec<f32>,
    pub rock: Vec<Rock>,
    pub plate: Vec<u16>,
    pub sediment: Vec<f32>,
    pub temperature: Vec<f32>,
    pub swing: Vec<f32>,
    pub precipitation: Vec<f32>,
    pub sea: Vec<bool>,
    pub water: Vec<f32>,
    /// Index into the neighbour offsets, or `NO_FLOW`.
    pub flow: Vec<u8>,
    pub discharge: Vec<f32>,
    pub course: Vec<[i8; 2]>,
    pub salt: Vec<bool>,
    pub soil: Vec<Soil>,
    pub ores: Vec<Ores>,
}

/// The planet's layers, each row-major from the south-west, in the units above. This is what
/// `planet.bin` stores: any change to it needs a new `PLANET_FORMAT_VERSION`.
#[derive(Clone, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Layers {
    elevation: Vec<i16>,
    rock: Vec<Rock>,
    plate: Vec<u16>,
    sediment: Vec<u16>,
    temperature: Vec<i16>,
    swing: Vec<u16>,
    precipitation: Vec<u16>,
    sea: Vec<bool>,
    water: Vec<i16>,
    flow: Vec<u8>,
    discharge: Vec<u32>,
    course: Vec<[i8; 2]>,
    salt: Vec<bool>,
    soil: Vec<Soil>,
    ores: Vec<Ores>,
}

fn to_i16(v: &[f32], unit: f32) -> Vec<i16> {
    v.iter().map(|&x| (x / unit).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16).collect()
}

fn to_u16(v: &[f32], unit: f32) -> Vec<u16> {
    v.iter().map(|&x| (x / unit).round().clamp(0.0, u16::MAX as f32) as u16).collect()
}

impl Layers {
    pub fn quantise(f: Fields) -> Self {
        Layers {
            elevation: to_i16(&f.elevation, HEIGHT_UNIT),
            rock: f.rock,
            plate: f.plate,
            sediment: to_u16(&f.sediment, SEDIMENT_UNIT),
            temperature: to_i16(&f.temperature, TEMPERATURE_UNIT),
            swing: to_u16(&f.swing, TEMPERATURE_UNIT),
            precipitation: to_u16(&f.precipitation, PRECIPITATION_UNIT),
            sea: f.sea,
            water: to_i16(&f.water, HEIGHT_UNIT),
            flow: f.flow,
            discharge: f
                .discharge
                .iter()
                .map(|&q| (q / DISCHARGE_UNIT).round().clamp(0.0, u32::MAX as f32) as u32)
                .collect(),
            course: f.course,
            salt: f.salt,
            soil: f.soil,
            ores: f.ores,
        }
    }

    /// Whether every layer has `n` cells.
    pub fn have_len(&self, n: usize) -> bool {
        let Layers {
            elevation,
            rock,
            plate,
            sediment,
            temperature,
            swing,
            precipitation,
            sea,
            water,
            flow,
            discharge,
            course,
            salt,
            soil,
            ores,
        } = self;
        [
            elevation.len(),
            rock.len(),
            plate.len(),
            sediment.len(),
            temperature.len(),
            swing.len(),
            precipitation.len(),
            sea.len(),
            water.len(),
            flow.len(),
            discharge.len(),
            course.len(),
            salt.len(),
            soil.len(),
            ores.len(),
        ]
        .iter()
        .all(|&len| len == n)
    }

    /// A cell's elevation, in metres.
    pub fn elevation(&self, i: usize) -> f32 {
        self.elevation[i] as f32 * HEIGHT_UNIT
    }

    pub fn cell(&self, i: usize) -> Cell {
        Cell {
            elevation: self.elevation(i),
            rock: self.rock[i],
            plate: self.plate[i],
            sediment: self.sediment[i] as f32 * SEDIMENT_UNIT,
            temperature: self.temperature[i] as f32 * TEMPERATURE_UNIT,
            swing: self.swing[i] as f32 * TEMPERATURE_UNIT,
            precipitation: self.precipitation[i] as f32 * PRECIPITATION_UNIT,
            sea: self.sea[i],
            water: self.water[i] as f32 * HEIGHT_UNIT,
            flow: (self.flow[i] != NO_FLOW).then(|| OFFSETS[self.flow[i] as usize]),
            discharge: self.discharge[i] as f32 * DISCHARGE_UNIT,
            course: self.course[i],
            salt: self.salt[i],
            soil: self.soil[i],
            ores: self.ores[i],
        }
    }
}
