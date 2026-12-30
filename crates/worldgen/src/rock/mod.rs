//! The rock of the crust, worked out at any place from the crust's history.
//!
//! - `geology`: what the crust is built of, as quantities over the planet that vary smoothly.
//! - `pile`: the piles of layers that sediments and eruptions laid down.
//! - `strata`: the rock at a place, from both; `lattice`: the same for a chunk, quickly.
//! - `fissures`: the caves and ore along its faults.
//!
//! The planet's erosion asks it what rock it cuts into, and chunk generation what blocks to
//! put.

mod fissures;
mod geology;
mod lattice;
mod pile;
mod strata;

pub(crate) use fissures::{Fill, Fissured, MINERALS, Surface};
pub(crate) use geology::{Geology, GeologyMap, Structure, between};
pub(crate) use lattice::ChunkStrata;
pub(crate) use strata::{Bedding, ColumnStrata, DEEP_CRUST_TOP, Strata};

/// A kind of rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stone {
    Granite,
    /// Granite with less quartz and more dark minerals; and with hardly any quartz.
    Granodiorite,
    Diorite,
    /// The last of granite's melt, full of water, which grew great crystals.
    Pegmatite,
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
    /// Swamp forests, buried by rivers' mud and sand beside mountains.
    Coal,
    /// The clay the swamp forests rooted in, leached by them: it stands great heat.
    Fireclay,
    /// What a sea that dried up left last, over gypsum.
    RockSalt,
    Gypsum,
    /// Limestone with nodules of flint, from sponges' silica in deep quiet water.
    FlintyLimestone,
    /// Rhyolite lava that froze to glass.
    Obsidian,
    /// Mud with lumps of iron carbonate, from the swamps coal formed in.
    Ironstone,
    /// Iron oxides and chert that settled in the first oceans, beside the volcanoes that became
    /// greenstone.
    BandedIron,
}

/// Grades (see `Geology::grade`) at which stones change.
const SLATE_GRADE: f64 = 0.5;
const MARBLE_GRADE: f64 = 0.65;
const SCHIST_GRADE: f64 = 0.8;
const GNEISS_GRADE: f64 = 1.3;

impl Stone {
    /// Every stone, in the order of their values.
    pub const ALL: [Stone; 27] = [
        Stone::Granite,
        Stone::Granodiorite,
        Stone::Diorite,
        Stone::Pegmatite,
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
        Stone::Coal,
        Stone::Fireclay,
        Stone::RockSalt,
        Stone::Gypsum,
        Stone::FlintyLimestone,
        Stone::Obsidian,
        Stone::Ironstone,
        Stone::BandedIron,
    ];

    /// The name of its block.
    pub fn block(self) -> &'static str {
        match self {
            Stone::Granite => "granite",
            Stone::Granodiorite => "granodiorite",
            Stone::Diorite => "diorite",
            Stone::Pegmatite => "pegmatite",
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
            Stone::Coal => "coal",
            Stone::Fireclay => "fireclay",
            Stone::RockSalt => "rock_salt",
            Stone::Gypsum => "gypsum",
            Stone::FlintyLimestone => "flinty_limestone",
            Stone::Obsidian => "obsidian",
            Stone::Ironstone => "ironstone",
            Stone::BandedIron => "banded_iron",
        }
    }

    /// Whether a bed of it holds up a cliff when what lies under it wears back.
    fn is_hard(self) -> bool {
        use Stone::*;
        !matches!(self, Shale | Slate | Schist | Tuff | Coal | Fireclay | RockSalt | Gypsum)
    }

    /// Whether it is one of the rocks of a granite dome, which carries its tin in veins through all of them.
    /// (Gabbro aside, which is elsewhere, too.)
    pub fn is_granitic(self) -> bool {
        matches!(self, Stone::Granite | Stone::Granodiorite | Stone::Diorite | Stone::Pegmatite)
    }

    /// Whether pockets of ore form in it. (The others are beds only a few blocks thick, or let no hot
    /// water through.)
    pub fn holds_ore(self) -> bool {
        use Stone::*;
        !matches!(
            self,
            Coal | Fireclay | RockSalt | Gypsum | Obsidian | Ironstone | BandedIron | Andesite | Rhyolite | Tuff
        )
    }

    /// How easily rivers wear it down, relative to an average rock (the stream-power law's
    /// erodibility varies more than tenfold between rocks on Earth): massive crystalline rock
    /// resists, mudstone and ash give way.
    pub fn erodibility(self) -> f64 {
        match self {
            Stone::Quartzite | Stone::BandedIron => 0.4,
            Stone::Granite | Stone::Granodiorite | Stone::Diorite | Stone::Pegmatite => 0.5,
            Stone::Gabbro | Stone::Gneiss => 0.5,
            Stone::Basalt | Stone::Rhyolite | Stone::Obsidian | Stone::Greenstone => 0.6,
            Stone::Andesite => 0.7,
            Stone::Marble | Stone::Limestone | Stone::FlintyLimestone | Stone::Schist => 0.9,
            Stone::Sandstone | Stone::Conglomerate | Stone::Slate | Stone::Ironstone => 1.1,
            Stone::Shale | Stone::Tuff | Stone::Coal | Stone::Fireclay | Stone::RockSalt | Stone::Gypsum => 2.0,
        }
    }

    /// The steepest slope (rise over run) its hillsides stand at over a planet cell before they
    /// fail in landslides (Earth's threshold hillslopes: about 0.6 for weak sediments to over 1
    /// for granite).
    pub fn critical_slope(self) -> f64 {
        match self {
            Stone::Granite | Stone::Granodiorite | Stone::Diorite | Stone::Pegmatite => 1.1,
            Stone::Quartzite | Stone::BandedIron | Stone::Gabbro | Stone::Gneiss => 1.1,
            Stone::Basalt | Stone::Rhyolite | Stone::Obsidian | Stone::Greenstone | Stone::Andesite => 1.0,
            Stone::Marble | Stone::Limestone | Stone::FlintyLimestone => 0.95,
            Stone::Sandstone | Stone::Conglomerate | Stone::Schist | Stone::Ironstone => 0.85,
            Stone::Slate => 0.8,
            Stone::Shale | Stone::Tuff | Stone::Coal | Stone::Fireclay | Stone::RockSalt | Stone::Gypsum => 0.6,
        }
    }

    /// What it becomes at a metamorphic grade.
    fn metamorphosed(self, grade: f64) -> Stone {
        if grade < SLATE_GRADE {
            return self;
        }
        match self {
            // (Heat makes coal anthracite, then graphite, in flakes through the schist. Salt flows
            // away out of the folds and leaves the mud that came with it.)
            Stone::Coal if grade < SCHIST_GRADE => Stone::Coal,
            Stone::Shale | Stone::Fireclay | Stone::Ironstone | Stone::RockSalt if grade < SCHIST_GRADE => Stone::Slate,
            Stone::Shale | Stone::Fireclay | Stone::Ironstone | Stone::RockSalt | Stone::Coal => {
                if grade < GNEISS_GRADE { Stone::Schist } else { Stone::Gneiss }
            }
            Stone::Limestone | Stone::FlintyLimestone | Stone::Gypsum if grade >= MARBLE_GRADE => Stone::Marble,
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
