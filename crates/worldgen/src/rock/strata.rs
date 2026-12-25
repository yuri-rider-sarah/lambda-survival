//! The rock at any place, from its history ([`Geology`]), newest events first:
//!
//! 1. **Dykes and necks**: cracks around volcanoes, and their vents, filled with magma.
//! 2. **Volcanic rock**, above the land it erupted onto: lava flows and ash in layers that
//!    follow the volcanoes' slopes.
//! 3. **Granite** that rose into the older rocks, in domes that widen downwards.
//! 4. **Sediments**, in formations some tens of blocks thick of one main stone each, laid down
//!    in beds with weak partings between some of them. From place to place a bed passes into
//!    the stone laid down at the same time under other conditions (sandier towards mountains).
//! 5. The **basement** under them: banded gneiss with granite, and belts of greenstone; or the
//!    ocean floor's basalt over gabbro.
//!
//! Everything older than the volcanoes was moved by **faults**: steep ones everywhere, that
//! dropped one side a little, and in mountain belts **thrusts**, gently sloping ones over which
//! sheets of rock were pushed outwards, older rock onto younger.
//!
//! Mountain building also **folded** the sediments and the basement, and heat and pressure
//! changed them, the more the deeper they were buried (`Geology::grade`): shale to slate,
//! schist and gneiss; limestone to marble; sandstone to quartzite; and at the greatest depth
//! the rock melted in part, into granite. Erosion then decides what shows.

use super::pile::{Pile, eruptions, sediments};
use super::{Geology, GeologyMap, Ground, Loose, Stone};
use crate::GenParams;
use crate::math::{floor, lerp, smoothstep};
use crate::noise::{Fbm2, Noise2, Noise3};
use crate::rng::Stream;

/// How far folds rise and fall where the rock is wholly folded, and their length, in blocks:
/// large folds with smaller ones on them.
const FOLDS: [(f64, f64); 2] = [(55.0, 230.0), (12.0, 67.0)];
/// How far folds lean over: blocks sideways per block of height.
const FOLD_LEAN: f64 = 0.6;
/// How far folds' and thrusts' lines wander from running straight along their belt, in blocks,
/// and over what distance.
const BELT_WANDER: f64 = 90.0;
const BELT_WANDER_WAVELENGTH: f64 = 500.0;
/// Thrusts: how far apart they come up, how far rock was raised over each (blocks), how far
/// they lean (blocks sideways per block of height), and how near the belt's axis they begin.
const THRUST_SPACING: f64 = 420.0;
const THRUST_RAISE: f64 = 170.0;
const THRUST_LEAN: f64 = 1.5;
const THRUST_BEGIN: f64 = 200.0;
/// Steep faults: how far they dropped one side, in blocks; how far apart they are, roughly;
/// and how far they lean (blocks sideways per block of height, along X and Y).
const FAULT_DROP: f64 = 22.0;
const FAULT_WAVELENGTH: f64 = 800.0;
const FAULT_LEAN: (f64, f64) = (0.3, 0.15);
/// How far the rock is bent up and down everywhere, in blocks, and over what distance.
const BEND: f64 = 7.0;
const BEND_WAVELENGTH: f64 = 140.0;
/// Broad arches and basins: which formations lie at the sediments' top varies by this many
/// blocks of them, over this distance.
const WARP: f64 = 330.0;
const WARP_WAVELENGTH: f64 = 4500.0;
/// Size of the patches in which stones mix, in blocks: sideways, and up and down.
const PATCH_WAVELENGTH: f64 = 85.0;
const PATCH_HEIGHT: f64 = 26.0;
/// How far contacts between bodies of rock wander with those patches, in blocks.
const CONTACT_WANDER: f64 = 14.0;
/// How far lava flows and ash rise and fall over the ground they covered, in blocks. (They are
/// younger than the folds.)
const FLOW_ROUGHNESS: f64 = 5.0;

/// Dykes run out from a volcano in this many directions, either way.
const DYKES: f64 = 5.0;
/// Half a dyke's thickness, in blocks, and the share of its volcano's height above which it is
/// whole.
const DYKE_HALF_WIDTH: f64 = 1.6;
const DYKE_WHOLE: f64 = 0.12;
/// How far (radians of [`DYKES`] turns) dykes stray from straight.
const DYKE_WANDER: f64 = 1.1;
/// Radius of a volcano's neck, in blocks.
const NECK_RADIUS: f64 = 16.0;

