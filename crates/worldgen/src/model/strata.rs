//! The rock at any place, from its history (`planet::geology`), newest events first:
//!
//! 1. **Volcanic rock**, above the land it erupted onto: lava flows and ash in layers that
//!    follow the volcanoes' slopes.
//! 2. **Granite** that rose into the older rocks, in domes that widen downwards.
//! 3. **Sediments**, in formations some tens of blocks thick of one main stone each, laid down
//!    in beds with weak partings between some of them. From place to place a bed passes into
//!    the stone laid down at the same time under other conditions (sandier towards mountains).
//! 4. The **basement** under them: banded gneiss with granite, or the ocean floor's basalt.
//!
//! Mountain building **folded** the sediments and the basement, and heat and pressure changed
//! them, the more the deeper they were buried (`Geology::grade`): shale to slate, schist and
//! gneiss; limestone to marble; sandstone to quartzite. Erosion then decides what shows.
//!
//! What bends and mixes the rock (`Distortion`) varies smoothly, so it is worked out on a
//! lattice and interpolated.

use super::Material;
use crate::GenParams;
use crate::math::{floor, lerp};
use crate::noise::{Fbm2, Noise3};
use crate::planet::{Geology, Planet};
use crate::rng::{Rng, Stream};
use lambda_world::coords::CHUNK_SIZE;
use std::ops::Range;

/// Spacing of the lattice the distortion is worked out on, in blocks. Divides the chunk size.
const LATTICE: i32 = 8;
const _: () = assert!(CHUNK_SIZE % LATTICE == 0);

/// How far folds rise and fall where the rock is wholly folded, and their length, in blocks:
/// large folds with smaller ones on them.
const FOLDS: [(f64, f64); 2] = [(55.0, 230.0), (12.0, 67.0)];
/// How far folds lean over: blocks sideways per block of height.
const FOLD_LEAN: f64 = 0.6;
/// How far folds' lines wander from running straight along their belt, in blocks, and over
/// what distance.
const FOLD_WANDER: f64 = 90.0;
const FOLD_WANDER_WAVELENGTH: f64 = 500.0;
/// How far the rock is bent up and down everywhere, in blocks, and over what distance.
const BEND: f64 = 7.0;
const BEND_WAVELENGTH: f64 = 140.0;
/// Broad arches and basins: which formations lie at the sediments' top varies by this many
/// blocks of them, over this distance.
const WARP: f64 = 220.0;
const WARP_WAVELENGTH: f64 = 4000.0;
/// Size of the patches in which stones mix, in blocks: sideways, and up and down.
const PATCH_WAVELENGTH: f64 = 85.0;
const PATCH_HEIGHT: f64 = 26.0;
/// How far contacts between bodies of rock wander with those patches, in blocks.
const CONTACT_WANDER: f64 = 14.0;
/// How far lava flows and ash rise and fall over the ground they covered, in blocks. (They are
/// younger than the folds.)
const FLOW_ROUGHNESS: f64 = 5.0;
/// Banding of the basement: the wavelength of the pattern it follows (blocks), how many bands
/// that pattern's range has, and how far the bands lean (blocks sideways per block of height,
/// along X and Y).
const BAND_WAVELENGTH: f64 = 230.0;
const BANDS: f64 = 16.0;
const BAND_LEAN: (f64, f64) = (0.7, 0.45);

/// Below this height the crust is one mass: granite under continents, basalt under oceans.
const DEEP_CRUST: f64 = -330.0;
/// Sediments this thick (blocks) or more were laid down fast, near mountains; the thinner, the
/// more like a shallow sea's.
const BASIN_COVER: (f64, f64) = (260.0, 600.0);
/// How much the patches shift what stone a bed is made of.
const FACIES_PATCHES: f64 = 0.45;

