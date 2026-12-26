//! The planet's layers as stored: packed fixed-point integers, which keeps `planet.bin` and
//! in-memory storage compact (~11 bytes/cell) and makes a freshly simulated planet bit-identical
//! to one read back. Most layers have a value per cell of the planet's grid; climate has its
//! own coarser grid (and sea-level temperature is 1D by latitude row).

use super::cell::{Cell, Rock, Soil};
use super::climate::Climate;
use super::drainage::NO_FLOW;
use super::grid::{Grid, OFFSETS};

/// Stored unit of heights (elevation, water level), in metres.
const HEIGHT_UNIT: f32 = 0.1;
/// Stored unit of sediment thickness, in metres (0..127.5 m in `u8`).
const SEDIMENT_UNIT: f32 = 0.5;
/// Stored unit of temperatures, in °C.
const TEMPERATURE_UNIT: f32 = 0.01;
/// Stored unit of precipitation, in mm/yr.
const PRECIPITATION_UNIT: f32 = 1.0;

/// Bits of the `water_placers` layer: the sea, a salt lake, and how rich gravel is in gold,
/// tin and flint: its square root (most gravel is poor), from 0 to [`RICHEST`].
const SEA_BIT: u16 = 1 << 0;
const SALT_BIT: u16 = 1 << 1;
const GOLD_SHIFT: u32 = 2;
const TIN_SHIFT: u32 = 5;
const FLINT_SHIFT: u32 = 8;
const RICHEST: u16 = 7;

/// Minimum non-zero discharge represented by the 16-bit unsigned float (`2^-14 ≈ 6e-5 m³/s`).
const DISCHARGE_MIN: f32 = 1.0 / 16384.0;
/// Maximum discharge represented by the 16-bit unsigned float (`~131,000 m³/s`).
const DISCHARGE_MAX: f32 = 131_000.0;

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
    /// How rich gravel is in gold, tin and flint (0–1).
    pub gold: Vec<f32>,
    pub tin: Vec<f32>,
    pub flint: Vec<f32>,
    pub climate: Climate,
}

/// The planet's packed layers, each row-major from the south-west. Any change to this layout
/// bumps `PLANET_FORMAT_VERSION`.
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct Layers {
    pub elevation: Vec<i16>,
    /// Low 4 bits: `Rock as u8`; high 4 bits: `Soil as u8`.
    pub rock_soil: Vec<u8>,
    pub plate: Vec<u16>,
    /// Sediment thickness in units of `SEDIMENT_UNIT` (0.5 m).
    pub sediment: Vec<u8>,
    pub water: Vec<i16>,
    /// `SEA_BIT`, `SALT_BIT`, and the richness in gold, tin and flint from their shifts.
    pub water_placers: Vec<u16>,
    /// Low 4 bits: flow direction (`0..=NO_FLOW`); high 4 bits: distributary source (`0..=NO_FLOW`).
    pub drain: Vec<u8>,
    /// Discharge packed as a 16-bit unsigned float (5-bit exponent, 11-bit mantissa).
    pub discharge: Vec<u16>,
    /// Course offset `[dx, dy]` packed as two signed 4-bit nibbles (`-8..=7`).
    pub course: Vec<u8>,
    /// 1D sea-level temperature per climate latitude row (`climate.grid.h`).
    pub sea_level_temperature: Vec<i16>,
    /// 2D seasonal swing on the climate grid (`climate.grid.len()`).
    pub swing: Vec<u16>,
    /// 2D yearly precipitation on the climate grid (`climate.grid.len()`).
    pub precipitation: Vec<u16>,
}

fn to_i16(v: &[f32], unit: f32) -> Vec<i16> {
    v.iter().map(|&x| (x / unit).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16).collect()
}

fn to_u16(v: &[f32], unit: f32) -> Vec<u16> {
    v.iter().map(|&x| (x / unit).round().clamp(0.0, u16::MAX as f32) as u16).collect()
}

fn to_u8(v: &[f32], unit: f32) -> Vec<u8> {
    v.iter().map(|&x| (x / unit).round().clamp(0.0, u8::MAX as f32) as u8).collect()
}

/// Packs a non-negative discharge (m³/s) into 16 bits (0 = zero; else 5-bit biased exponent
/// `1..=31` covering `2^-14..2^17` and top 11 mantissa bits of `f32`, ~0.05% precision).
fn pack_discharge(q: f32) -> u16 {
    if !q.is_finite() || q < DISCHARGE_MIN {
        return 0;
    }
    let clamped = q.min(DISCHARGE_MAX);
    let bits = clamped.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    let biased = (exp + 15).clamp(1, 31) as u16;
    let mant = ((bits >> 12) & 0x7FF) as u16;
    (biased << 11) | mant
}

/// Unpacks a 16-bit discharge value back to m³/s.
#[inline]
fn unpack_discharge(u: u16) -> f32 {
    if u == 0 {
        return 0.0;
    }
    let exp = ((u >> 11) as i32 - 15 + 127) as u32;
    let mant = ((u & 0x7FF) as u32) << 12;
    f32::from_bits((exp << 23) | mant)
}

