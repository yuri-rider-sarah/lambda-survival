//! Map layers: what each pixel shows.

use crate::{caves, exposed};
use lambda_worldgen::planet::{CELL_SIZE, Planet, Rock, Soil};

/// Hypsometric tints of the elevation layer: (metres, colour), interpolated between. The
/// highest peaks are white (they reach about 700 m).
const ELEVATION_TINTS: [(f64, [u8; 3]); 9] = [
    (-400.0, [8, 24, 72]),
    (-100.0, [24, 72, 140]),
    (-1.0, [70, 140, 200]),
    (0.0, [222, 208, 150]),
    (10.0, [96, 160, 72]),
    (100.0, [150, 180, 90]),
    (250.0, [170, 140, 90]),
    (420.0, [130, 110, 100]),
    (650.0, [245, 245, 245]),
];

/// The rock provinces' names and colours.
const ROCKS: [(Rock, &str, [u8; 3]); 11] = [
    (Rock::OceanCrust, "ocean crust", [40, 60, 110]),
    (Rock::Shield, "shield", [200, 120, 140]),
    (Rock::Platform, "platform", [215, 200, 150]),
    (Rock::Basin, "basin", [160, 140, 90]),
    (Rock::FoldBelt, "fold belt", [120, 150, 120]),
    (Rock::Metamorphic, "metamorphic", [140, 80, 160]),
    (Rock::OldOrogen, "old orogen", [100, 120, 170]),
    (Rock::Volcanic, "volcanic", [200, 60, 40]),
    (Rock::Rift, "rift", [70, 70, 70]),
    (Rock::Granite, "granite", [240, 150, 170]),
    (Rock::Basalt, "basalt", [40, 30, 30]),
];

/// Temperature colours: (°C, colour).
const TEMPERATURE_TINTS: [(f64, [u8; 3]); 6] = [
    (-30.0, [120, 60, 160]),
    (-10.0, [60, 90, 210]),
    (0.0, [180, 220, 250]),
    (10.0, [120, 200, 110]),
    (20.0, [240, 220, 80]),
    (30.0, [220, 60, 40]),
];
/// Seasonal swing colours: (°C, colour).
const SWING_TINTS: [(f64, [u8; 3]); 4] =
    [(0.0, [40, 80, 160]), (8.0, [120, 200, 200]), (16.0, [240, 220, 120]), (26.0, [200, 50, 40])];
/// Precipitation colours: (mm/yr, colour).
const PRECIPITATION_TINTS: [(f64, [u8; 3]); 6] = [
    (0.0, [150, 90, 40]),
    (250.0, [230, 200, 120]),
    (500.0, [200, 220, 120]),
    (1000.0, [80, 170, 80]),
    (2000.0, [30, 110, 120]),
    (3500.0, [30, 40, 140]),
];

/// Sediment colours: (metres, colour).
const SEDIMENT_TINTS: [(f64, [u8; 3]); 4] =
    [(0.0, [90, 90, 90]), (1.0, [200, 190, 120]), (10.0, [230, 160, 60]), (50.0, [160, 60, 30])];

/// The soils' names and colours.
const SOILS: [(Soil, &str, [u8; 3]); 11] = [
    (Soil::None, "under water", [40, 60, 110]),
    (Soil::Rocky, "rocky", [140, 140, 140]),
    (Soil::Tundra, "tundra", [190, 210, 220]),
    (Soil::Desert, "desert", [235, 215, 150]),
    (Soil::Alluvial, "alluvial", [120, 100, 70]),
    (Soil::Peat, "peat", [70, 50, 40]),
    (Soil::Laterite, "laterite", [190, 70, 40]),
    (Soil::Chernozem, "chernozem", [40, 35, 30]),
    (Soil::Savanna, "savanna", [210, 130, 70]),
    (Soil::Podzol, "podzol", [150, 150, 170]),
    (Soil::BrownEarth, "brown earth", [140, 100, 60]),
];

/// Colours of gravel rich in gold, tin and flint.
const GOLD: [u8; 3] = [250, 210, 30];
const TIN: [u8; 3] = [200, 60, 220];
const FLINT: [u8; 3] = [40, 70, 110];

/// Colours of the water layer's lakes.
pub const LAKE: [u8; 3] = [70, 140, 220];
pub const SALT_LAKE: [u8; 3] = [235, 225, 235];

/// Share of a hill-shaded colour that doesn't depend on the slope's lighting.
const HILLSHADE_AMBIENT: f64 = 0.4;