/// Banding of the basement: the wavelength of the pattern it follows (blocks), how many bands
/// that pattern's range has, and how far the bands lean (blocks sideways per block of height,
/// along X and Y).
const BAND_WAVELENGTH: f64 = 230.0;
const BANDS: f64 = 16.0;
const BAND_LEAN: (f64, f64) = (0.7, 0.45);
/// Share of the basement's bands that is granite, at least and at most, from region to region
/// (of about [`GRANITE_WAVELENGTH`]), and how much more where the rock melted in part.
const GRANITE_BANDS: (f64, f64) = (0.05, 0.45);
const GRANITE_WAVELENGTH: f64 = 2200.0;
const MELTED: f64 = 0.4;
/// Grades between which melting sets in.
const MELTING: (f64, f64) = (1.1, 2.0);
/// Share of the bands that is greenstone in the middle of a greenstone belt; the pattern such
/// belts follow, and their width (a share of the pattern's range).
const GREENSTONE_BANDS: f64 = 0.8;
const GREENSTONE_WAVELENGTH: f64 = 2600.0;
const GREENSTONE_WIDTH: f64 = 0.16;
/// Share of the bands that is schist.
const SCHIST_BANDS: f64 = 0.1;

/// Below this height the crust is one mass: granite under continents, gabbro under oceans.
const DEEP_CRUST: f64 = -330.0;
/// Thickness of the ocean floor's basalt, over gabbro, in blocks.
const OCEAN_BASALT: f64 = 110.0;
/// Sediments this thick (blocks) or more were laid down fast, near mountains; the thinner, the
/// more like a shallow sea's.
const BASIN_COVER: (f64, f64) = (260.0, 800.0);
/// How much the patches shift what stone a layer is made of, and the grade.
const FACIES_PATCHES: f64 = 0.45;
const GRADE_PATCHES: f64 = 0.12;

/// Loose sediment: what settles goes by the water's energy, which patches vary. Energy where
/// rivers ran, which is down to the sea's level in the ice ages (blocks); how much it falls per
/// block below that, and at most; how much beds differ from each other, and their thickness
/// (blocks).
const RIVER_ENERGY: f64 = 0.2;
const LOWSTAND: f64 = -30.0;
const ENERGY_LOSS: f64 = 0.012;
const ENERGY_MOST_LOSS: f64 = 0.5;
const PATCH_ENERGY: f64 = 1.3;
const BED_ENERGY: f64 = 0.35;
const LOOSE_BED: f64 = 3.0;
/// Energies above which water leaves sand, and gravel.
const SAND_ENERGY: f64 = 0.0;
const GRAVEL_ENERGY: f64 = 0.45;

/// What bends, moves and mixes the rock at a place. Everything in it varies smoothly.
#[derive(Copy, Clone, Debug, Default)]
pub(super) struct Distortion {
    /// How far folds and bends lowered the rock, in blocks.
    lowered: f64,
    /// The pattern of patches in which stones mix (about −1 to 1).
    patch: f64,
    /// The basement's banding: each band spans 1.
    band: f64,
    /// Position across the thrust sheets: each spans 1.
    sheet: f64,
    /// Distance from the nearest steep fault, roughly, in blocks: positive on the side that
    /// dropped.
    fault: f64,
    /// Distance from the nearest dyke's middle, in blocks, positive on one side.
    dyke: f64,
}

impl Distortion {
    #[inline]
    pub fn lerp(a: Self, b: Self, t: f64) -> Self {
        Distortion {
            lowered: lerp(a.lowered, b.lowered, t),
            patch: lerp(a.patch, b.patch, t),
            band: lerp(a.band, b.band, t),
            sheet: lerp(a.sheet, b.sheet, t),
            fault: lerp(a.fault, b.fault, t),
            dyke: lerp(a.dyke, b.dyke, t),
        }
    }
}

/// What the distortion shares over a column.
pub(super) struct Upright {
    x: f64,
    y: f64,
    folding: f64,
    /// Position across the mountain belt, and distance from its axis, in blocks.
    phase: f64,
    from_axis: f64,
    /// Distance from the nearest dyke's middle, in blocks, positive on one side: they stand
    /// upright.
    dyke: f64,
}

