//! Stage 7 of the planet simulation, first half: soils, from climate, slope and what lies
//! beneath.
//!
//! The rules follow the main soil orders: frozen ground where summers are cold, desert soils
//! where evaporation far outstrips rain, peat in cool waterlogged lowlands, podzols under cool
//! humid forests, laterite in the wet tropics, black steppe soils (chernozem) in the
//! semi-arid grasslands and red savanna soils in the dry tropics, alluvium on river plains,
//! thin rocky soils on steep slopes, and brown earths elsewhere.

use super::grid::Grid;
use super::{Soil, climate};

/// Slopes steeper than this (rise over run) hold only thin, rocky soil.
const STEEP: f64 = 0.7;
/// Ground whose warmest month is colder than this (°C) is tundra.
const TUNDRA_SUMMER: f64 = 10.0;
/// Below this aridity index (precipitation over potential evapotranspiration) is desert.
const DESERT_ARIDITY: f64 = 0.2;
/// Below this aridity index is semi-arid (steppe or savanna).
const SEMI_ARID: f64 = 0.65;
/// Above this aridity index is humid.
const HUMID: f64 = 1.0;
/// Above this aridity index, cool flat ground is waterlogged (peat).
const WATERLOGGED: f64 = 1.5;
/// Slopes gentler than this can be waterlogged.
const FLAT: f64 = 0.03;
/// Mean temperatures below this (°C) are cool (podzol, peat).
const COOL: f64 = 8.0;
/// Mean temperatures above this (°C) are tropical (laterite, savanna); steppes are cooler.
const TROPICAL: f64 = 20.0;
/// Sediment at least this thick (m) on gentle slopes is an alluvial plain.
const ALLUVIUM: f64 = 2.0;
/// Slopes gentler than this can be alluvial plains.
const PLAIN: f64 = 0.05;

pub(super) struct SoilInput<'a> {
    pub elevation: &'a [f32],
    pub water: &'a [f32],
    pub sediment: &'a [f32],
    pub temperature: &'a [f32],
    pub swing: &'a [f32],
    pub precipitation: &'a [f32],
}

pub(super) fn simulate(grid: &Grid, input: &SoilInput) -> Vec<Soil> {
    grid.field(|i| {
        let e = input.elevation[i] as f64;
        if e < 0.0 && input.water[i] >= 0.0 || input.water[i] > input.elevation[i] {
            return Soil::None;
        }
        let slope = grid
            .neighbours(i)
            .map(|(d, n)| {
                (e - input.elevation[n] as f64).abs() / (super::grid::STEP[d] as f64 * super::CELL_SIZE as f64)
            })
            .fold(0.0, f64::max);
        let t = input.temperature[i] as f64;
        let summer = t + input.swing[i] as f64;
        let pet = climate::evapotranspiration(t);
        let aridity = if pet > 0.0 { input.precipitation[i] as f64 / pet } else { f64::INFINITY };
        if slope > STEEP {
            Soil::Rocky
        } else if summer < TUNDRA_SUMMER {
            Soil::Tundra
        } else if aridity < DESERT_ARIDITY {
            Soil::Desert
        } else if input.sediment[i] as f64 >= ALLUVIUM && slope < PLAIN {
            Soil::Alluvial
        } else if aridity > WATERLOGGED && t < COOL && slope < FLAT {
            Soil::Peat
        } else if t > TROPICAL && aridity > HUMID {
            Soil::Laterite
        } else if aridity < SEMI_ARID && t <= TROPICAL {
            Soil::Chernozem
        } else if aridity < SEMI_ARID {
            Soil::Savanna
        } else if t < COOL && aridity > HUMID {
            Soil::Podzol
        } else {
            Soil::BrownEarth
        }
    })
}