/// Loose sediment: what settles goes by the water's energy, which patches vary, and falls with
/// depth under the sea. Energy at sea level and above; how much it falls per block below, and at
/// most; how much beds differ from each other, and their thickness (blocks).
const SHORE_ENERGY: f64 = 0.12;
const ENERGY_LOSS: f64 = 0.012;
const ENERGY_MOST_LOSS: f64 = 0.45;
const BED_ENERGY: f64 = 0.35;
const LOOSE_BED: f64 = 3.0;
/// Where the loss starts and stops, energy bends away from a straight line over a stretch of the
/// lattice by at most this.
const ENERGY_BEND: f64 = ENERGY_LOSS * LATTICE as f64 / 4.0;
/// Energies above which water leaves sand, and gravel.
const SAND_ENERGY: f64 = 0.0;
const GRAVEL_ENERGY: f64 = 0.38;

/// Grades (see `Geology::grade`) at which stones change.
const SLATE_GRADE: f64 = 0.4;
const MARBLE_GRADE: f64 = 0.6;
const SCHIST_GRADE: f64 = 0.8;
const GNEISS_GRADE: f64 = 1.35;
/// How much patches shift the grade.
const GRADE_PATCHES: f64 = 0.12;

/// A kind of rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stone {
    Granite,
    Basalt,
    Andesite,
    Tuff,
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
    pub const ALL: [Stone; 12] = [
        Stone::Granite,
        Stone::Basalt,
        Stone::Andesite,
        Stone::Tuff,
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
            Stone::Tuff => "tuff",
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
        !matches!(self, Stone::Shale | Stone::Slate | Stone::Schist | Stone::Tuff)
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
            Stone::Sandstone => Stone::Quartzite,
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

/// One layer of a pile: a bed, a parting, a lava flow.
#[derive(Copy, Clone, Debug)]
struct Layer {
    /// What it is made of, and what it passes into where conditions differed.
    stone: Stone,
    other: Stone,
    /// How different conditions must be for that (0–1).
    change: f32,
    /// Its top's and bottom's depth in the pile, in blocks.
    top: i32,
    bottom: i32,
    /// Hard, over a weak layer: it stands as a cliff on a hillside.
    holds_cliff: bool,
}

/// A pile of layers of varied thickness.
struct Pile {
    layers: Vec<Layer>,
    /// The layer at each depth (blocks) from [`Pile::TOP`] down.
    at: Vec<u16>,
}

impl Pile {
    /// Depths the piles span: more than any place reaches (warps and folds included).
    const TOP: i32 = -2000;
    const BOTTOM: i32 = 5000;

    /// The pile whose layers `next` makes, from the bottom up: each a thickness, its stones and
    /// how different conditions must be for the second.
    fn new(mut next: impl FnMut() -> (i32, Stone, Stone, f64)) -> Self {
        let mut layers: Vec<Layer> = Vec::new();
        let mut bottom = Self::BOTTOM;
        while bottom > Self::TOP {
            let (thickness, stone, other, change) = next();
            let top = bottom - thickness;
            let weak_below = layers.last().is_some_and(|below| !below.stone.is_hard());
            let holds_cliff = stone.is_hard() && weak_below && thickness >= MIN_LEDGE;
            layers.push(Layer { stone, other, change: change as f32, top, bottom, holds_cliff });
            bottom = top;
        }
        layers.reverse();
        let mut at = Vec::with_capacity((Self::BOTTOM - Self::TOP) as usize);
        for (k, l) in layers.iter().enumerate() {
            at.extend(std::iter::repeat_n(k as u16, (l.bottom - l.top.max(Self::TOP)) as usize));
        }
        Pile { layers, at }
    }

    #[inline]
    fn get(&self, depth: f64) -> &Layer {
        let k = (floor(depth) as i32 - Self::TOP).clamp(0, Self::BOTTOM - Self::TOP - 1);
        &self.layers[self.at[k as usize] as usize]
    }
}

/// Beds thinner than this (blocks) make no ledges.
const MIN_LEDGE: i32 = 4;

/// The sediments of continents: what a shallow sea laid down, and (the second stone) what
/// rivers brought from mountains at the same time.
fn sediments(stream: Stream) -> Pile {
    use Stone::*;
    /// A formation's stone, the stone it passes into nearer mountains, and its share.
    const FORMATIONS: [(Stone, Stone, u32); 5] = [
        (Limestone, Limestone, 2),
        (Limestone, Shale, 3),
        (Sandstone, Sandstone, 2),
        (Shale, Shale, 2),
        (Shale, Sandstone, 1),
    ];
    /// Thickness of a formation, of a bed, and of a parting, in blocks.
    const FORMATION: (i32, i32) = (18, 75);
    const BED: (i32, i32) = (4, 13);
    const PARTING: (i32, i32) = (1, 2);
    /// Chance that a bed has a parting under it.
    const PARTINGS: f64 = 0.5;

    let mut rng = stream.rng2(0, 0);
    let mut formation = FORMATIONS[0];
    let (mut left, mut change, mut parted) = (0, 0.5, false);
    Pile::new(move || {
        if left <= 0 {
            let options = FORMATIONS.iter().filter(|f| f.0 != formation.0);
            let mut pick = rng.below(options.clone().map(|f| f.2).sum());
            formation = *options
                .clone()
                .find(|f| {
                    let found = pick < f.2;
                    pick = pick.saturating_sub(f.2);
                    found
                })
                .expect("the shares add up");
            left = within(&mut rng, FORMATION);
            change = 0.25 + 0.6 * rng.unit();
        }
        let (stone, other, _) = formation;
        parted = !parted && rng.chance(PARTINGS);
        let thickness = within(&mut rng, if parted { PARTING } else { BED });
        left -= thickness;
        if parted {
            (thickness, Shale, Shale, 1.0)
        } else {
            (thickness, stone, other, change + 0.3 * (rng.unit() - 0.5))
        }
    })
}

/// Lava flows and ash: an arc's volcanoes', and (the second stone) a hotspot's or a rift's.
fn eruptions(stream: Stream) -> Pile {
    use Stone::*;
    let mut rng = stream.rng2(1, 0);
    // Eruptions change in style: each flow or fall of ash is of another kind than the last.
    let mut last = 0;
    Pile::new(move || {
        let kind = match (last, rng.unit()) {
            (0, u) if u < 0.7 => 1,
            (0, _) => 2,
            (_, u) if u < 0.75 => 0,
            (1, _) => 2,
            _ => 1,
        };
        last = kind;
        let change = 0.3 + 0.35 * rng.unit();
        match kind {
            0 => (within(&mut rng, (8, 26)), Andesite, Basalt, change),
            // Ash: little of it where the lava is runny.
            1 => (within(&mut rng, (2, 11)), Tuff, if rng.chance(0.3) { Tuff } else { Basalt }, change),
            _ => (within(&mut rng, (3, 9)), Basalt, Basalt, 1.0),
        }
    })
}

fn within(rng: &mut Rng, (a, b): (i32, i32)) -> i32 {
    a + rng.below((b - a + 1) as u32) as i32
}

/// What bends and mixes the rock at a place.
#[derive(Copy, Clone, Debug, Default)]
struct Distortion {
    /// How far folds and bends lowered the rock, in blocks.
    lowered: f64,
    /// The pattern of patches in which stones mix (about −1 to 1).
    patch: f64,
    /// The basement's banding: each band spans 1.
    band: f64,
}

impl Distortion {
    #[inline]
    fn lerp(a: Self, b: Self, t: f64) -> Self {
        Distortion {
            lowered: lerp(a.lowered, b.lowered, t),
            patch: lerp(a.patch, b.patch, t),
            band: lerp(a.band, b.band, t),
        }
    }
}

/// A body of rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Body {
    Volcanic,
    Granite,
    Sediments,
    Basement,
    OceanCrust,
}

