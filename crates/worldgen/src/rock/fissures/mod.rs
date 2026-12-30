//! What opened along faults: fissures, and the ore hot water left.
//!
//! Faults (and the joints that branch off them, `Distortion::joint`) are weak: rock moved along
//! them, and water widened the gap. **Passages** follow them, in a net of irregular
//! meshes (`network`): they branch, some end, and where one reaches the ground there can be an
//! entrance. They wander a little to either side of the fault, squeeze where the rock is
//! tight, and widen into chambers here and there, most in soft rock. Where a joint crosses the
//! fault, **shafts** join them. Their walls are rough (`walls`). **Side passages** (`sides`) leave the fault along level weaknesses.
//!
//! In places the roof came down, and **rubble** chokes a passage: one squeezes through between the
//! boulders, or digs. In old crystalline rock, hollows by the fault are lined with **crystals**.
//!
//! **Ore** (`ore`) lies in pockets around all these caves, and deep down in lodes along the fault.
//!
//! Volcanic rock is younger than the faults, and has none of it.

mod network;
mod ore;
mod sides;
mod walls;

use self::network::{Meshes, Network};
use self::ore::{LODE, Ores, POCKET_REACH, Site};
use self::sides::Sides;
use self::walls::Walls;
use super::lattice::LATTICE;
use super::strata::{Body, Distortion, unit};
use super::{ColumnStrata, GeologyMap, Strata};
use crate::GenParams;
use crate::math::{lerp, smoothstep};
use crate::noise::{Noise2, Noise3};
use crate::rng::Stream;
use lambda_world::WorldShape;

pub(crate) use self::ore::MINERALS;

/// Half the width of a passage at its floor, in blocks: usually, and how much more in chambers, which
/// are where the pattern of patches in the rock (about −1 to 1) exceeds a value.
const HALF_WIDTH: f64 = 1.7;
const CHAMBER_WIDTH: f64 = 8.0;
const CHAMBERS: f64 = 0.1;
/// How much less where it squeezes, below another value of the pattern, and the least there is: any
/// narrower, and blocks would close it wherever it runs slantwise.
const SQUEEZE_WIDTH: f64 = 5.0;
const SQUEEZES: f64 = -0.1;
const TIGHTEST: f64 = 1.1;
/// The widest it gets, in soft rock too.
const WIDEST: f64 = 8.0;
/// Height of a passage from floor to top, from place to place (over this distance), and how much more per
/// block of its half-width, in blocks.
const HEIGHT: (f64, f64) = (3.0, 10.0);
const HEIGHT_WAVELENGTH: f64 = 80.0;
const HEIGHT_PER_WIDTH: f64 = 3.0;
/// How much narrower joints open than faults. They get narrower away from the fault, to nothing at a
/// distance that varies from joint to joint: between these, in blocks, over this distance.
const JOINT_WIDTH: f64 = 0.8;
const JOINT_REACH: (f64, f64) = (40.0, 330.0);
const JOINT_WAVELENGTH: f64 = 170.0;
/// Narrower than this (half, in blocks), they are closed.
const NARROWEST: f64 = 0.8;
/// How much wider soft rock opens: beds of it wear back and leave the hard ones as ledges.
const SOFT_WIDTH: f64 = 1.35;
/// Shafts: half their width, in blocks, and the pattern of where they are open: its
/// wavelength up and down, and the value above which they are.
const SHAFT: f64 = 2.2;
const SHAFT_WAVELENGTH: f64 = 90.0;
const SHAFTS: f64 = 0.1;
/// Rock left over passages, but at entrances, in blocks; and the pattern of where those are: its
/// wavelength (blocks) and the value above which a passage may open to the sky.
const ROOF: i32 = 5;
const ENTRANCE_WAVELENGTH: f64 = 260.0;
const ENTRANCES: f64 = 0.3;

/// Rubble: the size of the pattern of where it lies (blocks), the value above which it does, and how
/// much further up it lies thickest. Boulders' size, and the value of their pattern above
/// which there is one where rubble is thickest. (The gaps left there join up.)
const RUBBLE_WAVELENGTH: f64 = 44.0;
const RUBBLE: f64 = 0.3;
const RUBBLE_ONSET: f64 = 0.12;
const BOULDER: f64 = 5.5;
const BOULDERS: f64 = -0.08;
/// Hollows lined with crystals: the size of their pattern (blocks), the value above which they
/// are open, how thick the lining is (in the pattern's value), how much less there are per block from
/// the fault, and the share of the lining that is coloured crystal, the rest being quartz.
const HOLLOW_WAVELENGTH: f64 = 21.0;
const HOLLOWS: f64 = 0.5;
const LINING: f64 = 0.13;
const HOLLOWS_FADE: f64 = 0.05;
const CRYSTALS: f64 = 0.4;