#[inline]
fn pack_course(c: [i8; 2]) -> u8 {
    let x = (c[0].clamp(-8, 7) as u8) & 0x0F;
    let y = (c[1].clamp(-8, 7) as u8) & 0x0F;
    x | (y << 4)
}

#[inline]
fn unpack_course(b: u8) -> [i8; 2] {
    [((b << 4) as i8) >> 4, (b as i8) >> 4]
}

#[inline]
fn direction(code: u8) -> Option<(i32, i32)> {
    (code < NO_FLOW).then(|| OFFSETS[code as usize])
}

impl Layers {
    pub fn quantise(f: Fields) -> Self {
        Layers {
            elevation: to_i16(&f.elevation, HEIGHT_UNIT),
            rock_soil: f.rock.iter().zip(&f.soil).map(|(&r, &s)| (r as u8) | ((s as u8) << 4)).collect(),
            plate: f.plate,
            sediment: to_u8(&f.sediment, SEDIMENT_UNIT),
            water: to_i16(&f.water, HEIGHT_UNIT),
            water_placers: (0..f.sea.len())
                .map(|i| {
                    let richness =
                        |share: f32| (share.sqrt() * RICHEST as f32).round().clamp(0.0, RICHEST as f32) as u16;
                    (f.sea[i] as u16 * SEA_BIT)
                        | (f.salt[i] as u16 * SALT_BIT)
                        | (richness(f.gold[i]) << GOLD_SHIFT)
                        | (richness(f.tin[i]) << TIN_SHIFT)
                        | (richness(f.flint[i]) << FLINT_SHIFT)
                })
                .collect(),
            drain: f.flow.iter().zip(&f.source).map(|(&flow, &source)| flow | (source << 4)).collect(),
            discharge: f.discharge.iter().map(|&q| pack_discharge(q)).collect(),
            course: f.course.iter().map(|&c| pack_course(c)).collect(),
            sea_level_temperature: to_i16(&f.climate.temperature, TEMPERATURE_UNIT),
            swing: to_u16(&f.climate.swing, TEMPERATURE_UNIT),
            precipitation: to_u16(&f.climate.precipitation, PRECIPITATION_UNIT),
        }
    }

    /// Validates all layer lengths and packed enum/direction codes so corrupted `planet.bin`
    /// files can never panic during reads.
    pub fn validate(&self, n: usize, climate_rows: usize, climate_cells: usize) -> Result<(), &'static str> {
        let ok_len = [
            self.elevation.len(),
            self.rock_soil.len(),
            self.plate.len(),
            self.sediment.len(),
            self.water.len(),
            self.water_placers.len(),
            self.drain.len(),
            self.discharge.len(),
            self.course.len(),
        ]
        .iter()
        .all(|&len| len == n)
            && self.sea_level_temperature.len() == climate_rows
            && self.swing.len() == climate_cells
            && self.precipitation.len() == climate_cells;
        if !ok_len {
            return Err("wrong layer length");
        }
        if self.drain.iter().any(|&b| (b & 0x0F) > NO_FLOW || (b >> 4) > NO_FLOW) {
            return Err("invalid drainage direction code");
        }
        if self.rock_soil.iter().any(|&b| Rock::from_u8(b & 0x0F).is_none() || Soil::from_u8(b >> 4).is_none()) {
            return Err("invalid rock or soil code");
        }
        Ok(())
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
    #[inline]
    pub fn elevation(&self, i: usize) -> f32 {
        self.elevation[i] as f32 * HEIGHT_UNIT
    }

    /// Everything about cell `i`, whose centre is at `(x, y)` (blocks), under `climate`.
    pub fn cell(&self, i: usize, (x, y): (f64, f64), climate: &Climate) -> Cell {
        let elevation = self.elevation(i);
        let (temperature, swing, precipitation) = climate.at(x, y, elevation);
        let rs = self.rock_soil[i];
        let wp = self.water_placers[i];
        let richness = |shift: u32| {
            let root = ((wp >> shift) & RICHEST) as f32 / RICHEST as f32;
            root * root
        };
        let dr = self.drain[i];
        Cell {
            elevation,
            rock: Rock::from_u8(rs & 0x0F).expect("validated"),
            plate: self.plate[i],
            sediment: self.sediment[i] as f32 * SEDIMENT_UNIT,
            temperature,
            swing,
            precipitation,
            sea: wp & SEA_BIT != 0,
            water: self.water[i] as f32 * HEIGHT_UNIT,
            flow: direction(dr & 0x0F),
            source: direction(dr >> 4),
            discharge: unpack_discharge(self.discharge[i]),
            course: unpack_course(self.course[i]),
            salt: wp & SALT_BIT != 0,
            soil: Soil::from_u8(rs >> 4).expect("validated"),
            gold: richness(GOLD_SHIFT),
            tin: richness(TIN_SHIFT),
            flint: richness(FLINT_SHIFT),
        }
    }
}
