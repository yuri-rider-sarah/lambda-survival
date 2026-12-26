//! Ores in the soil, sediment and river gravel: what water, plants and weather gathered since
//! the ground took its shape. (Those in the rock formed with it: `crate::rock`.)

use super::{Column, Material, Water};
use crate::GenParams;
use crate::math::lerp;
use crate::noise::Fbm2;
use crate::planet::{Cell, Soil};
use crate::rng::Stream;

/// Size of the patches of bog iron and of ore-bearing gravel, in blocks.
const PATCH_WAVELENGTH: f64 = 28.0;
/// Size of the blankets of bauxite, in blocks.
const BLANKET_WAVELENGTH: f64 = 260.0;
/// Patterns (about −1 to 1) above which bog iron and bauxite lie: about a fifth of peat, and
/// an eighth of laterite.
const BOG_IRON_PATCHES: f64 = 0.2;
/// The pattern above which bog iron reaches the surface, where iron-bearing water seeps out.
const BOG_IRON_SEEPS: f64 = 0.4;
const BAUXITE_PATCHES: f64 = 0.25;
/// The same for gold and tin in gravel: where it is the poorest that has any, and the richest.
const PLACER_PATCHES: (f64, f64) = (0.6, 0.05);
/// The same for flint, which there is far more of.
const FLINT_PATCHES: (f64, f64) = (0.5, -0.1);
/// Gravel poorer than this (0–1) has too little to be worth washing.
const POOREST: f64 = 0.05;
/// Thickness of the deposits, in blocks.
const BOG_IRON: i32 = 1;
const BAUXITE: i32 = 3;
const PLACER: i32 = 2;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Deposit {
    /// Iron that groundwater brought into a bog, which bacteria turned to ore under the peat.
    BogIron,
    /// Aluminium ore: what is left of rock after ages of tropical rain, under the soil.
    Bauxite,
    /// Gravel with gold, with tin stone, and with flint. (Only where the sediment is gravel.)
    Gold,
    Tin,
    Flint,
}

/// A deposit in a column, from height `bottom` up to below `top`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lens {
    pub deposit: Deposit,
    pub bottom: i32,
    pub top: i32,
}

pub(super) struct Deposits {
    bog_iron: Fbm2,
    bauxite: Fbm2,
    gold: Fbm2,
    tin: Fbm2,
    flint: Fbm2,
}

impl Deposits {
    pub fn new(params: GenParams, stream: &Stream) -> Self {
        let patches = |name, wavelength| Fbm2::new(stream.child(name), params.shape, wavelength, 2, 0.5);
        Deposits {
            bog_iron: patches("bog iron", PATCH_WAVELENGTH),
            bauxite: patches("bauxite", BLANKET_WAVELENGTH),
            gold: patches("placer gold", PATCH_WAVELENGTH),
            tin: patches("placer tin", PATCH_WAVELENGTH),
            flint: patches("placer flint", PATCH_WAVELENGTH),
        }
    }

    /// The deposit in a column at `(x, y)`, among planet cells with these shares.
    pub fn at(&self, c: &Column, cells: &[(&Cell, f64); 4], (x, y): (f64, f64)) -> Option<Lens> {
        let cover = c.cover();
        let soil_bottom = c.ground - cover.depth;
        let lens = |deposit, bottom, thickness| Some(Lens { deposit, bottom, top: bottom + thickness });
        // (Always with soil left over it: above the treeline there is too little.)
        let under_soil = |thickness| cover.material == Material::Soil && cover.depth > thickness;
        match c.soil {
            Soil::Peat if under_soil(BOG_IRON) && self.bog_iron.get(x, y) > BOG_IRON_SEEPS => {
                return lens(Deposit::BogIron, soil_bottom, cover.depth);
            }
            Soil::Peat if under_soil(BOG_IRON) && self.bog_iron.get(x, y) > BOG_IRON_PATCHES => {
                return lens(Deposit::BogIron, soil_bottom, BOG_IRON);
            }
            Soil::Laterite if under_soil(BAUXITE) && self.bauxite.get(x, y) > BAUXITE_PATCHES => {
                return lens(Deposit::Bauxite, soil_bottom, BAUXITE);
            }
            _ => {}
        }
        // Heavy grains settle in a river's bed and bars, and sink to the bottom of the gravel it
        // left in its valley.
        let bottom = if cover.material == Material::Gravel && (c.body == Water::River || c.riverside) {
            c.ground - PLACER
        } else if c.sediment > 0 && matches!(c.body, Water::None | Water::River) {
            soil_bottom - c.sediment
        } else {
            return None;
        };
        // What the river carries, rather than the slopes beside it.
        let mean = |richness: fn(&Cell) -> f32| {
            let flow = |cell: &Cell, w: f64| w * cell.discharge as f64;
            let all: f64 = cells.iter().map(|&(cell, w)| flow(cell, w)).sum();
            let rich: f64 = cells.iter().map(|&(cell, w)| flow(cell, w) * richness(cell) as f64).sum();
            if all > 0.0 { rich / all } else { 0.0 }
        };
        let gathers = |richness: f64, patches: &Fbm2, (poor, rich): (f64, f64)| {
            richness > POOREST && patches.get(x, y) > lerp(poor, rich, libm::sqrt(richness))
        };
        if gathers(mean(|c| c.gold), &self.gold, PLACER_PATCHES) {
            lens(Deposit::Gold, bottom, PLACER)
        } else if gathers(mean(|c| c.tin), &self.tin, PLACER_PATCHES) {
            lens(Deposit::Tin, bottom, PLACER)
        } else if gathers(mean(|c| c.flint), &self.flint, FLINT_PATCHES) {
            lens(Deposit::Flint, bottom, PLACER)
        } else {
            None
        }
    }
}