/// A body of rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Body {
    Dyke,
    Volcanic,
    Granite,
    Sediments,
    Basement,
    OceanFloor,
    DeepOceanCrust,
}

/// Where in a layered body a place is. All of it is linear in height and distortion (but at
/// faults).
#[derive(Copy, Clone, Debug)]
pub(super) struct Layered {
    /// Depth in the pile, in blocks.
    depth: f64,
    /// How different from the usual the conditions were (see `Layer`).
    conditions: f64,
    /// Metamorphic grade.
    grade: f64,
}

impl Layered {
    #[inline]
    pub fn at(body: Body, c: &ColumnStrata, z: i32, d: Distortion) -> Self {
        let g = &c.geology;
        let height = z as f64 + 0.5;
        let patches = FACIES_PATCHES * d.patch;
        if body == Body::Volcanic {
            let depth = g.volcanic_top - height + FLOW_ROUGHNESS * d.patch;
            Layered { depth, conditions: g.mafic + patches, grade: 0.0 }
        } else {
            let depth = g.surface - height + d.lowered + c.raised(d) + c.warp;
            Layered { depth, conditions: c.basin + patches, grade: grade(c, z, d) }
        }
    }

    #[inline]
    pub fn lerp(a: Self, b: Self, t: f64) -> Self {
        Layered {
            depth: lerp(a.depth, b.depth, t),
            conditions: lerp(a.conditions, b.conditions, t),
            grade: lerp(a.grade, b.grade, t),
        }
    }
}

/// The metamorphic grade at height `z` of a column distorted by `d`.
#[inline]
fn grade(c: &ColumnStrata, z: i32, d: Distortion) -> f64 {
    c.geology.grade(z as f64 + 0.5 - c.raised(d)) + GRADE_PATCHES * d.patch * c.geology.folding
}

/// The rock at any place.
pub(crate) struct Strata {
    warp: Fbm2,
    wander: Fbm2,
    bend: Noise3,
    patches: Noise3,
    fine_patches: Noise3,
    faults: Noise2,
    bands: Fbm2,
    granite: Fbm2,
    greenstone: Fbm2,
    choices: Stream,
    sediments: Pile,
    eruptions: Pile,
}

/// What a column's rock is like, worked out once per column.
pub(crate) struct ColumnStrata {
    geology: Geology,
    /// See `Geology::sediments_reach`.
    sediments_reach: f64,
    /// Added to the depth under the sediments' top to find the bed.
    warp: f64,
    /// How much the sediments are a basin's, by a mountain belt (0–1).
    basin: f64,
    /// Shares of the basement's bands that are granite and greenstone.
    granite: f64,
    greenstone: f64,
    /// How far thrusts raised rock here, in blocks.
    thrust: f64,
    dyke_half_width: f64,
}

/// The bed or flow at a place on the ground, for ledges.
pub(crate) struct Bedding {
    /// How far up its thickness the place is (0–1), and its thickness, in blocks.
    pub share: f64,
    pub thickness: f64,
    /// Whether it stands as a cliff.
    pub holds_cliff: bool,
    /// Distance from the nearest contact with other bodies of rock, in blocks.
    pub inside: f64,
}

impl ColumnStrata {
    /// How much deeper than its place the rock of a column at `d` comes from (blocks), over
    /// thrusts and beside steep faults.
    #[inline]
    fn raised(&self, d: Distortion) -> f64 {
        self.thrust * (d.sheet - floor(d.sheet) as f64 - 0.5) + self.dropped(d)
    }

    /// The part of that from steep faults.
    #[inline]
    fn dropped(&self, d: Distortion) -> f64 {
        if d.fault > 0.0 { -0.5 * FAULT_DROP } else { 0.5 * FAULT_DROP }
    }

    /// Whether no fault or dyke of the column passes between `a` and `b`, two ends of a stretch
    /// along which the distortion is linear.
    #[inline]
    pub(super) fn unbroken(&self, a: Distortion, b: Distortion) -> bool {
        let w = self.dyke_half_width;
        floor(a.sheet) == floor(b.sheet)
            && (a.fault > 0.0) == (b.fault > 0.0)
            && (w == 0.0 || a.dyke.min(b.dyke) > w || a.dyke.max(b.dyke) < -w)
    }