/// How much darker the sea is drawn in layers that show land and sea alike.
const SEA_SHADE: f64 = 0.6;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Layer {
    /// The generated surface's top blocks, with water over them.
    Blocks,
    /// Ground height (sea floor under the sea), as hill-shaded hypsometric tints.
    Elevation,
    /// Lakes over the elevation (and rivers, drawn separately).
    Water,
    /// Rock provinces.
    Rock,
    /// Tectonic plates, each in its own colour.
    Plates,
    /// Thickness of loose sediment.
    Sediment,
    /// Soils.
    Soil,
    /// How rich river gravel is in gold, tin and flint, over the land's shape.
    Placers,
    /// Where deposits show on the surface (marked over the plain relief, see `crate::exposed`).
    Exposed,
    /// Where caves are, by depth (drawn over the plain relief, see `crate::caves`).
    Caves,
    /// Mean temperature.
    Temperature,
    /// Seasonal swing of temperature.
    Swing,
    /// Yearly precipitation.
    Precipitation,
}

/// What a layer's colours mean.
pub enum Legend {
    /// A colour ramp: (value, colour), and the values' unit.
    Ramp(&'static [(f64, [u8; 3])], &'static str),
    /// Named classes.
    Classes(Vec<(&'static str, [u8; 3])>),
    /// Just a description.
    Note(&'static str),
}

impl Layer {
    pub const ALL: [Layer; 13] = [
        Layer::Blocks,
        Layer::Elevation,
        Layer::Water,
        Layer::Rock,
        Layer::Plates,
        Layer::Sediment,
        Layer::Soil,
        Layer::Placers,
        Layer::Exposed,
        Layer::Caves,
        Layer::Temperature,
        Layer::Swing,
        Layer::Precipitation,
    ];

    /// The name used on the command line and in the viewer.
    pub fn name(self) -> &'static str {
        match self {
            Layer::Blocks => "blocks",
            Layer::Elevation => "elevation",
            Layer::Water => "water",
            Layer::Rock => "rock",
            Layer::Plates => "plates",
            Layer::Sediment => "sediment",
            Layer::Soil => "soil",
            Layer::Placers => "placers",
            Layer::Exposed => "exposed",
            Layer::Caves => "caves",
            Layer::Temperature => "temperature",
            Layer::Swing => "swing",
            Layer::Precipitation => "precipitation",
        }
    }

    /// Whether rivers are drawn over the layer.
    pub fn shows_rivers(self) -> bool {
        matches!(self, Layer::Blocks | Layer::Elevation | Layer::Water | Layer::Placers | Layer::Soil)
    }

    pub fn legend(self) -> Legend {
        match self {
            Layer::Blocks => Legend::Note("Each block's top, as its texture looks"),
            Layer::Elevation => Legend::Ramp(&ELEVATION_TINTS, "m"),
            Layer::Water => {
                Legend::Classes(vec![("lake", LAKE), ("salt lake", SALT_LAKE), ("river", crate::rivers::COLOR)])
            }
            Layer::Rock => Legend::Classes(names(&ROCKS)),
            Layer::Plates => Legend::Classes(Vec::new()),
            Layer::Sediment => Legend::Ramp(&SEDIMENT_TINTS, "m"),
            Layer::Soil => Legend::Classes(names(&SOILS)),
            Layer::Placers => Legend::Classes(vec![("gold", GOLD), ("tin", TIN), ("flint", FLINT)]),
            Layer::Exposed => {
                Legend::Classes((0..exposed::COUNT).map(|k| (exposed::name(k), exposed::color(k))).collect())
            }
            Layer::Caves => Legend::Ramp(&caves::TINTS, "blocks deep"),
            Layer::Temperature => Legend::Ramp(&TEMPERATURE_TINTS, "°C"),
            Layer::Swing => Legend::Ramp(&SWING_TINTS, "°C"),
            Layer::Precipitation => Legend::Ramp(&PRECIPITATION_TINTS, "mm/yr"),
        }
    }
}

/// Names for `--layer`.
pub fn layer_names() -> String {
    Layer::ALL.map(Layer::name).join(", ")
}

impl std::str::FromStr for Layer {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> anyhow::Result<Self> {
        Layer::ALL.into_iter().find(|l| l.name() == s).ok_or_else(|| anyhow::anyhow!("unknown layer `{s}`"))
    }
}

impl Layer {
    /// The colour of the layer at a world position (blocks).
    pub fn color(self, planet: &Planet, x: f64, y: f64) -> [u8; 3] {
        let (cx, cy) = planet.cell_at(x, y);
        let cell = planet.cell(cx, cy);
        let sea = planet.elevation(x, y) < 0.0;
        let shade = |c: [u8; 3]| if sea { c.map(|v| (v as f64 * SEA_SHADE) as u8) } else { c };
        match self {
            // `Layer::Blocks` is always rendered from the generated surface in `picture::area`;
            // fall back to elevation if `Layer::color` is called directly.
            Layer::Blocks | Layer::Elevation => hillshaded(planet, x, y),
            Layer::Water if cell.has_lake() => {
                if cell.salt {
                    SALT_LAKE
                } else {
                    LAKE
                }
            }
            Layer::Water => hillshaded(planet, x, y),
            Layer::Rock => shade(class(&ROCKS, cell.rock)),
            Layer::Plates => {
                let h = (cell.plate as u32).wrapping_mul(0x9E37_79B9);
                shade([(h >> 24) as u8 / 2 + 100, (h >> 16) as u8 / 2 + 100, (h >> 8) as u8 / 2 + 100])
            }
            Layer::Soil => shade(class(&SOILS, cell.soil)),
            Layer::Exposed | Layer::Caves => plain(hillshaded(planet, x, y)),
            Layer::Placers => {
                let ground = hillshaded(planet, x, y).map(|v| v / 2 + 64);
                // (The rarest there is a fair amount of.)
                let minerals = [(TIN, cell.tin), (GOLD, cell.gold), (FLINT, cell.flint)];
                let (color, share) = minerals.into_iter().find(|m| m.1 > 0.1).unwrap_or((FLINT, 0.0));
                let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * share) as u8;
                std::array::from_fn(|k| mix(ground[k], color[k]))
            }
            Layer::Sediment => shade(ramp(&SEDIMENT_TINTS, cell.sediment as f64)),
            Layer::Temperature => shade(ramp(&TEMPERATURE_TINTS, cell.temperature as f64)),
            Layer::Swing => shade(ramp(&SWING_TINTS, cell.swing as f64)),
            Layer::Precipitation => shade(ramp(&PRECIPITATION_TINTS, cell.precipitation as f64)),
        }
    }
}

/// A pale grey version of a colour, for marks to stand out on.
pub fn plain(c: [u8; 3]) -> [u8; 3] {
    let brightness = c.iter().map(|&v| v as u32).sum::<u32>() / 3;
    [(90 + brightness * 2 / 5) as u8; 3]
}

/// A class table's names and colours.
fn names<T>(table: &[(T, &'static str, [u8; 3])]) -> Vec<(&'static str, [u8; 3])> {
    table.iter().map(|(_, n, c)| (*n, *c)).collect()
}

/// A class's colour (magenta if the table lacks it).
fn class<T: PartialEq>(table: &[(T, &str, [u8; 3])], value: T) -> [u8; 3] {
    table.iter().find(|e| e.0 == value).map_or([255, 0, 255], |e| e.2)
}

/// Hypsometric tints, hill-shaded (lit from the north-west); the sea is flat.
fn hillshaded(planet: &Planet, x: f64, y: f64) -> [u8; 3] {
    let e = planet.elevation(x, y);
    if e < 0.0 {
        return ramp(&ELEVATION_TINTS, e);
    }
    let d = CELL_SIZE as f64;
    let gx = (planet.elevation(x + d, y) - planet.elevation(x - d, y)) / (2.0 * d);
    let gy = (planet.elevation(x, y + d) - planet.elevation(x, y - d)) / (2.0 * d);
    shaded(ramp(&ELEVATION_TINTS, e), gx, gy)
}

/// A colour lit as a slope of gradient `(gx, gy)` is, from the north-west.
pub fn shaded(c: [u8; 3], gx: f64, gy: f64) -> [u8; 3] {
    let (lx, ly, lz) = (-0.5, 0.5, std::f64::consts::FRAC_1_SQRT_2);
    let len = (gx * gx + gy * gy + 1.0).sqrt();
    let light = ((-gx * lx - gy * ly + lz) / len).max(0.0) / lz;
    c.map(|v| (v as f64 * (HILLSHADE_AMBIENT + (1.0 - HILLSHADE_AMBIENT) * light)).min(255.0) as u8)
}

/// The elevation's colour (before shading).
pub fn elevation_color(metres: f64) -> [u8; 3] {
    ramp(&ELEVATION_TINTS, metres)
}

/// Interpolates a colour ramp, clamping at its ends.
pub fn ramp(stops: &[(f64, [u8; 3])], v: f64) -> [u8; 3] {
    let i = stops.iter().position(|&(at, _)| v < at).unwrap_or(stops.len());
    if i == 0 {
        return stops[0].1;
    }
    if i == stops.len() {
        return stops[i - 1].1;
    }
    let ((a, ca), (b, cb)) = (stops[i - 1], stops[i]);
    let t = (v - a) / (b - a);
    std::array::from_fn(|k| (ca[k] as f64 + (cb[k] as f64 - ca[k] as f64) * t).round() as u8)
}