/// What the ground is made of at a place under the soil.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ground {
    Rock(Stone),
    Loose(Material),
}

/// The rock at any place.
pub(crate) struct Strata {
    warp: Fbm2,
    wander: Fbm2,
    bend: Noise3,
    patches: Noise3,
    fine_patches: Noise3,
    bands: Fbm2,
    band_stones: Stream,
    sediments: Pile,
    eruptions: Pile,
}

/// What a column's rock is like, worked out once per column.
pub(crate) struct ColumnStrata {
    geology: Geology,
    /// Added to the depth under the sediments' top to find the bed.
    warp: f64,
    /// How much the sediments are a basin's, by a mountain belt (0–1).
    basin: f64,
}

/// The bed or flow at a place on the ground, for ledges.
pub(super) struct Bedding {
    /// How far up its thickness the place is (0–1), and its thickness, in blocks.
    pub share: f64,
    pub thickness: f64,
    /// Whether it stands as a cliff.
    pub holds_cliff: bool,
    /// Distance from the nearest contact with other bodies of rock, in blocks.
    pub inside: f64,
}

impl Strata {
    pub(super) fn new(params: GenParams) -> Self {
        let stream = Stream::new(params.seed, "terrain/strata");
        let fbm =
            |name: &str, wavelength, octaves| Fbm2::new(stream.child(name), params.shape, wavelength, octaves, 0.5);
        let noise3 = |name: &str, wavelength, height| Noise3::new(stream.child(name), params.shape, wavelength, height);
        Strata {
            warp: fbm("warp", WARP_WAVELENGTH, 2),
            wander: fbm("fold wander", FOLD_WANDER_WAVELENGTH, 2),
            bend: noise3("bend", BEND_WAVELENGTH, BEND_WAVELENGTH),
            patches: noise3("patches", PATCH_WAVELENGTH, PATCH_HEIGHT),
            fine_patches: noise3("fine patches", 0.4 * PATCH_WAVELENGTH, 0.4 * PATCH_HEIGHT),
            bands: fbm("bands", BAND_WAVELENGTH, 3),
            band_stones: stream.child("band stones"),
            sediments: sediments(stream.child("sediments")),
            eruptions: eruptions(stream.child("eruptions")),
        }
    }