    /// The one stone of the column's deep crust, if it is certain which (away from the edges of
    /// continents, and where nothing younger reaches that deep).
    pub fn deep_crust(&self) -> Option<Stone> {
        let g = &self.geology;
        if g.volcanic_base < DEEP_CRUST || self.dyke_half_width > 0.0 {
            return None;
        }
        match g.oceanic {
            o if o < 0.3 => Some(Stone::Granite),
            o if o > 0.7 => Some(Stone::Gabbro),
            _ => None,
        }
    }
}

/// Up to this height every column is deep crust, wherever contacts wander.
pub(crate) const DEEP_CRUST_TOP: i32 = (DEEP_CRUST - 3.0 * CONTACT_WANDER) as i32 - 1;

impl Strata {
    pub fn new(params: GenParams) -> Self {
        let stream = Stream::new(params.seed, "terrain/strata");
        let fbm =
            |name: &str, wavelength, octaves| Fbm2::new(stream.child(name), params.shape, wavelength, octaves, 0.5);
        let noise3 = |name: &str, wavelength, height| Noise3::new(stream.child(name), params.shape, wavelength, height);
        Strata {
            warp: fbm("warp", WARP_WAVELENGTH, 2),
            wander: fbm("belt wander", BELT_WANDER_WAVELENGTH, 2),
            bend: noise3("bend", BEND_WAVELENGTH, BEND_WAVELENGTH),
            patches: noise3("patches", PATCH_WAVELENGTH, PATCH_HEIGHT),
            fine_patches: noise3("fine patches", 0.4 * PATCH_WAVELENGTH, 0.4 * PATCH_HEIGHT),
            faults: Noise2::new(stream.child("faults"), params.shape, FAULT_WAVELENGTH),
            bands: fbm("bands", BAND_WAVELENGTH, 3),
            granite: fbm("granite bands", GRANITE_WAVELENGTH, 2),
            greenstone: fbm("greenstone belts", GREENSTONE_WAVELENGTH, 3),
            choices: stream.child("choices"),
            sediments: sediments(stream.child("sediments")),
            eruptions: eruptions(stream.child("eruptions")),
        }
    }

    /// What the rock of the column holding `(x, y)` (blocks) is like.
    pub fn column(&self, map: &GeologyMap, x: f64, y: f64) -> ColumnStrata {
        let mut c = self.column_of_layers(map.at(x, y), x, y);
        let region = smoothstep(0.5 + 0.9 * self.granite.get(x, y));
        let belt = (1.0 - self.greenstone.get(x, y).abs() / GREENSTONE_WIDTH).max(0.0);
        c.granite = lerp(GRANITE_BANDS.0, GRANITE_BANDS.1, region);
        // (Mountain building since destroyed them.)
        c.greenstone = GREENSTONE_BANDS * smoothstep(2.0 * belt) * (1.0 - c.geology.folding).max(0.0);
        c
    }

    /// The same, all but the basement's.
    fn column_of_layers(&self, geology: Geology, x: f64, y: f64) -> ColumnStrata {
        ColumnStrata {
            sediments_reach: geology.sediments_reach(),
            geology,
            warp: WARP * self.warp.get(x, y),
            basin: ((geology.cover - BASIN_COVER.0) / (BASIN_COVER.1 - BASIN_COVER.0)).clamp(0.0, 1.0),
            granite: 0.0,
            greenstone: 0.0,
            thrust: THRUST_RAISE * geology.folding * smoothstep(geology.across.abs() / THRUST_BEGIN),
            dyke_half_width: dyke_half_width(&geology),
        }
    }

    pub(super) fn upright(&self, map: &GeologyMap, x: f64, y: f64) -> Upright {
        self.upright_of(&map.at(x, y), x, y)
    }

    fn upright_of(&self, g: &Geology, x: f64, y: f64) -> Upright {
        let volcanic = g.magma > 0.0;
        let wander = if g.folding > 0.0 || volcanic { self.wander.get(x, y) } else { 0.0 };
        Upright {
            x,
            y,
            folding: g.folding,
            phase: g.across + BELT_WANDER * wander,
            from_axis: g.across.abs() + BELT_WANDER * wander,
            dyke: if volcanic { to_dyke(g, wander) } else { FAR },
        }
    }

