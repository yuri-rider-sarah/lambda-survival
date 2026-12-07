//! The rock under the ground, by rock province: flat beds on platforms and in basins, folded
//! beds on mountain belts' flanks, steep metamorphic bands in their cores, volcanic rock in
//! arcs and rifts, granite in shields and batholiths, and a basement of granite (continents)
//! or basalt (oceans) below. Sea floors and lakes get sediment on top elsewhere.
//!

use crate::GenParams;
use crate::generator::Palette;
use crate::noise::Fbm2;
use crate::planet::Rock;
use crate::rng::{Stream, mix};
use lambda_world::BlockState;

/// Average thickness of a sedimentary bed, in blocks.
const BED_THICKNESS: f64 = 7.0;
/// How far beds undulate up and down, in blocks.
const BED_UNDULATION: f64 = 6.0;
/// Wavelength of the beds' undulation, in blocks.
const UNDULATION_WAVELENGTH: f64 = 256.0;
/// How far folded beds rise and fall, in blocks.
const FOLD_AMPLITUDE: f64 = 40.0;
/// Wavelength of folds, in blocks.
const FOLD_WAVELENGTH: f64 = 96.0;
/// Width of the steep bands of metamorphic rock, in blocks.
const BAND_WIDTH: f64 = 9.0;
/// Depth below sea level of the base of platforms' sedimentary cover, in blocks.
const PLATFORM_BASE: f64 = 120.0;
/// Depth of the base of basins' sediments, in blocks.
const BASIN_BASE: f64 = 300.0;
/// Depth of the base of volcanic rock in arcs and rifts, in blocks.
const VOLCANIC_BASE: f64 = 80.0;
/// Depth of the base of fold belts' beds, in blocks.
const FOLD_BASE: f64 = 200.0;
/// How far the bases of rock bodies wander up and down, in blocks.
const BASE_WANDER: f64 = 30.0;

/// The rock at any depth.
pub(crate) struct Strata {
    stream: Stream,
    undulation: Fbm2,
    fold: Fbm2,
    base: Fbm2,
}

/// What a column's rock is like, worked out once per column.
pub(super) struct ColumnStrata {
    rock: Rock,
    /// Below this, the basement.
    base: i32,
    /// The beds' offset at this column (undulation and folding), in blocks.
    shift: f64,
    /// Position across metamorphic bands, in bands.
    band: f64,
}

impl Strata {
    pub fn new(params: GenParams) -> Self {
        let stream = Stream::new(params.seed, "terrain/strata");
        let noise = |name: &str, wavelength| Fbm2::new(stream.child(name), params.shape, wavelength, 3, 0.5);
        Strata {
            undulation: noise("undulation", UNDULATION_WAVELENGTH),
            fold: noise("fold", FOLD_WAVELENGTH),
            base: noise("base", UNDULATION_WAVELENGTH),
            stream,
        }
    }

    pub(super) fn column(&self, rock: Rock, x: i32, y: i32) -> ColumnStrata {
        let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
        let depth = match rock {
            Rock::Platform => PLATFORM_BASE,
            Rock::Basin => BASIN_BASE,
            Rock::Volcanic | Rock::Rift => VOLCANIC_BASE,
            Rock::FoldBelt | Rock::OldOrogen => FOLD_BASE,
            _ => 0.0,
        };
        let shift = match rock {
            Rock::FoldBelt | Rock::OldOrogen => FOLD_AMPLITUDE * self.fold.get(fx, fy),
            _ => BED_UNDULATION * self.undulation.get(fx, fy),
        };
        ColumnStrata {
            rock,
            base: (-depth + BASE_WANDER * self.base.get(fx, fy)).round() as i32,
            shift,
            band: (fx + 0.5 * fy + FOLD_AMPLITUDE * self.fold.get(fx, fy)) / BAND_WIDTH,
        }
    }
}

impl ColumnStrata {
    /// The lowest height not in the basement, for rock that starts below `top`.
    pub fn base(&self, top: i32) -> i32 {
        self.base.min(top)
    }
}

impl Strata {
    /// The basement below every province's own rocks.
    pub(super) fn basement(&self, rock: Rock, b: &Palette) -> BlockState {
        match rock {
            Rock::OceanCrust | Rock::Basalt => b.basalt,
            _ => b.rock,
        }
    }

    /// The rock at height `z` of a column.
    pub(super) fn at(&self, c: &ColumnStrata, z: i32, b: &Palette) -> BlockState {
        if z < c.base {
            return self.basement(c.rock, b);
        }
        let bed = ((z as f64 + c.shift) / BED_THICKNESS).floor() as i64;
        // Each bed's rock, at random from the province's.
        let pick = |options: &[BlockState]| {
            let h = mix(self.stream.hash2(bed, c.rock as i64));
            options[(h % options.len() as u64) as usize]
        };
        match c.rock {
            Rock::OceanCrust | Rock::Rift | Rock::Basalt => b.basalt,
            Rock::Volcanic => pick(&[b.andesite, b.andesite, b.andesite, b.basalt]),
            Rock::Granite => b.rock,
            Rock::Platform => pick(&[b.sandstone, b.limestone, b.limestone, b.shale]),
            Rock::Basin => pick(&[b.sandstone, b.sandstone, b.shale, b.shale, b.limestone]),
            Rock::FoldBelt => pick(&[b.slate, b.shale, b.limestone, b.sandstone]),
            Rock::OldOrogen => pick(&[b.slate, b.slate, b.quartzite, b.schist]),
            // Steep bands, crossing the beds.
            Rock::Shield | Rock::Metamorphic => {
                let band = c.band.floor() as i64;
                let h = mix(self.stream.hash2(band, c.rock as i64));
                let bands: &[BlockState] = if c.rock == Rock::Shield {
                    &[b.gneiss, b.gneiss, b.rock]
                } else {
                    &[b.gneiss, b.schist, b.schist, b.marble, b.quartzite]
                };
                bands[(h % bands.len() as u64) as usize]
            }
        }
    }
}