    pub fn column(&self, planet: &Planet, x: i32, y: i32) -> ColumnStrata {
        let (x, y) = (x as f64 + 0.5, y as f64 + 0.5);
        let geology = planet.geology(x, y);
        ColumnStrata {
            geology,
            warp: WARP * self.warp.get(x, y),
            basin: ((geology.cover - BASIN_COVER.0) / (BASIN_COVER.1 - BASIN_COVER.0)).clamp(0.0, 1.0),
        }
    }

    /// The distortion at a place, whose geology is `g`.
    fn distortion(&self, g: &Geology, (x, y, z): (f64, f64, f64)) -> Distortion {
        self.distortion_in(&self.distortion_column(g, x, y), (x, y, z))
    }

    /// What the distortion shares over a column: how folded it is, and the folds' phase (blocks).
    fn distortion_column(&self, g: &Geology, x: f64, y: f64) -> (f64, f64) {
        (g.folding, if g.folding > 0.0 { g.across + FOLD_WANDER * self.wander.get(x, y) } else { 0.0 })
    }

    fn distortion_in(&self, &(folding, phase): &(f64, f64), (x, y, z): (f64, f64, f64)) -> Distortion {
        let mut lowered = BEND * self.bend.get(x, y, z);
        if folding > 0.0 {
            let u = phase + FOLD_LEAN * z;
            let folds = FOLDS.iter().map(|(height, length)| height * libm::sin(std::f64::consts::TAU * u / length));
            lowered += folding * folds.sum::<f64>();
        }
        let band = self.bands.get(x + BAND_LEAN.0 * z, y + BAND_LEAN.1 * z);
        Distortion {
            lowered,
            patch: 0.7 * self.patches.get(x, y, z) + 0.3 * self.fine_patches.get(x, y, z),
            band: BANDS * band + lowered / 25.0,
        }
    }

