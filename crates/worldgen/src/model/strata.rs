//! The rock under the ground, by rock province: flat beds on platforms and in basins, folded
//! beds on mountain belts' flanks, steep metamorphic bands in their cores, volcanic rock in
//! arcs and rifts, granite in shields and batholiths, and a basement of granite (continents)
//! or basalt (oceans) below.
//!
//! Bedded rock is a pile of **formations**, some tens of blocks thick, each of one main stone
//! laid down in beds. A weak **parting** lies under some beds; where a hard bed over one comes
//! out on a hillside, the parting wears back and the bed stands as a cliff (`cliffs` asks
//! which beds do). Broad warps (arches and basins) bring different formations to the surface
//! from place to place.

use crate::GenParams;
use crate::noise::Fbm2;
use crate::planet::Rock;
use crate::rng::Stream;
use lambda_world::coords::{MAX_Z, MIN_Z};

/// Thickness of a bed, in blocks.
pub(super) const BED_THICKNESS: f64 = 7.0;
/// Thickness of a parting, in blocks: the bottom of the bed it undercuts.
const PARTING_THICKNESS: f64 = 2.0;
/// Average thickness of a formation, in beds.
const FORMATION_BEDS: i64 = 6;
/// Each boundary between formations lies up to this many beds (excluded) higher than evenly
/// spaced ones would, so formations are 3 to 9 beds thick. At most [`FORMATION_BEDS`].
const BOUNDARY_SPREAD: u64 = 4;
/// How far beds rise and fall in broad arches and basins, in blocks, and the wavelength of
/// those. They dip by a few degrees.
const WARP_AMPLITUDE: f64 = 200.0;
const WARP_WAVELENGTH: f64 = 4000.0;
/// How far beds undulate up and down, in blocks, and the wavelength.
const BED_UNDULATION: f64 = 6.0;
const UNDULATION_WAVELENGTH: f64 = 256.0;
/// How far folded beds rise and fall, in blocks, and the wavelength of the folds.
const FOLD_AMPLITUDE: f64 = 40.0;
const FOLD_WAVELENGTH: f64 = 96.0;
/// Number of metamorphic bands across the noise range (periodic in X so there is no seam).
const BAND_SCALE: f64 = 18.0;
/// Wavelength of the noise the metamorphic bands follow, in blocks.
const BAND_WAVELENGTH: f64 = 160.0;
/// Depth below sea level of the base of each province's rock body, in blocks.
const PLATFORM_BASE: f64 = 120.0;
const BASIN_BASE: f64 = 300.0;
const VOLCANIC_BASE: f64 = 80.0;
const FOLD_BASE: f64 = 200.0;
const SHIELD_BASE: f64 = 220.0;
const METAMORPHIC_BASE: f64 = 260.0;
/// How far the bases of rock bodies wander up and down, in blocks.
const BASE_WANDER: f64 = 30.0;

/// Lowest and highest bed that any height can lie in, however far its column's beds are
/// shifted.
const LOWEST_BED: i64 = bed_at(MIN_Z as f64 - MAX_SHIFT);
const HIGHEST_BED: i64 = bed_at(MAX_Z as f64 + MAX_SHIFT);
/// The most a column's beds are shifted, either way (noise reaches ±1).
const MAX_SHIFT: f64 = WARP_AMPLITUDE + BED_UNDULATION + FOLD_AMPLITUDE;

/// The bed at a height, given with the beds' shift added.
const fn bed_at(shifted: f64) -> i64 {
    (shifted / BED_THICKNESS).floor() as i64
}

/// A kind of rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stone {
    Granite,
    Basalt,
    Andesite,
    Sandstone,
    Limestone,
    Shale,
    Slate,
    Gneiss,
    Schist,
    Marble,
    Quartzite,
}

