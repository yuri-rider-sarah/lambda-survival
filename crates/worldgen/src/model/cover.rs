//! What covers a column's ground: soil, loose sand or gravel, the floor of standing water, or
//! bare rock. The terrain pass turns it into blocks; features ask it where plants can root.

use super::{Column, Water};
use crate::planet::Soil;

/// Ground steeper than this (rise over run, at block scale) is a rock face: no soil or loose
/// sediment holds.
pub(crate) const BARE_SLOPE: f64 = 1.0;
/// Talus (loose rock) lies no steeper than this: its angle of repose, about 37°.
const REPOSE_SLOPE: f32 = 0.75;
/// Thickness of the sea or lake floor's sediment, in blocks.
const FLOOR_DEPTH: i32 = 3;
/// Sea deeper than this (metres) has a floor of clay rather than sand.
const SAND_FLOOR_DEPTH: i32 = 15;

/// Thickness of the weathered crust on rock exposed to the air, in blocks, measured from the
/// rock's face.
const WEATHERED_CRUST: f32 = 3.0;

/// Rain and groundwater dissolved rock salt down to this depth, in blocks, but in deserts.
const SALT_DISSOLVED: i32 = 30;

/// The material covering the ground.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Material {
    /// Soil plants can root in.
    Soil,
    Sand,
    Gravel,
    Clay,
    /// The crust a salt lake leaves as it dries.
    Salt,
    /// None: the rock shows.
    Rock,
}

/// What covers a column's ground, and how thick it is (blocks).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cover {
    pub material: Material,
    pub depth: i32,
}

/// How the ground's covering changes with steepness where soil forms in a way: each material
/// holds up to a steepness (rise over run, at block scale), and ground steeper than the last
/// holds is bare rock.
type Mantle = &'static [(Material, f32)];

/// Above the treeline frost shatters the rock: turf on gentle ground, scree (frost-shattered
/// rock) up to its angle of repose.
const ALPINE: Mantle = &[(Material::Soil, 0.3), (Material::Gravel, REPOSE_SLOPE)];
/// Where the ground erodes faster than soil forms, thin soil holds only on ledges.
const ERODING: Mantle = &[(Material::Soil, 0.55)];
/// Deserts: dunes on gentle ground, gravel (desert pavement and scree) on steeper.
const DESERT: Mantle = &[(Material::Sand, 0.45), (Material::Gravel, 0.85)];
/// Soil holds up to rock faces.
const SOIL: Mantle = &[(Material::Soil, BARE_SLOPE as f32)];
/// The dry edge of the sea or a lake (whose cells have no soil): its shore.
const SHORE: Mantle = &[(Material::Sand, BARE_SLOPE as f32)];
/// The dry edge of a closed lake: salt flats, then sand.
const SALT_FLAT: Mantle = &[(Material::Salt, 0.1), (Material::Sand, BARE_SLOPE as f32)];
/// Depth of loose sand and gravel, in blocks.
const SAND_DEPTH: i32 = 4;
const GRAVEL_DEPTH: i32 = 2;

impl Column {
    /// What covers the column's ground.
    pub fn cover(&self) -> Cover {
        use Material as M;
        let cover = |material| Cover { material, depth: self.depth(material) };
        match self.body {
            Water::Sea if self.water - self.ground > SAND_FLOOR_DEPTH => return cover(M::Clay),
            Water::Sea => return cover(M::Sand),
            Water::Lake if self.salt => return cover(M::Salt),
            Water::Lake => return cover(M::Clay),
            Water::River => return cover(M::Gravel),
            Water::None if self.beach && self.steepness <= BARE_SLOPE as f32 => return cover(M::Sand),
            Water::None => {}
        }
        let mantle = match self.soil {
            _ if self.alpine => ALPINE,
            Soil::None if self.salt => SALT_FLAT,
            Soil::None => SHORE,
            // River gravel on the floors of valleys where the ground erodes fast.
            Soil::Rocky if self.riverside && self.steepness <= ERODING[0].1 => return cover(M::Gravel),
            Soil::Rocky => ERODING,
            Soil::Desert => DESERT,
            _ => SOIL,
        };
        let material = mantle.iter().find(|&&(_, steepest)| self.steepness <= steepest).map_or(M::Rock, |&(m, _)| m);
        cover(material)
    }

    /// How far down from the ground's top rock is weathered, in blocks. The crust follows the
    /// ground, so it reaches deeper on steep ground, whose sides are bare too.
    pub fn weathered_depth(&self) -> i32 {
        if self.body != Water::None {
            return 0;
        }
        (WEATHERED_CRUST * (1.0 + self.steepness * self.steepness).sqrt()).ceil() as i32
    }

    /// How far down from the ground's top rock salt is gone, in blocks (the mud that came with it
    /// is left).
    pub fn dissolved_depth(&self) -> i32 {
        if self.soil == Soil::Desert { 0 } else { SALT_DISSOLVED }
    }

    /// How deep a material covers the ground, in blocks.
    fn depth(&self, material: Material) -> i32 {
        match material {
            Material::Rock => 0,
            _ if self.body != Water::None => FLOOR_DEPTH,
            Material::Sand => SAND_DEPTH,
            Material::Gravel | Material::Clay | Material::Salt => GRAVEL_DEPTH,
            // Thin where frost or erosion keeps it from forming.
            Material::Soil if self.alpine => 1,
            Material::Soil => match self.soil {
                Soil::Rocky => 1,
                Soil::Tundra | Soil::Alluvial => 2,
                Soil::Chernozem | Soil::Peat => 4,
                Soil::Laterite => 5,
                _ => 3,
            },
        }
    }
}