    #[inline]
    fn ground(&self, c: &ColumnStrata, z: i32, d: Distortion, loose: bool) -> Ground {
        if loose {
            Ground::Loose(self.settled(z, d, Self::energy(z, d)))
        } else {
            Ground::Rock(self.stone_of(self.body(c, z, d), c, z, d))
        }
    }

    /// Which body of rock height `z` of a column lies in, distorted by `d`.
    ///
    /// Each test compares something linear in height and distortion with a constant. So where
    /// the distortion is linear (between two lattice heights), a stretch whose ends are in the
    /// same body is in it all the way.
    #[inline]
    fn body(&self, c: &ColumnStrata, z: i32, d: Distortion) -> Body {
        let g = &c.geology;
        // The block's middle, moved by as much as contacts wander there.
        let height = z as f64 + 0.5;
        let contact = height + CONTACT_WANDER * d.patch;
        if contact > g.volcanic_base {
            return Body::Volcanic;
        }
        let oceanic = g.oceanic + 0.2 * d.patch > 0.5;
        if height + 3.0 * CONTACT_WANDER * d.patch < DEEP_CRUST {
            return if oceanic { Body::OceanCrust } else { Body::Granite };
        }
        if contact < g.granite_roof && !oceanic {
            return Body::Granite;
        }
        if g.surface - height + d.lowered < g.cover {
            Body::Sediments
        } else if oceanic {
            Body::OceanCrust
        } else {
            Body::Basement
        }
    }

    /// The stone at height `z` of a column in a body of rock.
    #[inline]
    fn stone_of(&self, body: Body, c: &ColumnStrata, z: i32, d: Distortion) -> Stone {
        let g = &c.geology;
        let height = z as f64 + 0.5;
        match body {
            Body::Volcanic => {
                let layer = self.eruptions.get(g.volcanic_top - height + FLOW_ROUGHNESS * d.patch);
                if g.mafic + FACIES_PATCHES * d.patch > layer.change as f64 { layer.other } else { layer.stone }
            }
            Body::Granite => Stone::Granite,
            Body::OceanCrust => Stone::Basalt,
            Body::Sediments => {
                let layer = self.sediments.get(g.surface - height + d.lowered + c.warp);
                let other = c.basin + FACIES_PATCHES * d.patch > layer.change as f64;
                let grade = g.grade(height) + GRADE_PATCHES * d.patch * g.folding;
                if other { layer.other } else { layer.stone }.metamorphosed(grade)
            }
            Body::Basement => match self.band_stones.hash2(floor(d.band), 0) % 8 {
                0 | 1 => Stone::Granite,
                2 => Stone::Schist,
                _ => Stone::Gneiss,
            },
        }
    }

    /// The energy of the water that laid down loose sediment at height `z`, its beds'
    /// differences aside.
    #[inline]
    fn energy(z: i32, d: Distortion) -> f64 {
        let loss = (ENERGY_LOSS * (-(z as f64 + 0.5)).max(0.0)).min(ENERGY_MOST_LOSS);
        SHORE_ENERGY - loss + 1.3 * d.patch
    }

    /// The loose sediment at height `z`, distorted by `d`, laid down by water of `energy`:
    /// lenses of gravel and sand where currents ran, mud where the water was still.
    #[inline]
    fn settled(&self, z: i32, d: Distortion, energy: f64) -> Material {
        let bed = floor((z as f64 + 0.5 * d.lowered) * (1.0 / LOOSE_BED));
        let unit = (self.band_stones.hash2(bed, 1) >> 32) as f64 * (1.0 / (1u64 << 32) as f64);
        Self::settled_at(energy + BED_ENERGY * (unit - 0.5))
    }

    /// What water of an energy leaves behind.
    #[inline]
    fn settled_at(energy: f64) -> Material {
        if energy > GRAVEL_ENERGY {
            Material::Gravel
        } else if energy > SAND_ENERGY {
            Material::Sand
        } else {
            Material::Clay
        }
    }

