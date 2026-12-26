//! What opened along faults: fissures, and the veins hot water filled with ore.
//!
//! Faults (and the joints that branch off them, `Distortion::joint`) are weak: rock moved along
//! them, and water widened the gap. **Passages** follow them, tall and narrow, in a net of irregular
//! meshes (`network`): they branch, some end, and where one reaches the ground there can be an
//! entrance. They wander a little to either side of the fault, and widen into chambers here and there,
//! most in soft rock. Where a joint crosses the fault, **shafts** join them.
//!
//! **Veins** line the same faults, so they show in passages' walls and where a fault meets the
//! ground. In patches they hold ore. Near the ground, air and rain turned the ore to a rusty cap,
//! or gossan (copper ore to green malachite), which stands out of the soil.
//!
//! Volcanic rock is younger than the faults, and has neither.

use super::lattice::LATTICE;
use super::network::{Meshes, Network};
use super::strata::{Body, Distortion};
use super::{ColumnStrata, GeologyMap, Strata};
use crate::GenParams;
use crate::math::{lerp, smoothstep};
use crate::noise::{Noise2, Noise3};
use crate::rng::Stream;
use lambda_world::WorldShape;

/// Half the width of a passage at its floor, in blocks: usually, and how much more in chambers, which
/// are where the pattern of patches in the rock (about −1 to 1) exceeds a value.
const HALF_WIDTH: f64 = 1.7;
const CHAMBER_WIDTH: f64 = 8.0;
const CHAMBERS: f64 = 0.1;
/// The widest it gets, in soft rock too.
const WIDEST: f64 = 8.0;
/// Height of a passage from floor to top, and how much more per block of its half-width, in blocks.
const HEIGHT: f64 = 7.0;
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

/// Thickness of a vein on either side of its fault, in blocks.
const VEIN: f64 = 1.1;
/// How much lower than for ore the pattern is where a vein is of bare quartz around it.
const QUARTZ_RIM: f64 = 0.12;
/// Ore this near the ground is weathered, in blocks.
const WEATHERED: i32 = 14;
/// Volcanoes' heat reached this far under their rock, in blocks.
const VOLCANIC_HEAT: f64 = 160.0;
/// Farthest from a fault or joint that anything here reaches, in blocks.
const REACH: f64 = WIDEST + VEIN;

/// Where a kind of ore forms.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Setting {
    Anywhere,
    /// In sediments: brines from basins left it.
    Sediments,
    /// In the old basement and folded rock.
    Basement,
    /// Under volcanoes.
    Volcanic,
}

/// A kind of ore veins hold.
pub(crate) struct Vein {
    /// The ore's block, and what is left of it near the ground.
    pub ore: &'static str,
    pub weathered: &'static str,
    setting: Setting,
    /// Its patches along a fault: their size (blocks), and the value of their pattern (about −1
    /// to 1) above which there is ore.
    size: f64,
    above: f64,
    /// Share of a patch that is ore, the rest being quartz.
    grade: f64,
}

/// A row of [`VEINS`]: the fields of [`Vein`], in order.
const fn vein(ore: &'static str, weathered: &'static str, setting: Setting, size: f64, above: f64, grade: f64) -> Vein {
    Vein { ore, weathered, setting, size, above, grade }
}

/// What veins hold. (Provisional until milestone 8 decides what progression needs.) Where patches
/// of several overlap, the first wins.
pub(crate) const VEINS: [Vein; 6] = [
    vein("gold_quartz", "gold_quartz", Setting::Basement, 26.0, 0.42, 0.2),
    vein("cinnabar", "cinnabar", Setting::Volcanic, 26.0, 0.36, 0.4),
    vein("copper_ore", "malachite", Setting::Anywhere, 34.0, 0.52, 0.5),
    vein("galena", "gossan", Setting::Sediments, 30.0, 0.5, 0.45),
    vein("sphalerite", "gossan", Setting::Sediments, 30.0, 0.5, 0.45),
    vein("hematite", "gossan", Setting::Anywhere, 38.0, 0.46, 0.65),
];

/// What is at a place instead of the rock.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fill {
    /// Open: a passage.
    Open,
    Quartz,
    /// Ore of one of [`VEINS`].
    Ore(usize),
    /// What is left of it near the ground.
    Weathered(usize),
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
}

pub(super) struct Fissures {
    shape: WorldShape,
    network: Network,
    joint_reach: Noise2,
    shafts: Noise3,
    entrances: Noise2,
    ore: [Noise3; VEINS.len()],
    choices: Stream,
}

impl Fissures {
    /// The network in the box of the lattice whose lowest corner this is.
    pub fn meshes(&self, corner: [i32; 3]) -> Meshes<'_> {
        let half = 0.5 * LATTICE as f64;
        let tallest = HEIGHT + HEIGHT_PER_WIDTH * WIDEST / SOFT_WIDTH;
        self.network.near(corner.map(|v| v as f64 + half), half, 0.5 * tallest)
    }

    pub fn new(params: GenParams, stream: Stream) -> Self {
        Fissures {
            shape: params.shape,
            network: Network::new(stream.child("network"), params.shape),
            joint_reach: Noise2::new(stream.child("joint reach"), params.shape, JOINT_WAVELENGTH),
            shafts: Noise3::new(stream.child("shafts"), params.shape, ENTRANCE_WAVELENGTH, SHAFT_WAVELENGTH),
            entrances: Noise2::new(stream.child("entrances"), params.shape, ENTRANCE_WAVELENGTH),
            ore: std::array::from_fn(|k| {
                Noise3::new(stream.child(VEINS[k].ore), params.shape, VEINS[k].size, VEINS[k].size)
            }),
            choices: stream.child("choices"),
        }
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
        }
    }

    /// Whether a passage may be at height `z`.
    fn may_open(&self, f: &Fissured, z: i32) -> bool {
        let s = &f.surface;
        let top = if f.entrance { s.ground } else { s.rock - ROOF };
        z < top && !(s.sealed.0..s.sealed.1).contains(&z)
    }
}

