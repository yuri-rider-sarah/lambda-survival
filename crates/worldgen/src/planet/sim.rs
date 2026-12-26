//! The planet simulation: runs the stages in order (design doc §7).

use super::grid::Grid;
use super::layers::{Fields, Layers};
use super::{Planet, climate, drainage, erosion, placers, soils, tectonics};
use crate::GenParams;
use crate::rock::{GeologyMap, Strata};

pub(super) fn simulate(params: GenParams, grid: Grid) -> Planet {
    let t = std::time::Instant::now();
    let tect = tectonics::simulate(params, &grid);
    log::debug!("tectonics: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let first = climate::simulate(&grid, &tect.level);
    log::debug!("climate: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let rain = grid.resample(&first.grid, &first.precipitation);
    drop(first);
    let mut geology = GeologyMap::new(tect.structure_grid, &tect.structure);
    let strata = Strata::new(params);
    let rock = |x: f64, y: f64, z: f64| strata.exposed(&geology, (x, y, z));
    let eroded = erosion::erode(&grid, params, &tect.level, &tect.uplift, &rain, &rock);
    drop(rain);
    let (built, plate) = (tect.rock, tect.plate);
    log::debug!("erosion: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let global = climate::simulate(&grid, &eroded.elevation);
    let climate = global.local(&grid, &eroded.elevation);
    climate.log_land_precipitation(&eroded.elevation);
    log::debug!("climate: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let drained = drainage::simulate(params, &grid, &eroded.elevation, &eroded.erosion_rate, &climate);
    log::debug!("drainage: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    geology.fit_volcanoes(&grid, &drained.ground);
    let bedrock: Vec<f32> = drained.ground.iter().zip(&drained.sediment).map(|(g, s)| g - s).collect();
    let rock = geology.provinces(&grid, &bedrock, &built);
    log::debug!("geology: {:.2} s", t.elapsed().as_secs_f64());
    let t = std::time::Instant::now();
    let soil = soils::simulate(
        &grid,
        &soils::SoilInput {
            elevation: &drained.ground,
            erosion: &eroded.erosion_rate,
            sea: &drained.sea,
            water: &drained.water,
            sediment: &drained.sediment,
            temperature: &climate.temperature,
            swing: &climate.swing,
            precipitation: &climate.precipitation,
        },
    );
    let lake: Vec<bool> = (0..grid.len()).map(|i| !drained.sea[i] && drained.water[i] > drained.ground[i]).collect();
    let placers = placers::simulate(
        &grid,
        &placers::PlacerInput {
            strata: &strata,
            geology: &geology,
            bedrock: &bedrock,
            erosion: &eroded.erosion_rate,
            lake: &lake,
            order: &drained.order,
            flow: &drained.flow,
            source: &drained.source,
        },
    );
    log::debug!("soils and placers: {:.2} s", t.elapsed().as_secs_f64());
    let layers = Layers::quantise(Fields {
        elevation: drained.ground,
        rock,
        plate: plate.iter().map(|&p| p as u16).collect(),
        sediment: drained.sediment,
        climate: global,
        sea: drained.sea,
        water: drained.water,
        flow: drained.flow,
        source: drained.source,
        discharge: drained.discharge,
        course: drained.course,
        salt: drained.salt,
        soil,
        gold: placers.gold,
        tin: placers.tin,
        flint: placers.flint,
    });
    Planet::from_layers(params.shape, layers, geology).expect("the simulation fills every layer")
}