    /// The bedding of the ground at a place, if its rock is bedded there.
    pub(super) fn bedding(&self, planet: &Planet, (x, y, z): (f64, f64, f64)) -> Option<Bedding> {
        let g = planet.geology(x, y);
        let d = self.distortion(&g, (x, y, z));
        let above_base = z + CONTACT_WANDER * d.patch - g.volcanic_base;
        let (layer, depth, inside) = if above_base > 0.0 {
            let depth = g.volcanic_top - z + FLOW_ROUGHNESS * d.patch;
            (self.eruptions.get(depth), depth, above_base)
        } else {
            let depth = g.surface - z + d.lowered;
            let above_granite = z + CONTACT_WANDER * d.patch - g.granite_roof;
            let inside = (-above_base).min(above_granite).min(g.cover - depth);
            if inside <= 0.0 {
                return None;
            }
            let bed = depth + WARP * self.warp.get(x, y);
            (self.sediments.get(bed), bed, inside)
        };
        let thickness = (layer.bottom - layer.top) as f64;
        Some(Bedding {
            share: ((layer.bottom as f64 - depth) / thickness).clamp(0.0, 1.0),
            thickness,
            holds_cliff: layer.holds_cliff,
            inside,
        })
    }

    /// What the ground is like at one place (as [`Upright::each`] has it).
    pub fn at(&self, planet: &Planet, c: &ColumnStrata, (x, y, z): (i32, i32, i32), loose: bool) -> Ground {
        let corner = |v: i32| v.div_euclid(LATTICE) * LATTICE;
        let share = |v: i32| v.rem_euclid(LATTICE) as f64 / LATTICE as f64;
        let (x0, y0, z0) = (corner(x), corner(y), corner(z));
        let upright = |dx: i32, dy: i32| {
            let (x, y) = ((x0 + dx) as f64, (y0 + dy) as f64);
            let folds = self.distortion_column(&planet.geology(x, y), x, y);
            let at = |z: i32| self.distortion_in(&folds, (x, y, z as f64));
            Distortion::lerp(at(z0), at(z0 + LATTICE), share(z))
        };
        let row = |dy| Distortion::lerp(upright(0, dy), upright(LATTICE, dy), share(x));
        self.ground(c, z, Distortion::lerp(row(0), row(LATTICE), share(y)), loose)
    }
}

/// The rock of a chunk, with the distortion's lattice worked out once.
pub(crate) struct ChunkStrata<'a> {
    strata: &'a Strata,
    /// Lattice points, column by column from `bottom` up, then along X, then Y.
    lattice: Vec<Distortion>,
    /// Lattice points of a column.
    levels: usize,
    /// Height of the lowest lattice points.
    bottom: i32,
}

/// Lattice points along a chunk's side.
const SIDE: usize = (CHUNK_SIZE / LATTICE) as usize + 1;

impl<'a> ChunkStrata<'a> {
    /// The rock from height `bottom` up to below `top` of the chunk whose minimum corner is
    /// `(x0, y0)`.
    pub fn new(strata: &'a Strata, planet: &Planet, (x0, y0): (i32, i32), (bottom, top): (i32, i32)) -> Self {
        let bottom = bottom.div_euclid(LATTICE) * LATTICE;
        let levels = ((top - bottom).max(0) as usize).div_ceil(LATTICE as usize) + 1;
        let mut lattice = Vec::with_capacity(SIDE * SIDE * levels);
        for j in 0..SIDE as i32 {
            for i in 0..SIDE as i32 {
                let (x, y) = ((x0 + i * LATTICE) as f64, (y0 + j * LATTICE) as f64);
                let folds = strata.distortion_column(&planet.geology(x, y), x, y);
                lattice.extend(
                    (0..levels as i32).map(|k| strata.distortion_in(&folds, (x, y, (bottom + k * LATTICE) as f64))),
                );
            }
        }
        ChunkStrata { strata, lattice, levels, bottom }
    }

