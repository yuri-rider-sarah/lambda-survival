//! The rock under the ground, by rock province: flat beds on platforms and in basins, folded
//! beds on mountain belts' flanks, steep metamorphic bands in their cores, volcanic rock in
//! arcs and rifts, granite in shields and batholiths, and a basement of granite (continents)
//! or basalt (oceans) below.

use crate::GenParams;
use crate::generator::Palette;
use crate::noise::Fbm2;
use crate::planet::Rock;
use crate::rng::Stream;
use lambda_world::BlockState;

/// Average thickness of a sedimentary bed, in blocks (shared with `model::cliffs`).
pub(crate) const BED_THICKNESS: f64 = 7.0;
/// How far beds undulate up and down, in blocks (shared with `model::cliffs`).
pub(crate) const BED_UNDULATION: f64 = 6.0;
/// Wavelength of the beds' undulation, in blocks (shared with `model::cliffs`).
pub(crate) const UNDULATION_WAVELENGTH: f64 = 256.0;
/// How far folded beds rise and fall, in blocks.
const FOLD_AMPLITUDE: f64 = 40.0;
/// Wavelength of folds, in blocks.
const FOLD_WAVELENGTH: f64 = 96.0;
/// Number of metamorphic bands across the noise range (periodic in X so there is no seam).
const BAND_SCALE: f64 = 18.0;
/// Depth below sea level of the base of each province's rock body, in blocks.
const PLATFORM_BASE: f64 = 120.0;
const BASIN_BASE: f64 = 300.0;
const VOLCANIC_BASE: f64 = 80.0;
const FOLD_BASE: f64 = 200.0;
const SHIELD_BASE: f64 = 220.0;
const METAMORPHIC_BASE: f64 = 260.0;
/// How far the bases of rock bodies wander up and down, in blocks.
const BASE_WANDER: f64 = 30.0;

/// The rock at any depth.
pub(crate) struct Strata {
    stream: Stream,
    undulation: Fbm2,
    fold: Fbm2,
    base: Fbm2,
    bands: Fbm2,
}

/// What a column's rock is like, worked out once per column.
pub(super) struct ColumnStrata {
    rock: Rock,
    /// Below this, the uniform basement (`None` when the province itself is the basement).
    base: Option<i32>,
    /// The beds' offset at this column (undulation and folding), in blocks.
    shift: f64,
    /// Band index for `Shield` / `Metamorphic` (periodic in X).
    band: i64,
}

impl Strata {
    pub fn new(params: GenParams) -> Self {
        let stream = Stream::new(params.seed, "terrain/strata");
        let noise = |name: &str, wavelength| Fbm2::new(stream.child(name), params.shape, wavelength, 3, 0.5);
        Strata {
            undulation: noise("undulation", UNDULATION_WAVELENGTH),
            fold: noise("fold", FOLD_WAVELENGTH),
            base: noise("base", UNDULATION_WAVELENGTH),
            bands: noise("bands", 160.0),
            stream,
        }
    }

    pub(super) fn column(&self, rock: Rock, x: i32, y: i32) -> ColumnStrata {
        // Uniform provinces match their basement everywhere: skip all noise evaluations.
        if matches!(rock, Rock::OceanCrust | Rock::Basalt | Rock::Granite) {
            return ColumnStrata { rock, base: None, shift: 0.0, band: 0 };
        }
        let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
        let depth = match rock {
            Rock::Platform => PLATFORM_BASE,
            Rock::Basin => BASIN_BASE,
            Rock::Volcanic | Rock::Rift => VOLCANIC_BASE,
            Rock::FoldBelt | Rock::OldOrogen => FOLD_BASE,
            Rock::Shield => SHIELD_BASE,
            Rock::Metamorphic => METAMORPHIC_BASE,
            Rock::OceanCrust | Rock::Basalt | Rock::Granite => unreachable!(),
        };
        let base = Some((-depth + BASE_WANDER * self.base.get(fx, fy)).round() as i32);
        let (shift, band) = match rock {
            Rock::FoldBelt | Rock::OldOrogen => (FOLD_AMPLITUDE * self.fold.get(fx, fy), 0),
            Rock::Shield | Rock::Metamorphic => {
                // Pure periodic Fbm2 banding so steep metamorphic bands wrap seamlessly in X.
                let b = (self.bands.get(fx, fy) * BAND_SCALE).floor() as i64;
                (0.0, b)
            }
            Rock::Rift => (0.0, 0),
            _ => (BED_UNDULATION * self.undulation.get(fx, fy), 0),
        };
        ColumnStrata { rock, base, shift, band }
    }
}

impl ColumnStrata {
    /// The lowest height not in the uniform basement, for rock that starts below `top`.
    pub fn base(&self, top: i32) -> i32 {
        match self.base {
            Some(b) => b.min(top),
            None => top,
        }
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
        if c.base.is_none_or(|base| z < base) {
            return self.basement(c.rock, b);
        }
        let pick = |key: i64, options: &[BlockState]| {
            let h = self.stream.hash2(key, c.rock as i64);
            options[(h % options.len() as u64) as usize]
        };
        match c.rock {
            Rock::OceanCrust | Rock::Rift | Rock::Basalt => b.basalt,
            Rock::Granite => b.rock,
            Rock::Shield => pick(c.band, &[b.gneiss, b.gneiss, b.rock]),
            Rock::Metamorphic => pick(c.band, &[b.gneiss, b.schist, b.schist, b.marble, b.quartzite]),
            _ => {
                let bed = ((z as f64 + c.shift) / BED_THICKNESS).floor() as i64;
                match c.rock {
                    Rock::Volcanic => pick(bed, &[b.andesite, b.andesite, b.andesite, b.basalt]),
                    Rock::Platform => pick(bed, &[b.sandstone, b.limestone, b.limestone, b.shale]),
                    Rock::Basin => pick(bed, &[b.sandstone, b.sandstone, b.shale, b.shale, b.limestone]),
                    Rock::FoldBelt => pick(bed, &[b.slate, b.shale, b.limestone, b.sandstone]),
                    Rock::OldOrogen => pick(bed, &[b.slate, b.slate, b.quartzite, b.schist]),
                    _ => unreachable!(),
                }
            }
        }
    }
}