impl Stone {
    /// Every stone, in the order of their values.
    pub const ALL: [Stone; 11] = [
        Stone::Granite,
        Stone::Basalt,
        Stone::Andesite,
        Stone::Sandstone,
        Stone::Limestone,
        Stone::Shale,
        Stone::Slate,
        Stone::Gneiss,
        Stone::Schist,
        Stone::Marble,
        Stone::Quartzite,
    ];

    /// The name of its block.
    pub fn block(self) -> &'static str {
        match self {
            Stone::Granite => "granite",
            Stone::Basalt => "basalt",
            Stone::Andesite => "andesite",
            Stone::Sandstone => "sandstone",
            Stone::Limestone => "limestone",
            Stone::Shale => "shale",
            Stone::Slate => "slate",
            Stone::Gneiss => "gneiss",
            Stone::Schist => "schist",
            Stone::Marble => "marble",
            Stone::Quartzite => "quartzite",
        }
    }

    /// Whether a bed of it holds up a cliff when what lies under it wears back.
    fn is_hard(self) -> bool {
        match self {
            Stone::Shale | Stone::Slate | Stone::Schist => false,
            Stone::Granite
            | Stone::Basalt
            | Stone::Andesite
            | Stone::Sandstone
            | Stone::Limestone
            | Stone::Gneiss
            | Stone::Marble
            | Stone::Quartzite => true,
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

/// How a province's beds are made up.
struct Sequence {
    /// The formations' stones, each as likely as its share of the list (but never the same
    /// one twice in a row, if there are others).
    formations: &'static [Stone],
    /// Share of the beds with a parting under them.
    partings: f64,
    /// The partings' stone (`None`: too thin to show, as the rubble between lava flows).
    parting: Option<Stone>,
}

/// The beds of a province (`None` if its rock isn't bedded).
fn sequence(rock: Rock) -> Option<Sequence> {
    use Stone::*;
    Some(match rock {
        Rock::Platform => {
            Sequence { formations: &[Limestone, Limestone, Sandstone, Shale], partings: 0.6, parting: Some(Shale) }
        }
        Rock::Basin => Sequence {
            formations: &[Sandstone, Sandstone, Shale, Shale, Limestone],
            partings: 0.6,
            parting: Some(Shale),
        },
        Rock::FoldBelt => Sequence {
            formations: &[Limestone, Limestone, Slate, Shale, Sandstone],
            partings: 0.4,
            parting: Some(Shale),
        },
        Rock::OldOrogen => {
            Sequence { formations: &[Slate, Slate, Quartzite, Schist], partings: 0.5, parting: Some(Slate) }
        }
        Rock::Volcanic => {
            Sequence { formations: &[Andesite, Andesite, Andesite, Basalt], partings: 0.3, parting: None }
        }
        Rock::OceanCrust | Rock::Rift | Rock::Basalt => {
            Sequence { formations: &[Basalt], partings: 0.3, parting: None }
        }
        Rock::Shield | Rock::Metamorphic | Rock::Granite => return None,
    })
}

/// One bed of a province.
#[derive(Copy, Clone, Debug)]
struct Bed {
    stone: Stone,
    /// The stone of its lowest [`PARTING_THICKNESS`].
    foot: Stone,
    /// Hard, over a parting: it stands as a cliff on a hillside.
    holds_cliff: bool,
}

/// A bedded province's beds, from [`LOWEST_BED`] up to [`HIGHEST_BED`]: worked out once, as
/// every block of bedded rock looks one up.
struct Beds(Vec<Bed>);

impl Beds {
    fn new(stream: Stream, rock: Rock, sequence: &Sequence) -> Self {
        let key = rock as i64;
        let (stones, boundaries, partings) =
            (stream.child("formations"), stream.child("boundaries"), stream.child("partings"));
        // The formation evenly spaced boundaries would give a bed, or the one below it.
        let formation = |k: i64| {
            let (n, above) = (k.div_euclid(FORMATION_BEDS), k.rem_euclid(FORMATION_BEDS));
            if above < (boundaries.hash2(n, key) % BOUNDARY_SPREAD) as i64 { n - 1 } else { n }
        };
        let mut beds: Vec<Bed> = Vec::new();
        let mut last: Option<(i64, Stone)> = None;
        for k in LOWEST_BED..=HIGHEST_BED {
            let n = formation(k);
            let stone = match last {
                Some((m, stone)) if m == n => stone,
                // Never the stone of the formation below, or the two would be one.
                _ => {
                    let below = last.map(|(_, stone)| stone);
                    let mut options: Vec<Stone> =
                        sequence.formations.iter().copied().filter(|&s| Some(s) != below).collect();
                    if options.is_empty() {
                        options = sequence.formations.to_vec();
                    }
                    options[(stones.hash2(n, key) % options.len() as u64) as usize]
                }
            };
            last = Some((n, stone));
            let undercut = partings.rng2(k, key).chance(sequence.partings);
            beds.push(Bed {
                stone,
                foot: sequence.parting.filter(|_| undercut).unwrap_or(stone),
                holds_cliff: undercut && stone.is_hard(),
            });
        }
        Beds(beds)
    }

    fn get(&self, bed: i64) -> &Bed {
        &self.0[(bed - LOWEST_BED) as usize]
    }
}

/// The rock at any depth.
pub(crate) struct Strata {
    stream: Stream,
    warp: Fbm2,
    undulation: Fbm2,
    fold: Fbm2,
    base: Fbm2,
    bands: Fbm2,
    /// By rock province (`None` for those not bedded).
    beds: [Option<Beds>; Rock::ALL.len()],
}

/// What a column's rock is like, worked out once per column.
pub(crate) struct ColumnStrata {
    rock: Rock,
    /// Below this, the uniform basement (`None` when the province itself is the basement).
    base: Option<i32>,
    /// The beds' shift at this column, in blocks: a block at `z` is in the bed that lies at
    /// `z + shift` where beds are level.
    shift: f64,
    /// Band index for `Shield` / `Metamorphic` (periodic in X).
    band: i64,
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
    pub(super) fn new(params: GenParams) -> Self {
        let stream = Stream::new(params.seed, "terrain/strata");
        let noise = |name: &str, wavelength| Fbm2::new(stream.child(name), params.shape, wavelength, 3, 0.5);
        Strata {
            warp: Fbm2::new(stream.child("warp"), params.shape, WARP_WAVELENGTH, 2, 0.5),
            undulation: noise("undulation", UNDULATION_WAVELENGTH),
            fold: noise("fold", FOLD_WAVELENGTH),
            base: noise("base", UNDULATION_WAVELENGTH),
            bands: noise("bands", BAND_WAVELENGTH),
            beds: Rock::ALL.map(|rock| sequence(rock).map(|s| Beds::new(stream, rock, &s))),
            stream,
        }
    }

    /// How far a province's beds are shifted at a position, in blocks (added to a height, it
    /// gives the height the same bed has where beds are level), and the shift's gradient.
    pub(super) fn bed_shift(&self, rock: Rock, x: f64, y: f64) -> (f64, [f64; 2]) {
        let fold = if is_folded(rock) { FOLD_AMPLITUDE } else { 0.0 };
        let parts = [(&self.warp, WARP_AMPLITUDE), (&self.undulation, BED_UNDULATION), (&self.fold, fold)];
        parts.iter().filter(|(_, a)| *a > 0.0).fold((0.0, [0.0; 2]), |(v, g), (noise, a)| {
            let (nv, ng) = noise.sample(x, y);
            (v + a * nv, [g[0] + a * ng[0], g[1] + a * ng[1]])
        })
    }

    /// Whether a province's bed (counted from sea level where beds are level) stands as a
    /// cliff where it comes out on a hillside: a hard one with a parting under it.
    pub(super) fn holds_cliff(&self, rock: Rock, bed: i64) -> bool {
        self.beds[rock as usize].as_ref().is_some_and(|b| b.get(bed).holds_cliff)
    }

    pub fn column(&self, rock: Rock, x: i32, y: i32) -> ColumnStrata {
        let depth = match rock {
            // Uniform provinces match their basement everywhere: skip all noise evaluations.
            Rock::OceanCrust | Rock::Basalt | Rock::Granite => {
                return ColumnStrata { rock, base: None, shift: 0.0, band: 0 };
            }
            Rock::Platform => PLATFORM_BASE,
            Rock::Basin => BASIN_BASE,
            Rock::Volcanic | Rock::Rift => VOLCANIC_BASE,
            Rock::FoldBelt | Rock::OldOrogen => FOLD_BASE,
            Rock::Shield => SHIELD_BASE,
            Rock::Metamorphic => METAMORPHIC_BASE,
        };
        let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
        let base = Some((-depth + BASE_WANDER * self.base.get(fx, fy)).round() as i32);
        let (shift, band) = match rock {
            // Steep bands, following periodic noise so that they wrap seamlessly in X.
            Rock::Shield | Rock::Metamorphic => (0.0, (self.bands.get(fx, fy) * BAND_SCALE).floor() as i64),
            _ => (self.bed_shift(rock, fx, fy).0, 0),
        };
        ColumnStrata { rock, base, shift, band }
    }

    /// The basement below every province's own rocks.
    pub fn basement(&self, rock: Rock) -> Stone {
        match rock {
            Rock::OceanCrust | Rock::Basalt => Stone::Basalt,
            _ => Stone::Granite,
        }
    }

    /// The rock at height `z` of a column.
    pub fn at(&self, c: &ColumnStrata, z: i32) -> Stone {
        use Stone::*;
        if c.base.is_none_or(|base| z < base) {
            return self.basement(c.rock);
        }
        if let Some(beds) = &self.beds[c.rock as usize] {
            let shifted = z as f64 + c.shift;
            let k = bed_at(shifted);
            let bed = beds.get(k);
            return if shifted - k as f64 * BED_THICKNESS < PARTING_THICKNESS { bed.foot } else { bed.stone };
        }
        let bands: &[Stone] = match c.rock {
            Rock::Metamorphic => &[Gneiss, Schist, Schist, Marble, Quartzite],
            _ => &[Gneiss, Gneiss, Granite],
        };
        bands[(self.stream.hash2(c.band, c.rock as i64) % bands.len() as u64) as usize]
    }
}

/// Whether a province's beds are folded.
fn is_folded(rock: Rock) -> bool {
    matches!(rock, Rock::FoldBelt | Rock::OldOrogen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    #[test]
    fn formations_are_thick_and_vary_from_place_to_place() {
        let shape = WorldShape::new(512, 256).unwrap();
        let strata = Strata::new(GenParams { seed: 1, shape });
        // Limestone thick enough for caves, partings aside.
        let beds = strata.beds[Rock::Platform as usize].as_ref().unwrap();
        let thickest = beds.0.chunk_by(|a, b| a.stone == b.stone).map(|f| f.len()).max().unwrap();
        assert!(thickest as i64 >= FORMATION_BEDS, "{thickest} beds");
        // The same height isn't the same rock all over the planet.
        let at_sea_level: Vec<Stone> =
            (0..64).map(|k| strata.at(&strata.column(Rock::Platform, k * 256, k * 97), 0)).collect();
        for stone in [Stone::Limestone, Stone::Sandstone, Stone::Shale] {
            assert!(at_sea_level.contains(&stone), "no {stone:?}");
        }
    }

    #[test]
    fn every_height_has_a_rock_however_the_beds_are_shifted() {
        let strata = Strata::new(GenParams { seed: 1, shape: WorldShape::new(64, 32).unwrap() });
        for rock in Rock::ALL {
            for shift in [-MAX_SHIFT, 0.0, MAX_SHIFT] {
                let c = ColumnStrata { rock, base: Some(MIN_Z), shift, band: 0 };
                (MIN_Z..MAX_Z).for_each(|z| _ = strata.at(&c, z));
            }
        }
    }
}