    /// The distortion of the column at `(x, y)` from the chunk's corner, at each lattice height.
    pub fn upright(&self, x: usize, y: usize) -> Upright<'_> {
        let step = LATTICE as usize;
        let (i, j) = (x / step, y / step);
        let (tx, ty) = ((x % step) as f64 / step as f64, (y % step) as f64 / step as f64);
        let column = |di: usize, dj: usize| {
            let start = ((j + dj) * SIDE + i + di) * self.levels;
            &self.lattice[start..start + self.levels]
        };
        let (a, b, c, d) = (column(0, 0), column(1, 0), column(0, 1), column(1, 1));
        let points = (0..self.levels)
            .map(|k| Distortion::lerp(Distortion::lerp(a[k], b[k], tx), Distortion::lerp(c[k], d[k], tx), ty))
            .collect();
        Upright { strata: self.strata, points, bottom: self.bottom }
    }
}

/// The distortion along one column of a chunk.
pub(crate) struct Upright<'a> {
    strata: &'a Strata,
    points: Vec<Distortion>,
    bottom: i32,
}

impl Upright<'_> {
    /// Calls `put` with what the ground is like at each height `range` of the column, from the
    /// bottom up: its rock, and loose sediment from `loose_from` up.
    pub fn each(&self, c: &ColumnStrata, range: Range<i32>, loose_from: i32, mut put: impl FnMut(Ground)) {
        let s = self.strata;
        let mut z = range.start;
        while z < range.end {
            // A stretch between two lattice heights, all rock or all loose.
            let loose = z >= loose_from;
            let k = (z - self.bottom) / LATTICE;
            let low = self.bottom + k * LATTICE;
            let end = (low + LATTICE).min(range.end).min(if loose { i32::MAX } else { loose_from });
            let (a, b) = (self.points[k as usize], self.points[k as usize + 1]);
            let at = |z: i32| Distortion::lerp(a, b, (z - low) as f64 * (1.0 / LATTICE as f64));
            let (first, last) = (at(z), at(end - 1));
            // One and the same all the way, if both ends show it is (see `Strata::body`).
            let same = if loose {
                let (e0, e1) = (Strata::energy(z, first), Strata::energy(end - 1, last));
                let least = Strata::settled_at(e0.min(e1) - 0.5 * BED_ENERGY - ENERGY_BEND);
                let most = Strata::settled_at(e0.max(e1) + 0.5 * BED_ENERGY + ENERGY_BEND);
                (least == most).then_some(Ground::Loose(least))
            } else {
                let body = s.body(c, z, first);
                let whole = match body {
                    _ if body != s.body(c, end - 1, last) => false,
                    Body::Granite | Body::OceanCrust => true,
                    Body::Basement => floor(first.band) == floor(last.band),
                    Body::Volcanic | Body::Sediments => {
                        for z in z..end {
                            put(Ground::Rock(s.stone_of(body, c, z, at(z))));
                        }
                        z = end;
                        continue;
                    }
                };
                whole.then(|| Ground::Rock(s.stone_of(body, c, z, first)))
            };
            for z in z..end {
                put(same.unwrap_or_else(|| s.ground(c, z, at(z), loose)));
            }
            z = end;
        }
    }
}

/// Up to this height every column is deep crust, wherever contacts wander.
pub(crate) const DEEP_CRUST_TOP: i32 = (DEEP_CRUST - 3.0 * CONTACT_WANDER) as i32 - 1;

