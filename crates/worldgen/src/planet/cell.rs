//! What the planet knows about a cell, and the kinds it classifies cells into.

/// Everything the planet knows about one cell.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Cell {
    /// Ground (or sea floor) height of the cell's centre, in metres above sea level.
    pub elevation: f32,
    /// The rock province: what the upper crust is made of.
    pub rock: Rock,
    /// The tectonic plate (for the map viewer).
    pub plate: u16,
    /// Thickness of loose sediment (alluvium, lake and delta deposits), in metres.
    pub sediment: f32,
    /// Mean temperature, in °C.
    pub temperature: f32,
    /// Seasonal swing of temperature (half the yearly range), in °C. The warmest time is
    /// midsummer of the cell's hemisphere.
    pub swing: f32,
    /// Yearly precipitation, in mm.
    pub precipitation: f32,
    /// Whether the cell is sea (connected to the ocean).
    pub sea: bool,
    /// Water's surface, in metres: 0 over the sea, a lake's level, or (no water) the ground.
    pub water: f32,
    /// The neighbour the cell's water drains to, as an offset in cells; none at the sea and at
    /// a closed lake's lowest point.
    pub flow: Option<(i32, i32)>,
    /// The neighbour a distributary leaves its river from into this cell (on a delta), as an
    /// offset in cells.
    pub source: Option<(i32, i32)>,
    /// Discharge leaving the cell, in m³/s.
    pub discharge: f32,
    /// Where a river crosses the cell (if it carries one), as an offset from its centre in
    /// blocks.
    pub course: [i8; 2],
    /// Whether the cell lies under a closed (salt) lake.
    pub salt: bool,
    pub soil: Soil,
    /// How rich in gold, tin stone and flint river gravel here is (0–1).
    pub gold: f32,
    pub tin: f32,
    pub flint: f32,
}

impl Cell {
    /// Whether a river crosses the cell.
    pub fn has_river(&self) -> bool {
        self.flow.is_some() && self.discharge >= super::drainage::RIVER_DISCHARGE
    }

    /// Whether the cell lies under a lake.
    pub fn has_lake(&self) -> bool {
        !self.sea && self.water > self.elevation
    }

    /// The mean temperature of the warmest month (°C) of ground at `height` (m) in the cell.
    pub(crate) fn summer_at(&self, height: f64) -> f64 {
        (self.temperature + self.swing) as f64
            - super::climate::cooling(height.max(0.0) - self.elevation.max(0.0) as f64)
    }

    /// Whether ground at `height` (m) in the cell is above the treeline.
    pub(crate) fn above_treeline(&self, height: f64) -> bool {
        self.summer_at(height) < super::climate::TREELINE_SUMMER
    }
}

/// Rock provinces: the geological setting of the upper crust, which decides its rocks (chunk
/// generation builds the strata from it).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Rock {
    /// Oceanic crust: basalt, under sea-floor sediment.
    #[default]
    OceanCrust,
    /// An old continental core: granite and gneiss at the surface.
    Shield,
    /// Continental crust under flat sedimentary beds (sandstone, shale, limestone).
    Platform,
    /// A deep sedimentary basin beside a mountain belt (sandstone, shale, coal).
    Basin,
    /// The folded and thrust sediments on a mountain belt's flanks (slate, limestone).
    FoldBelt,
    /// A young mountain belt's core: metamorphic rock (gneiss, schist, marble) and granite.
    Metamorphic,
    /// A worn old mountain belt: slate and quartzite, with granite intrusions.
    OldOrogen,
    /// A volcanic arc: andesite and other volcanic rock.
    Volcanic,
    /// A continental rift: basalt flows among rift sediments.
    Rift,
    /// A granite batholith, exposed in a mountain belt or a shield.
    Granite,
    /// Basalt of shield volcanoes, over hotspots.
    Basalt,
}

impl Rock {
    /// Every province, in the order of their values.
    pub(crate) const ALL: [Rock; 11] = [
        Rock::OceanCrust,
        Rock::Shield,
        Rock::Platform,
        Rock::Basin,
        Rock::FoldBelt,
        Rock::Metamorphic,
        Rock::OldOrogen,
        Rock::Volcanic,
        Rock::Rift,
        Rock::Granite,
        Rock::Basalt,
    ];

    /// The province stored as `v`: values are persisted, so never reorder them.
    pub(super) fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.get(v as usize).copied()
    }
}

const _: () = {
    let mut i = 0;
    while i < Rock::ALL.len() {
        assert!(Rock::ALL[i] as usize == i, "Rock::ALL must be in the order of the values");
        i += 1;
    }
};

/// Soils (the main soil orders).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Soil {
    /// Under the sea or a lake.
    #[default]
    None,
    /// Thin soil over rock, on steep slopes.
    Rocky,
    /// Frozen ground under cold summers.
    Tundra,
    /// Desert soils, where evaporation far outstrips rain.
    Desert,
    /// Alluvium of river plains and deltas.
    Alluvial,
    /// Peat, in cool waterlogged lowlands.
    Peat,
    /// Laterite, red and leached, in the wet tropics.
    Laterite,
    /// Black steppe soil, in semi-arid grasslands.
    Chernozem,
    /// Red soils of the dry tropics.
    Savanna,
    /// Podzol, grey and leached, under cool humid forests.
    Podzol,
    /// Brown earth, under temperate forests and meadows.
    BrownEarth,
}

impl Soil {
    pub(super) fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Soil::None,
            1 => Soil::Rocky,
            2 => Soil::Tundra,
            3 => Soil::Desert,
            4 => Soil::Alluvial,
            5 => Soil::Peat,
            6 => Soil::Laterite,
            7 => Soil::Chernozem,
            8 => Soil::Savanna,
            9 => Soil::Podzol,
            10 => Soil::BrownEarth,
            _ => return None,
        })
    }
}
