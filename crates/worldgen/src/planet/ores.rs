//! Stage 7 of the planet simulation, second half: ore provinces, from the geology.
//!
//! A province is where a kind of deposit can form; chunk generation places the deposits
//! within it. As on Earth: tin around granite batholiths, porphyry copper in volcanic arcs,
//! banded iron in old shields, bog iron in wetlands, coal in the basins beside mountain belts,
//! gold in the river gravels downstream of mountain rocks, and salt in dry closed basins.

use super::drainage::NO_FLOW;
use super::grid::Grid;
use super::{Ores, Rock, Soil};
use crate::GenParams;
use crate::noise::Fbm2;
use crate::rng::Stream;

/// Wavelength of the patchiness of ore provinces, in blocks.
const PATCH_WAVELENGTH: f64 = 3000.0;
/// Share of a host rock's area (roughly) that is an ore province: provinces are where the
/// patch noise exceeds this (-1 to 1).
const PATCH_THRESHOLD: f32 = 0.05;
/// How far (in cells) a tin province reaches beyond its batholith.
const TIN_REACH: i32 = 3;
/// Gold placers need at least this discharge (m³/s) to concentrate in the river's gravel.
const PLACER_DISCHARGE: f32 = 2.0;
/// Gold placers need at least this much sediment, in metres.
const PLACER_SEDIMENT: f32 = 0.5;

pub(super) struct OreInput<'a> {
    pub rock: &'a [Rock],
    pub soil: &'a [Soil],
    pub sediment: &'a [f32],
    pub salt: &'a [bool],
    pub discharge: &'a [f32],
    /// The land's cells, each before the cells upstream of it.
    pub order: &'a [u32],
    /// Flow directions (indices into the neighbour offsets, or `NO_FLOW`).
    pub flow: &'a [u8],
    /// Distributary source directions (indices into the neighbour offsets, or `NO_FLOW`).
    pub source: &'a [u8],
    pub precipitation: &'a [f32],
}

pub(super) fn simulate(params: GenParams, grid: &Grid, input: &OreInput) -> Vec<Ores> {
    let stream = Stream::new(params.seed, "planet/ores");
    let patches = |name: &str| {
        let n = Fbm2::new(stream.child(name), params.shape, PATCH_WAVELENGTH, 3, 0.5);
        grid.field(|i| {
            let (x, y) = grid.center(i);
            n.get(x, y) as f32 > PATCH_THRESHOLD
        })
    };
    let (copper, iron, coal) = (patches("copper"), patches("iron"), patches("coal"));

    // Gold: rivers that drain mountain rock carry it into their gravels (including secondary
    // delta distributaries branching from a gold-bearing apex).
    let mut carries_gold = vec![false; grid.len()];
    for &i in input.order.iter().rev() {
        let i = i as usize;
        if matches!(input.rock[i], Rock::Metamorphic | Rock::Granite | Rock::Volcanic) {
            carries_gold[i] = true;
        }
        if input.source[i] != NO_FLOW
            && let Some(apex) = grid.neighbour(i, input.source[i] as usize)
            && carries_gold[apex]
        {
            carries_gold[i] = true;
        }
        if input.flow[i] != NO_FLOW
            && carries_gold[i]
            && let Some(d) = grid.neighbour(i, input.flow[i] as usize)
        {
            carries_gold[d] = true;
        }
    }
    // Second pass handles distributaries whose apex came later in `order` (different outlet).
    for &i in input.order.iter().rev() {
        let i = i as usize;
        if !carries_gold[i]
            && input.source[i] != NO_FLOW
            && let Some(apex) = grid.neighbour(i, input.source[i] as usize)
            && carries_gold[apex]
        {
            carries_gold[i] = true;
        }
        if carries_gold[i]
            && input.flow[i] != NO_FLOW
            && let Some(d) = grid.neighbour(i, input.flow[i] as usize)
        {
            carries_gold[d] = true;
        }
    }

    // Tin: stamp around granite cells (~2% of grid) rather than scanning 49 neighbours per cell.
    let mut near_granite = vec![false; grid.len()];
    for (i, &r) in input.rock.iter().enumerate() {
        if r == Rock::Granite {
            for dy in -TIN_REACH..=TIN_REACH {
                for dx in -TIN_REACH..=TIN_REACH {
                    if let Some(n) = grid.offset(i, dx, dy) {
                        near_granite[n] = true;
                    }
                }
            }
        }
    }

    grid.field(|i| {
        let mut o = Ores::NONE;
        let rock = input.rock[i];
        if near_granite[i] && rock != Rock::OceanCrust {
            o = o | Ores::TIN;
        }
        if rock == Rock::Volcanic && copper[i] {
            o = o | Ores::COPPER;
        }
        if rock == Rock::Shield && iron[i] {
            o = o | Ores::BANDED_IRON;
        }
        if input.soil[i] == Soil::Peat {
            o = o | Ores::BOG_IRON;
        }
        if rock == Rock::Basin && coal[i] {
            o = o | Ores::COAL;
        }
        if carries_gold[i] && input.sediment[i] >= PLACER_SEDIMENT && input.discharge[i] >= PLACER_DISCHARGE {
            o = o | Ores::GOLD;
        }
        if input.salt[i] || (rock == Rock::Basin && input.soil[i] == Soil::Desert && input.precipitation[i] > 0.0) {
            o = o | Ores::SALT;
        }
        o
    })
}