/// Whether a fault or a joint is near enough for anything of it to be there.
#[inline]
pub(super) fn is_near(d: Distortion) -> bool {
    d.opening.abs() <= REACH || d.joint.abs() <= REACH * JOINT_WIDTH && d.fault.abs() <= JOINT_REACH.1
}

/// Whether any place between two lattice points' distortions, given for a cell's corners, may be
/// [near](is_near) a fault or a joint.
pub(super) fn may_be_near(corners: impl Iterator<Item = Distortion> + Clone) -> bool {
    // (Interpolated, a value is never beyond its corners'.)
    let least = |v: fn(&Distortion) -> f64| {
        let (lo, hi) = corners.clone().map(|d| v(&d)).fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
        if lo <= 0.0 && hi >= 0.0 { 0.0 } else { lo.abs().min(hi.abs()) }
    };
    let (opening, joint) = (least(|d| d.opening), least(|d| d.joint));
    opening <= REACH || joint <= REACH * JOINT_WIDTH && least(|d| d.fault) <= JOINT_REACH.1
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
        self.fissure(&column(), &self.column(map, x as f64 + 0.5, y as f64 + 0.5), z, d, &meshes)
    }

    /// What a fault left at height `z` of a column near one, whose rock is like `c`, distorted by `d`.
    /// `meshes` is the network around.
    pub(super) fn fissure(
        &self,
        f: &Fissured,
        c: &ColumnStrata,
        z: i32,
        d: Distortion,
        meshes: &Meshes<'_>,
    ) -> Option<Fill> {
        if !is_near(d) || z >= f.surface.ground {
            return None;
        }
        let body = self.body(c, z, d);
        if body == Body::Volcanic {
            return None;
        }
        let height = z as f64 + 0.5;
        let s = &self.fissures;
        let (x, y) = (f.x as f64 + 0.5, f.y as f64 + 0.5);
        // How wide the fault stands open at this height, on either side of its middle.
        let half_width = (HALF_WIDTH + CHAMBER_WIDTH * (d.patch - CHAMBERS).max(0.0)).min(WIDEST / SOFT_WIDTH);
        // (Most places near a fault are out of reach even of its widest.)
        let widest = half_width * SOFT_WIDTH;
        let (fault, joint) = (d.opening.abs(), d.joint.abs());
        if fault >= widest + VEIN && joint >= (JOINT_WIDTH * widest).max(SHAFT) {
            return None;
        }
        let tall = HEIGHT + HEIGHT_PER_WIDTH * half_width;
        let mut open = 0.0f64;
        let may_open = s.may_open(f, z);
        if may_open {
            meshes.each([x, y, height], 0.5 * tall, |above| {
                // Narrowing to its top.
                let up = (above / tall + 0.5).clamp(0.0, 1.0);
                open = open.max(half_width * libm::sqrt(1.0 - up));
            });
            if open > 0.0 && !self.stone(body, c, z, d).is_hard() {
                open *= SOFT_WIDTH;
            }
        }
        let joint_open = JOINT_WIDTH * open * (1.0 - d.fault.abs() / f.joint_reach);
        let in_joint = joint_open >= NARROWEST && joint < joint_open;
        let shaft = may_open && fault < SHAFT && joint < SHAFT && s.shafts.get(x, y, height) > SHAFTS;
        if fault < open || in_joint || shaft {
            return Some(Fill::Open);
        }
        // The vein, on the walls. (It stands out of the soil, but loose sediment covers it.)
        if fault >= open + VEIN || z >= f.surface.rock && !f.surface.bare {
            return None;
        }
        let g = &c.geology;
        let heated = g.volcanic_top > g.volcanic_base && g.volcanic_base - height < VOLCANIC_HEAT;
        let mut rim = false;
        for (k, (vein, patches)) in VEINS.iter().zip(&s.ore).enumerate() {
            let suits = match vein.setting {
                Setting::Anywhere => true,
                Setting::Sediments => body == Body::Sediments,
                Setting::Basement => body == Body::Basement,
                Setting::Volcanic => heated,
            };
            if !suits {
                continue;
            }
            let pattern = patches.get(x, y, height);
            if pattern > vein.above {
                let ore = super::strata::unit(s.choices.hash3(f.x as i64, f.y as i64, z as i64)) < vein.grade;
                return Some(match ore {
                    false => Fill::Quartz,
                    true if z >= f.surface.ground - WEATHERED => Fill::Weathered(k),
                    true => Fill::Ore(k),
                });
            }
            rim |= pattern > vein.above - QUARTZ_RIM;
        }
        rim.then_some(Fill::Quartz)
    }
}