/// Volcanoes' heat reached this far under their rock, in blocks.
const VOLCANIC_HEAT: f64 = 160.0;
/// Farthest from the fault or a joint that its own passages, and what lines them, reach, in blocks.
const REACH: f64 = WIDEST + walls::MOST + POCKET_REACH;
const _: () = assert!(LODE <= REACH);
const _: () = assert!((1.0 - HOLLOWS) / HOLLOWS_FADE <= REACH, "hollows reach further than is searched");

/// What is at a place instead of the rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fill {
    /// Open: a passage.
    Open,
    Quartz,
    /// Coloured crystals.
    Crystal,
    /// Ore of one of [`MINERALS`], or what is left of it near the ground.
    Ore {
        mineral: usize,
        weathered: bool,
    },
}

/// What decides where passages can be in a column, besides the rock.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Surface {
    /// The ground's top, and the top of the rock under soil and sediment.
    pub ground: i32,
    pub rock: i32,
    /// Whether the ground is dry and has no loose sediment, so that rock and passages can reach it.
    pub bare: bool,
    /// Heights (from, up to below) to keep closed, as water lies beside or above them.
    pub sealed: (i32, i32),
}

/// A column that a fault or joint passes near.
pub(crate) struct Fissured {
    x: i32,
    y: i32,
    surface: Surface,
    /// Whether passages open to the sky here.
    entrance: bool,
    /// How far from a fault joints are open here, in blocks.
    joint_reach: f64,
    /// The same for side passages.
    side_reach: f64,
    /// Height of passages here, but for what their width adds, in blocks.
    height: f64,
}

pub(super) struct Fissures {
    shape: WorldShape,
    network: Network,
    heights: Noise2,
    joint_reach: Noise2,
    shafts: Noise3,
    entrances: Noise2,
    rubble: Noise3,
    boulders: Noise3,
    hollows: Noise3,
    crystals: Stream,
    walls: Walls,
    sides: Sides,
    ores: Ores,
}

impl Fissures {
    pub fn new(params: GenParams, stream: Stream) -> Self {
        let noise2 = |name: &str, wavelength| Noise2::new(stream.child(name), params.shape, wavelength);
        let noise3 = |name: &str, wavelength, height| Noise3::new(stream.child(name), params.shape, wavelength, height);
        Fissures {
            shape: params.shape,
            network: Network::new(stream.child("network"), params.shape),
            heights: noise2("heights", HEIGHT_WAVELENGTH),
            joint_reach: noise2("joint reach", JOINT_WAVELENGTH),
            shafts: noise3("shafts", ENTRANCE_WAVELENGTH, SHAFT_WAVELENGTH),
            entrances: noise2("entrances", ENTRANCE_WAVELENGTH),
            rubble: noise3("rubble", RUBBLE_WAVELENGTH, RUBBLE_WAVELENGTH),
            boulders: noise3("boulders", BOULDER, BOULDER),
            hollows: noise3("hollows", HOLLOW_WAVELENGTH, HOLLOW_WAVELENGTH),
            crystals: stream.child("crystals"),
            walls: Walls::new(params, stream.child("walls")),
            sides: Sides::new(params, stream.child("sides")),
            ores: Ores::new(params, stream.child("ores")),
        }
    }

