//! Stage 7 of the planet simulation, first half: soils, from climate, slope and what lies
//! beneath.
//!
//! The rules follow the main soil orders: frozen ground where summers are cold, desert soils
//! where evaporation far outstrips rain, peat in cool waterlogged lowlands, podzols under cool
//! humid forests, laterite in the wet tropics, black steppe soils (chernozem) in the
//! semi-arid grasslands and red savanna soils in the dry tropics, alluvium on river plains,
//! and brown earths elsewhere. Where the ground wears away faster than rock weathers into soil
//! (rising mountains, steep slopes), the rock lies bare.

use super::grid::Grid;
use super::{Soil, climate};

/// Slopes steeper than this (rise over run) hold only thin, rocky soil.
const STEEP: f64 = 0.6;
/// Ground eroding faster than this (m/yr) is bare rock: soil can't form faster (Earth's soil
/// production on bare rock: about 0.05 to 0.3 mm/yr).
const SOIL_PRODUCTION: f64 = 0.25e-3;
/// Below this aridity index (precipitation over potential evapotranspiration) is desert
/// (Köppen's deserts: rain under about half the dry limit, an aridity of about 0.25 to 0.3).
const DESERT_ARIDITY: f64 = 0.28;
/// Below this aridity index is semi-arid (steppe or savanna).
const SEMI_ARID: f64 = 0.65;
/// Above this aridity index is humid.
const HUMID: f64 = 1.0;
/// Above this aridity index, cool flat ground is waterlogged (peat).
const WATERLOGGED: f64 = 1.15;
/// Slopes gentler than this can be waterlogged (the relief is several times steeper than the land
/// it stands for).
const FLAT: f64 = 0.08;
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
    /// Rate at which the ground erodes (m/yr).
    pub erosion: &'a [f32],
    pub sea: &'a [bool],
    pub water: &'a [f32],
    pub sediment: &'a [f32],
    pub temperature: &'a [f32],
    pub swing: &'a [f32],
    pub precipitation: &'a [f32],
}

pub(super) fn simulate(grid: &Grid, input: &SoilInput) -> Vec<Soil> {
    let soil = rules(grid, input);
    if log::log_enabled!(log::Level::Debug) {
        let mut count = [0usize; 16];
        for &s in &soil {
            count[s as usize] += 1;
        }
        let land = (soil.len() - count[Soil::None as usize]).max(1);
        let share = |s: Soil| 100.0 * count[s as usize] as f64 / land as f64;
        let alpine = (0..soil.len())
            .filter(|&i| soil[i] != Soil::None)
            .filter(|&i| ((input.temperature[i] + input.swing[i]) as f64) < climate::TREELINE_SUMMER)
            .count();
        log::debug!(
            "soils: rocky {:.1} %, desert {:.1} %, tundra {:.1} %, alluvial {:.1} %; above the treeline {:.1} %",
            share(Soil::Rocky),
            share(Soil::Desert),
            share(Soil::Tundra),
            share(Soil::Alluvial),
            100.0 * alpine as f64 / land as f64
        );
    }
    soil
}

fn rules(grid: &Grid, input: &SoilInput) -> Vec<Soil> {
    grid.field(|i| {
        let e = input.elevation[i] as f64;
        if input.sea[i] || input.water[i] > input.elevation[i] {
            return Soil::None;
        }
        let slope = grid
            .neighbours(i)
            .map(|(d, n)| (e - input.elevation[n] as f64).abs() / (super::grid::STEP[d] as f64 * grid.cell))
            .fold(0.0, f64::max);
        let t = input.temperature[i] as f64;
        let summer = t + input.swing[i] as f64;
        let pet = climate::evapotranspiration(t);
        let aridity = if pet > 0.0 { input.precipitation[i] as f64 / pet } else { f64::INFINITY };
        if slope > STEEP || input.erosion[i] as f64 > SOIL_PRODUCTION {
            Soil::Rocky
        } else if summer < climate::TREELINE_SUMMER {
            Soil::Tundra
        } else if aridity < DESERT_ARIDITY {
            Soil::Desert
        } else if aridity > WATERLOGGED && t < COOL && slope < FLAT {
            Soil::Peat
        } else if input.sediment[i] as f64 >= ALLUVIUM && slope < PLAIN {
            Soil::Alluvial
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
