//! The rock of the crust, worked out at any place from the crust's history.
//!
//! - `geology`: what the crust is built of, as quantities over the planet that vary smoothly.
//! - `pile`: the piles of layers that sediments and eruptions laid down.
//! - `strata`: the rock at a place, from both; `lattice`: the same for a chunk, quickly.
//!
//! The planet's erosion asks it what rock it cuts into, and chunk generation what blocks to
//! put.

mod geology;
mod lattice;
mod pile;
mod strata;

pub(crate) use geology::{Geology, GeologyMap, Structure, between};
pub(crate) use lattice::ChunkStrata;
pub(crate) use strata::{Bedding, ColumnStrata, DEEP_CRUST_TOP, Strata};

/// A kind of rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stone {
    Granite,
    /// Basalt's magma, cooled slowly underground.
    Gabbro,
    Basalt,
    Andesite,
    /// Continents' pale, sticky lava: continental crust, melted.
    Rhyolite,
    /// Volcanic ash.
    Tuff,
    Sandstone,
    /// River gravel, cemented.
    Conglomerate,
    Limestone,
    Shale,
    Slate,
    Gneiss,
    Schist,
    /// Ancient basalt, altered: belts of it lie in shields.
    Greenstone,
    Marble,
    Quartzite,
}

/// Grades (see `Geology::grade`) at which stones change.
const SLATE_GRADE: f64 = 0.4;
const MARBLE_GRADE: f64 = 0.55;
const SCHIST_GRADE: f64 = 0.75;
const GNEISS_GRADE: f64 = 1.3;

impl Stone {
    /// Every stone, in the order of their values.
    pub const ALL: [Stone; 16] = [
        Stone::Granite,
        Stone::Gabbro,
        Stone::Basalt,
        Stone::Andesite,
        Stone::Rhyolite,
        Stone::Tuff,
        Stone::Sandstone,
        Stone::Conglomerate,
        Stone::Limestone,
        Stone::Shale,
        Stone::Slate,
        Stone::Gneiss,
        Stone::Schist,
        Stone::Greenstone,
        Stone::Marble,
        Stone::Quartzite,
    ];

    /// The name of its block.
    pub fn block(self) -> &'static str {
        match self {
            Stone::Granite => "granite",
            Stone::Gabbro => "gabbro",
            Stone::Basalt => "basalt",
            Stone::Andesite => "andesite",
            Stone::Rhyolite => "rhyolite",
            Stone::Tuff => "tuff",
            Stone::Sandstone => "sandstone",
            Stone::Conglomerate => "conglomerate",
            Stone::Limestone => "limestone",
            Stone::Shale => "shale",
            Stone::Slate => "slate",
            Stone::Gneiss => "gneiss",
            Stone::Schist => "schist",
            Stone::Greenstone => "greenstone",
            Stone::Marble => "marble",
            Stone::Quartzite => "quartzite",
        }
    }

    /// Whether a bed of it holds up a cliff when what lies under it wears back.
    fn is_hard(self) -> bool {
        !matches!(self, Stone::Shale | Stone::Slate | Stone::Schist | Stone::Tuff)
    }

    /// How easily rivers wear it down, relative to an average rock (the stream-power law's
    /// erodibility varies more than tenfold between rocks on Earth): massive crystalline rock
    /// resists, mudstone and ash give way.
    pub fn erodibility(self) -> f64 {
        match self {
            Stone::Quartzite => 0.4,
            Stone::Granite | Stone::Gabbro | Stone::Gneiss => 0.5,
            Stone::Basalt | Stone::Rhyolite | Stone::Greenstone => 0.6,
            Stone::Andesite => 0.7,
            Stone::Marble | Stone::Limestone | Stone::Schist => 0.9,
            Stone::Sandstone | Stone::Conglomerate | Stone::Slate => 1.1,
            Stone::Shale | Stone::Tuff => 2.0,
        }
    }

    /// The steepest slope (rise over run) its hillsides stand at over a planet cell before they
    /// fail in landslides (Earth's threshold hillslopes: about 0.6 for weak sediments to over 1
    /// for granite).
    pub fn critical_slope(self) -> f64 {
        match self {
            Stone::Quartzite | Stone::Granite | Stone::Gabbro | Stone::Gneiss => 1.1,
            Stone::Basalt | Stone::Rhyolite | Stone::Greenstone | Stone::Andesite => 1.0,
            Stone::Marble | Stone::Limestone => 0.95,
            Stone::Sandstone | Stone::Conglomerate | Stone::Schist => 0.85,
            Stone::Slate => 0.8,
            Stone::Shale | Stone::Tuff => 0.6,
        }
    }

    /// What it becomes at a metamorphic grade.
    fn metamorphosed(self, grade: f64) -> Stone {
        if grade < SLATE_GRADE {
            return self;
        }
        match self {
            Stone::Shale if grade < SCHIST_GRADE => Stone::Slate,
            Stone::Shale if grade < GNEISS_GRADE => Stone::Schist,
            Stone::Shale => Stone::Gneiss,
            Stone::Limestone if grade >= MARBLE_GRADE => Stone::Marble,
            Stone::Sandstone if grade >= MARBLE_GRADE => Stone::Quartzite,
            // (Its pebbles and mud are of every kind.)
            Stone::Conglomerate if grade >= SCHIST_GRADE => Stone::Gneiss,
            other => other,
        }
    }
}

const _: () = {
    let mut i = 0;
    while i < Stone::ALL.len() {
        assert!(Stone::ALL[i] as usize == i, "Stone::ALL must be in the order of the values");
        i += 1;
    }
};

/// Loose sediment.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Loose {
    Gravel,
    Sand,
    Mud,
}

/// What the ground is made of at a place under the soil.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ground {
    Rock(Stone),
    Loose(Loose),
}