    /// The distortion at height `z` of a column.
    pub(super) fn distortion(&self, u: &Upright, z: f64) -> Distortion {
        let &Upright { x, y, folding, .. } = u;
        let mut lowered = BEND * self.bend.get(x, y, z);
        let mut sheet = 0.5;
        if folding > 0.0 {
            let along = u.phase + FOLD_LEAN * z;
            let folds = FOLDS.iter().map(|(height, length)| height * libm::sin(std::f64::consts::TAU * along / length));
            lowered += folding * folds.sum::<f64>();
            // Each comes up further from the axis than it is below: rock over it moved outwards.
            sheet = (u.from_axis - THRUST_LEAN * z) / THRUST_SPACING;
        }
        // (The pattern crosses zero at a slope of about 3 per wavelength.)
        let fault = self.faults.get(x + FAULT_LEAN.0 * z, y + FAULT_LEAN.1 * z) * FAULT_WAVELENGTH / 3.0;
        Distortion {
            lowered,
            patch: 0.7 * self.patches.get(x, y, z) + 0.3 * self.fine_patches.get(x, y, z),
            band: BANDS * self.bands.get(x + BAND_LEAN.0 * z, y + BAND_LEAN.1 * z) + lowered / 25.0,
            sheet,
            fault,
            dyke: u.dyke,
        }
    }

    /// Which body of rock height `z` of a column lies in, distorted by `d`.
    ///
    /// Each test compares something linear in height and distortion with a constant (but at
    /// faults and dykes). So along a stretch where the distortion is linear and that is
    /// [unbroken](ColumnStrata::unbroken), if both ends are in the same body, all of it is.
    #[inline]
    pub(super) fn body(&self, c: &ColumnStrata, z: i32, d: Distortion) -> Body {
        let g = &c.geology;
        if d.dyke.abs() < c.dyke_half_width {
            return Body::Dyke;
        }
        // The block's middle, moved by as much as contacts wander there.
        let height = z as f64 + 0.5;
        let contact = height + CONTACT_WANDER * d.patch;
        if contact > g.volcanic_base {
            return Body::Volcanic;
        }
        let oceanic = g.oceanic + 0.2 * d.patch > 0.5;
        if height + 3.0 * CONTACT_WANDER * d.patch < DEEP_CRUST {
            return if oceanic { Body::DeepOceanCrust } else { Body::Granite };
        }
        if contact - c.dropped(d) < g.granite_roof && !oceanic {
            return Body::Granite;
        }
        let depth = g.surface - height + d.lowered + c.raised(d);
        if depth < c.sediments_reach {
            Body::Sediments
        } else if !oceanic {
            Body::Basement
        } else if depth < c.sediments_reach.max(0.0) + OCEAN_BASALT {
            Body::OceanFloor
        } else {
            Body::DeepOceanCrust
        }
    }

    /// The stone at height `z` of a column in a body of rock.
    #[inline]
    pub(super) fn stone(&self, body: Body, c: &ColumnStrata, z: i32, d: Distortion) -> Stone {
        let g = &c.geology;
        match body {
            Body::Dyke if g.mafic > 0.5 => Stone::Gabbro,
            Body::Dyke | Body::OceanFloor => Stone::Basalt,
            Body::DeepOceanCrust => Stone::Gabbro,
            Body::Granite => Stone::Granite,
            Body::Volcanic | Body::Sediments => self.layered(body, Layered::at(body, c, z, d)),
            Body::Basement => {
                let u = unit(self.choices.hash2(floor(d.band), 0));
                let melted = MELTED * smoothstep((grade(c, z, d) - MELTING.0) / (MELTING.1 - MELTING.0));
                let shares = [c.granite + melted, SCHIST_BANDS];
                if u < shares[0] {
                    Stone::Granite
                } else if u < shares[0] + shares[1] {
                    Stone::Schist
                } else if u > 1.0 - c.greenstone {
                    Stone::Greenstone
                } else {
                    Stone::Gneiss
                }
            }
        }
    }

    /// The stone of a layered body.
    #[inline]
    pub(super) fn layered(&self, body: Body, at: Layered) -> Stone {
        let pile = if body == Body::Volcanic { &self.eruptions } else { &self.sediments };
        pile.get(at.depth).stone(at.conditions).metamorphosed(at.grade)
    }

    /// Whether a body that isn't layered is one stone wherever its distortion is between those of
    /// two places in it (if it is the same stone at both).
    #[inline]
    pub(super) fn is_uniform(body: Body, (a, b): (Distortion, Distortion)) -> bool {
        body != Body::Basement || floor(a.band) == floor(b.band)
    }