impl ColumnStrata {
    /// The one stone of the column's deep crust, if it is certain which (away from the edges of
    /// continents, and where nothing younger reaches that deep).
    pub fn deep_crust(&self) -> Option<Stone> {
        let g = &self.geology;
        if g.volcanic_base < DEEP_CRUST {
            return None;
        }
        match g.oceanic {
            o if o < 0.3 => Some(Stone::Granite),
            o if o > 0.7 => Some(Stone::Basalt),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;
    use lambda_world::coords::{MAX_Z, MIN_Z};

    fn strata() -> Strata {
        Strata::new(GenParams { seed: 1, shape: WorldShape::new(512, 256).unwrap() })
    }

    fn stone(strata: &Strata, c: &ColumnStrata, z: i32) -> Stone {
        let d = Distortion::default();
        strata.stone_of(strata.body(c, z, d), c, z, d)
    }

    /// The stone in unfolded sediments `depth` blocks down.
    fn platform(strata: &Strata, warp: f64, depth: i32) -> Stone {
        let geology = Geology { cover: 1000.0, volcanic_base: 1e4, granite_roof: -1e4, ..Geology::default() };
        stone(strata, &ColumnStrata { geology, warp, basin: 0.0 }, -depth)
    }

    #[test]
    fn formations_are_thick_and_vary_from_place_to_place() {
        let strata = strata();
        // Limestone thick enough for caves, partings aside.
        let main: Vec<Stone> =
            strata.sediments.layers.iter().filter(|l| l.bottom - l.top > 2).map(|l| l.stone).collect();
        let runs = main.chunk_by(|a, b| a == b).filter(|r| r[0] == Stone::Limestone && r.len() >= 4).count();
        assert!(runs > 5, "{runs}");
        for stone in [Stone::Limestone, Stone::Sandstone, Stone::Shale] {
            assert!((0..40).any(|k| platform(&strata, k as f64 * 10.0 - 200.0, 5) == stone), "no {stone:?}");
        }
    }

    #[test]
    fn burial_changes_folded_sediments() {
        let strata = strata();
        let geology =
            Geology { cover: 5000.0, folding: 1.0, volcanic_base: 1e4, granite_roof: -1e4, ..Geology::default() };
        let stones = |surface: f64| -> Vec<Stone> {
            let c = ColumnStrata { geology: Geology { surface, ..geology }, warp: 0.0, basin: 0.0 };
            (0..300).map(|z| stone(&strata, &c, z)).collect()
        };
        let (shallow, deep) = (stones(350.0), stones(1300.0));
        assert!(shallow.contains(&Stone::Limestone) && !shallow.contains(&Stone::Marble));
        assert!(deep.contains(&Stone::Marble) && deep.contains(&Stone::Schist) && !deep.contains(&Stone::Shale));
    }

    #[test]
    fn stretches_are_as_their_blocks_one_by_one() {
        let params = GenParams { seed: 5, shape: WorldShape::new(128, 64).unwrap() };
        let planet = Planet::simulate(params).unwrap();
        let strata = Strata::new(params);
        for (x0, y0) in (0..12).map(|k| (k * 9 * CHUNK_SIZE, (k * 5 % 60 - 30) * CHUNK_SIZE)) {
            let chunk = ChunkStrata::new(&strata, &planet, (x0, y0), (MIN_Z, MAX_Z));
            let (x, y) = (11, 22);
            let c = strata.column(&planet, x0 + x, y0 + y);
            for loose_from in [MIN_Z, MAX_Z] {
                let mut z = MIN_Z;
                chunk.upright(x as usize, y as usize).each(&c, MIN_Z..MAX_Z, loose_from, |ground| {
                    let one = strata.at(&planet, &c, (x0 + x, y0 + y, z), z >= loose_from);
                    assert_eq!(ground, one, "{x0}, {y0}, {z}");
                    z += 1;
                });
                assert_eq!(z, MAX_Z);
            }
        }
    }

    #[test]
    fn piles_have_a_layer_at_every_depth() {
        let strata = strata();
        for pile in [&strata.sediments, &strata.eruptions] {
            for depth in Pile::TOP..Pile::BOTTOM {
                let l = pile.get(depth as f64);
                assert!((l.top..l.bottom).contains(&depth), "{depth}: {l:?}");
            }
        }
    }
}
