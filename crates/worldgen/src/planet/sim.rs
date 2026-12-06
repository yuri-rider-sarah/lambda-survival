//! The planet simulation: runs the stages in order (design doc §7).

use super::grid::Grid;
use super::layers::{Fields, Layers};
use super::{Planet, climate, drainage, erosion, ores, soils, tectonics};
use crate::GenParams;

pub(super) fn simulate(params: GenParams, grid: Grid) -> Planet {
    let t = std::time::Instant::now();
    let tect = tectonics::simulate(params, &grid);
    log::debug!("tectonics: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let climate = climate::simulate(&grid, &tect.elevation);
    log::debug!("climate: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let eroded = erosion::erode(&grid, params, &tect.elevation, &climate.precipitation);
    log::debug!("erosion: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let climate = climate::simulate(&grid, &eroded.elevation);
    log::debug!("climate: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let drained = drainage::simulate(params, &grid, &eroded.elevation, &climate);
    let sediment: Vec<f32> = eroded.sediment.iter().zip(&drained.silt).map(|(a, b)| a + b).collect();
    log::debug!("drainage: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let soil = soils::simulate(
        &grid,
        &soils::SoilInput {
            elevation: &drained.ground,
            water: &drained.water,
            sediment: &sediment,
            temperature: &climate.temperature,
            swing: &climate.swing,
            precipitation: &climate.precipitation,
        },
    );
    let ores = ores::simulate(
        params,
        &grid,
        &ores::OreInput {
            rock: &tect.rock,
            soil: &soil,
            sediment: &sediment,
            salt: &drained.salt,
            discharge: &drained.discharge,
            order: &drained.order,
            flow: &drained.flow,
            precipitation: &climate.precipitation,
        },
    );
    log::debug!("soils and ores: {:.2} s", t.elapsed().as_secs_f64());
    let layers = Layers::quantise(Fields {
        elevation: drained.ground,
        rock: tect.rock,
        plate: tect.plate.iter().map(|&p| p as u16).collect(),
        sediment,
        temperature: climate.temperature,
        swing: climate.swing,
        precipitation: climate.precipitation,
        sea: drained.sea,
        water: drained.water,
        flow: drained.flow,
        discharge: drained.discharge,
        course: drained.course,
        salt: drained.salt,
        soil,
        ores,
    });
    Planet { shape: params.shape, width: grid.w, height: grid.h, layers }
}