    /// The network in the box of the lattice whose lowest corner this is.
    pub(in crate::rock) fn meshes(&self, corner: [i32; 3]) -> Meshes<'_> {
        let half = 0.5 * LATTICE as f64;
        let tallest = HEIGHT.1 + HEIGHT_PER_WIDTH * WIDEST / SOFT_WIDTH;
        self.network.near(corner.map(|v| v as f64 + half), half, 0.5 * tallest)
    }

    fn column(&self, x: i32, y: i32, surface: Surface) -> Fissured {
        let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
        let reach = smoothstep(0.5 + 0.8 * self.joint_reach.get(fx, fy));
        Fissured {
            x: self.shape.wrap_block_x(x),
            y,
            surface,
            entrance: surface.bare && self.entrances.get(fx, fy) > ENTRANCES,
            joint_reach: lerp(JOINT_REACH.0, JOINT_REACH.1, reach),
            side_reach: self.sides.reach(fx, fy),
            height: lerp(HEIGHT.0, HEIGHT.1, smoothstep(0.5 + 0.9 * self.heights.get(fx, fy))),
        }
    }

    /// Whether a passage may be at height `z`.
    fn may_open(&self, f: &Fissured, z: i32) -> bool {
        let s = &f.surface;
        let top = if f.entrance { s.ground } else { s.rock - ROOF };
        z < top && !(s.sealed.0..s.sealed.1).contains(&z)
    }

    /// How wide the fault stands open at a place (half of it, in blocks), and how far the place is from
    /// open, along the fault, a joint or a shaft (0 or less: it is open).
    fn passage(
        &self,
        f: &Fissured,
        [x, y, height]: [f64; 3],
        d: Distortion,
        is_soft: impl FnOnce() -> bool,
        meshes: &Meshes<'_>,
    ) -> (f64, f64) {
        let chamber = CHAMBER_WIDTH * (d.patch - CHAMBERS).max(0.0);
        let squeeze = SQUEEZE_WIDTH * (SQUEEZES - d.patch).max(0.0);
        let half_width = (HALF_WIDTH + chamber - squeeze).clamp(TIGHTEST, WIDEST / SOFT_WIDTH);
        let widest = half_width * SOFT_WIDTH;
        let (fault, joint) = (d.opening.abs(), d.joint.abs());
        let reach = walls::MOST + POCKET_REACH;
        // (Most places near a fault are out of reach even of its widest.)
        if fault >= (widest + reach).max(LODE) && joint >= (JOINT_WIDTH * widest).max(SHAFT) + reach {
            return (0.0, f64::INFINITY);
        }
        let tall = f.height + HEIGHT_PER_WIDTH * half_width;
        let mut open = 0.0f64;
        meshes.each([x, y, height], 0.5 * tall, |above| {
            // Narrowing to its top.
            let up = (above / tall + 0.5).clamp(0.0, 1.0);
            open = open.max(half_width * libm::sqrt(1.0 - up));
        });
        let mut gap = f64::INFINITY;
        if open > 0.0 {
            if is_soft() {
                open *= SOFT_WIDTH;
            }
            gap = fault - open;
            let joint_open = JOINT_WIDTH * open * (1.0 - d.fault.abs() / f.joint_reach);
            if joint_open >= NARROWEST {
                gap = gap.min(joint - joint_open);
            }
        }
        if fault.max(joint) < SHAFT + reach && self.shafts.get(x, y, height) > SHAFTS {
            gap = gap.min(fault.max(joint) - SHAFT);
        }
        (open, self.walls.roughen([x, y, height], gap))
    }

    /// Whether a boulder lies at a place in a passage.
    fn is_choked(&self, [x, y, z]: [f64; 3]) -> bool {
        let thick = (self.rubble.get(x, y, z) - RUBBLE) / RUBBLE_ONSET;
        thick > 0.0 && self.boulders.get(x, y, z) > lerp(1.0, BOULDERS, thick.min(1.0))
    }

    /// A hollow in crystalline rock, `from_fault` blocks from the middle of what opened along the fault.
    fn hollow(&self, [x, y, z]: [f64; 3], (bx, by, bz): (i32, i32, i32), from_fault: f64) -> Option<Fill> {
        if from_fault * HOLLOWS_FADE > 1.0 - HOLLOWS {
            return None;
        }
        let inside = self.hollows.get(x, y, z) - HOLLOWS_FADE * from_fault - HOLLOWS;
        if inside > 0.0 {
            return Some(Fill::Open);
        }
        let is_crystal = || unit(self.crystals.hash3(bx as i64, by as i64, bz as i64)) < CRYSTALS;
        (inside > -LINING).then(|| if is_crystal() { Fill::Crystal } else { Fill::Quartz })
    }
}

/// Whether what a fault or a joint opened itself, or a lode, may be this near it.
#[inline]
fn is_by_fault(opening: f64, joint: f64, fault: f64) -> bool {
    opening <= REACH || joint <= JOINT_WIDTH * WIDEST + walls::MOST + POCKET_REACH && fault <= JOINT_REACH.1
}

/// Whether a fault or a joint is near enough for anything of it to be there.
#[inline]
pub(super) fn is_near(d: Distortion) -> bool {
    d.fault.abs() <= sides::REACH.1 || is_by_fault(d.opening.abs(), d.joint.abs(), d.fault.abs())
}

/// What may be near a fault or a joint in a box.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Near {
    Nothing,
    /// Only side passages.
    Sides,
    /// Everything: the network of [`Fissures::meshes`] is needed.
    Fault,
}