    /// What the ground is like at height `z` of a column distorted by `d`: rock, or loose sediment.
    #[inline]
    pub(super) fn ground(&self, c: &ColumnStrata, z: i32, d: Distortion, loose: bool) -> Ground {
        if loose {
            Ground::Loose(self.settled(z, d, energy(z, d)))
        } else {
            Ground::Rock(self.stone(self.body(c, z, d), c, z, d))
        }
    }

    /// The loose sediment at height `z`, distorted by `d`, laid down by water of `energy`:
    /// lenses of gravel and sand where currents ran, mud where the water was still.
    #[inline]
    fn settled(&self, z: i32, d: Distortion, energy: f64) -> Loose {
        let bed = floor((z as f64 + 0.5 * d.lowered) * (1.0 / LOOSE_BED));
        settled(energy + BED_ENERGY * (unit(self.choices.hash2(bed, 1)) - 0.5))
    }

    /// The rock at a place on the ground (for erosion): exactly, not from a chunk's lattice.
    pub fn exposed(&self, map: &GeologyMap, (x, y, z): (f64, f64, f64)) -> Stone {
        let c = self.column(map, x, y);
        let d = self.distortion(&self.upright(map, x, y), z);
        let z = floor(z) as i32;
        self.stone(self.body(&c, z, d), &c, z, d)
    }

    /// The bedding of the ground at a place, if its rock is bedded there.
    pub fn bedding(&self, map: &GeologyMap, (x, y, z): (f64, f64, f64)) -> Option<Bedding> {
        let g = map.at(x, y);
        let c = self.column_of_layers(g, x, y);
        let d = self.distortion(&self.upright_of(&g, x, y), z);
        let above_base = z + CONTACT_WANDER * d.patch - g.volcanic_base;
        let patches = FACIES_PATCHES * d.patch;
        let (layer, depth, inside, conditions) = if above_base > 0.0 {
            let depth = g.volcanic_top - z + FLOW_ROUGHNESS * d.patch;
            (self.eruptions.get(depth), depth, above_base, g.mafic + patches)
        } else {
            let depth = g.surface - z + d.lowered + c.raised(d);
            let above_granite = z + CONTACT_WANDER * d.patch - c.dropped(d) - g.granite_roof;
            // Beds end at faults, too.
            let across = d.sheet - floor(d.sheet) as f64;
            let from_thrust = if c.thrust > 0.0 { across.min(1.0 - across) * THRUST_SPACING } else { f64::MAX };
            let inside =
                (-above_base).min(above_granite).min(c.sediments_reach - depth).min(from_thrust).min(d.fault.abs());
            if inside <= 0.0 {
                return None;
            }
            let bed = depth + c.warp;
            (self.sediments.get(bed), bed, inside, c.basin + patches)
        };
        let thickness = (layer.bottom - layer.top) as f64;
        Some(Bedding {
            share: ((layer.bottom as f64 - depth) / thickness).clamp(0.0, 1.0),
            thickness,
            holds_cliff: layer.holds_cliff(conditions),
            inside,
        })
    }

    /// How far a place is into a dyke or a volcano's neck: 1 in its middle, 0 at its side, and
    /// less beyond (`None` where there are none near).
    pub fn in_dyke(&self, map: &GeologyMap, (x, y): (f64, f64)) -> Option<f64> {
        let g = map.at(x, y);
        let half_width = dyke_half_width(&g);
        (half_width > 0.5).then(|| 1.0 - to_dyke(&g, self.wander.get(x, y)).abs() / half_width)
    }
}

/// Farther from a dyke than counts, in blocks.
const FAR: f64 = 1e6;

fn dyke_half_width(g: &Geology) -> f64 {
    DYKE_HALF_WIDTH * smoothstep(g.magma / DYKE_WHOLE)
}

/// Distance from the middle of a volcano's nearest dyke, in blocks, positive on one side: true
/// near the dyke, and smooth everywhere (they run out from the summit, in evenly spaced
/// directions that `wander` bends). At the volcano's middle all is its neck: 0.
fn to_dyke(g: &Geology, wander: f64) -> f64 {
    let (dx, dy) = (g.from_summit_x, g.from_summit_y);
    let r = libm::sqrt(dx * dx + dy * dy);
    let neck = smoothstep((r - 0.7 * NECK_RADIUS) / NECK_RADIUS);
    neck * r / DYKES * libm::sin(DYKES * libm::atan2(dy, dx) + DYKE_WANDER * wander)
}