impl Near {
    /// Between lattice points' distortions, given for a cell's corners.
    pub fn between(corners: impl Iterator<Item = Distortion> + Clone) -> Near {
        // (Interpolated, a value is never beyond its corners'.)
        let least = |v: fn(&Distortion) -> f64| {
            let (lo, hi) = corners.clone().map(|d| v(&d)).fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
            if lo <= 0.0 && hi >= 0.0 { 0.0 } else { lo.abs().min(hi.abs()) }
        };
        let fault = least(|d| d.fault);
        if is_by_fault(least(|d| d.opening), least(|d| d.joint), fault) {
            Near::Fault
        } else if fault <= sides::REACH.1 {
            Near::Sides
        } else {
            Near::Nothing
        }
    }
}

impl Strata {
    /// What fissures there are along the faults near a column.
    pub fn fissured(&self, x: i32, y: i32, surface: Surface) -> Fissured {
        self.fissures.column(x, y, surface)
    }

    /// What a fault left at a block, if one passes near: then `column` gives its column.
    pub fn fissure_at(
        &self,
        map: &GeologyMap,
        (x, y, z): (i32, i32, i32),
        column: impl FnOnce() -> Fissured,
    ) -> Option<Fill> {
        let d = self.interpolated(map, (x, y, z));
        if !is_near(d) {
            return None;
        }
        let meshes = self.fissures.meshes([x, y, z].map(|v| v.div_euclid(LATTICE) * LATTICE));
        self.fissure(&column(), &self.column(map, x as f64 + 0.5, y as f64 + 0.5), z, d, (Some(&meshes), true))
    }

    /// Whether side passages may be near the stretch of a column between two heights, along which the
    /// distortion is linear.
    pub(super) fn may_have_sides(
        &self,
        f: &Fissured,
        c: &ColumnStrata,
        stretch: ((i32, Distortion), (i32, Distortion)),
    ) -> bool {
        self.fissures.sides.may_be_near(self, c, f.side_reach, stretch)
    }

    /// What a fault left at height `z` of a column near one, whose rock is like `c`, distorted by `d`.
    /// `meshes` is the network around, needed only [near](Near::Fault) the fault itself or a joint, and
    /// `sides` whether [side passages may be near](Self::may_have_sides).
    pub(super) fn fissure(
        &self,
        f: &Fissured,
        c: &ColumnStrata,
        z: i32,
        d: Distortion,
        (meshes, sides): (Option<&Meshes<'_>>, bool),
    ) -> Option<Fill> {
        let meshes = meshes.filter(|_| is_by_fault(d.opening.abs(), d.joint.abs(), d.fault.abs()));
        if meshes.is_none() && !sides || z >= f.surface.ground {
            return None;
        }
        let body = self.body(c, z, d);
        if body == Body::Volcanic {
            return None;
        }
        let s = &self.fissures;
        let at = [f.x as f64 + 0.5, f.y as f64 + 0.5, z as f64 + 0.5];
        let stone = || self.stone(body, c, z, d);
        // How wide the fault stands open, and how far this is from any cave.
        let (mut open, mut gap) = (0.0, f64::INFINITY);
        if s.may_open(f, z) {
            if let Some(meshes) = meshes {
                (open, gap) = s.passage(f, at, d, || !stone().is_hard(), meshes);
                if gap <= 0.0 {
                    return (!s.is_choked(at)).then_some(Fill::Open);
                }
            }
            if matches!(body, Body::Granite | Body::Basement)
                && let Some(hollow) = s.hollow(at, (f.x, f.y, z), d.opening.abs())
            {
                return Some(hollow);
            }
            if sides {
                gap = gap.min(s.sides.gap(self, (body, c, f.side_reach), (at[0], at[1], z), d, &s.walls));
            }
            if gap <= 0.0 {
                return Some(Fill::Open);
            }
        }
        // (Veins stand out of the soil, but loose sediment covers them.)
        if z >= f.surface.rock && !f.surface.bare {
            return None;
        }
        let into_wall = d.opening.abs() - open;
        if into_wall >= LODE && gap > POCKET_REACH {
            return None;
        }
        let g = &c.geology;
        let heated = g.volcanic_top > g.volcanic_base && g.volcanic_base - at[2] < VOLCANIC_HEAT;
        let site = Site { x: f.x, y: f.y, z, depth: f.surface.ground - z, body, heated };
        let lode = s.ores.lode(site, into_wall);
        lode.or_else(|| if gap <= POCKET_REACH { s.ores.pocket(site, stone) } else { None })
    }
}