/// The energy of the water that laid down loose sediment at height `z`, its beds' differences
/// aside.
#[inline]
fn energy(z: i32, d: Distortion) -> f64 {
    let loss = (ENERGY_LOSS * (LOWSTAND - (z as f64 + 0.5)).max(0.0)).min(ENERGY_MOST_LOSS);
    RIVER_ENERGY - loss + PATCH_ENERGY * d.patch
}

/// What water of an energy leaves behind.
#[inline]
fn settled(energy: f64) -> Loose {
    if energy > GRAVEL_ENERGY {
        Loose::Gravel
    } else if energy > SAND_ENERGY {
        Loose::Sand
    } else {
        Loose::Mud
    }
}

/// The one sediment between two places (`length` blocks apart up a column, the distortion linear
/// between them), if it is certain whatever the beds.
#[inline]
pub(super) fn settled_between(a: (i32, Distortion), b: (i32, Distortion), length: i32) -> Option<Loose> {
    let (a, b) = (energy(a.0, a.1), energy(b.0, b.1));
    // Where the loss starts and stops, energy bends away from a straight line by this at most.
    let margin = 0.5 * BED_ENERGY + ENERGY_LOSS * length as f64 / 4.0;
    let (least, most) = (settled(a.min(b) - margin), settled(a.max(b) + margin));
    (least == most).then_some(least)
}

/// A number from 0 to 1 from a hash.
#[inline]
fn unit(hash: u64) -> f64 {
    (hash >> 32) as f64 * (1.0 / (1u64 << 32) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    fn strata() -> Strata {
        Strata::new(GenParams { seed: 1, shape: WorldShape::new(512, 256).unwrap() })
    }

    /// Bare sediments: nothing volcanic or granite near.
    const SEDIMENTS: Geology = Geology {
        cover: 5000.0,
        volcanic_base: 1e4,
        granite_roof: -1e4,
        surface: 0.0,
        folding: 0.0,
        across: 0.0,
        volcanic_top: 0.0,
        mafic: 0.0,
        oceanic: 0.0,
        magma: 0.0,
        from_summit_x: 0.0,
        from_summit_y: 0.0,
    };

    fn column(geology: Geology, warp: f64) -> ColumnStrata {
        let sediments_reach = geology.sediments_reach();
        ColumnStrata {
            geology,
            sediments_reach,
            warp,
            basin: 0.0,
            granite: 0.0,
            greenstone: 0.0,
            thrust: 0.0,
            dyke_half_width: 0.0,
        }
    }

    fn stone(strata: &Strata, c: &ColumnStrata, z: i32) -> Stone {
        let d = Distortion::default();
        strata.stone(strata.body(c, z, d), c, z, d)
    }

    #[test]
    fn formations_vary_from_place_to_place() {
        let strata = strata();
        for expected in [Stone::Limestone, Stone::Sandstone, Stone::Shale] {
            let found = (0..40).any(|k| stone(&strata, &column(SEDIMENTS, k as f64 * 10.0 - 200.0), -5) == expected);
            assert!(found, "no {expected:?}");
        }
    }

    #[test]
    fn burial_changes_folded_sediments() {
        let strata = strata();
        let stones = |surface: f64| -> Vec<Stone> {
            let c = column(Geology { surface, folding: 1.0, ..SEDIMENTS }, 0.0);
            (0..300).map(|z| stone(&strata, &c, z)).collect()
        };
        let (shallow, deep) = (stones(350.0), stones(1200.0));
        assert!(shallow.contains(&Stone::Limestone) && !shallow.contains(&Stone::Marble));
        assert!(deep.contains(&Stone::Marble) && deep.contains(&Stone::Schist) && !deep.contains(&Stone::Shale));
    }

    #[test]
    fn thrusts_put_older_rock_on_younger() {
        // Just above a thrust (outwards is the next sheet), rock comes from deeper than below it.
        let c = ColumnStrata { thrust: THRUST_RAISE, ..column(SEDIMENTS, 0.0) };
        let at = |sheet| c.raised(Distortion { sheet, ..Distortion::default() });
        let (above, below) = (at(2.99), at(3.01));
        assert!(above > below + 0.9 * THRUST_RAISE, "{above} {below}");
    }
}
