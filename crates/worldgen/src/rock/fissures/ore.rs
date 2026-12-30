//! The ore hot water left along faults, in two tiers.
//!
//! - **Pockets** of a few blocks, in the rock close around passages: met often, soon mined.
//! - **Lodes**: thick sheets of quartz on either side of the fault, with ore through them. Rare, and
//!   deep. From each a thin vein leads up along the fault to the ground, of quartz with a little ore,
//!   which stands out of the soil as a clue.
//!
//! Near the ground, air and rain turned ore to a rusty cap, or gossan (copper ore to green malachite).

use super::Fill;
use crate::GenParams;
use crate::math::{lerp, smoothstep};
use crate::noise::Noise2;
use crate::rng::{Stream, mix};
use crate::rock::Stone;
use crate::rock::strata::{Body, FAULT_LEAN, unit};
use lambda_world::coords::CHUNK_SIZE;

/// Ore this near the ground is weathered, in blocks.
const WEATHERED: i32 = 14;

/// Lodes begin this far under the ground, and are whole this much further down, in blocks.
const LODE_DEPTH: f64 = 60.0;
const LODE_ONSET: f64 = 25.0;
/// Size of the pattern of where lodes are along faults, in blocks.
const LODE_SIZE: f64 = 130.0;
/// Thickness of a vein on either side of its fault, and of a lode at its richest, in blocks. A lode is
/// at its richest where the pattern is this much above where it begins.
const VEIN: f64 = 1.1;
pub(super) const LODE: f64 = 3.6;
const LODE_RICH: f64 = 0.2;
/// Share of the vein over a lode that is ore, and of what weathered near the ground.
const VEIN_GRADE: f64 = 0.05;
const CAP_GRADE: f64 = 0.35;

/// Pockets lie one at most in each box of this size (blocks), and this near to a passage.
const POCKET_BOX: i32 = 8;
const _: () = assert!(CHUNK_SIZE % POCKET_BOX == 0);
pub(super) const POCKET_REACH: f64 = super::sides::NEAR;
/// Share of the boxes with one near the ground, and this deep under it (blocks) and deeper.
const POCKETS: (f64, f64) = (0.3, 0.6);
const POCKETS_DEEP: f64 = 260.0;
/// Radius of a pocket, in blocks, and the share of its blocks that is ore.
const POCKET_RADIUS: (f64, f64) = (0.9, 2.0);
const POCKET_GRADE: f64 = 0.8;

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

/// A kind of ore.
pub(crate) struct Mineral {
    /// The ore's block, and what is left of it near the ground.
    pub ore: &'static str,
    pub weathered: &'static str,
    setting: Setting,
    /// How many pockets hold it, relative to the others that can be there, and how deep they begin
    /// (blocks).
    pockets: f64,
    from: f64,
    /// The value of the pattern (about −1 to 1) above which there is a lode, and its share of ore.
    lodes: f64,
    grade: f64,
}

/// A row of [`MINERALS`]: the fields of [`Mineral`], in order.
const fn mineral(
    (ore, weathered): (&'static str, &'static str),
    setting: Setting,
    (pockets, from): (f64, f64),
    (lodes, grade): (f64, f64),
) -> Mineral {
    Mineral { ore, weathered, setting, pockets, from, lodes, grade }
}

/// What there is. (Provisional until milestone 7 decides what progression needs.) Where lodes of several
/// overlap, the first wins. The deeper, the more kinds, as on Earth, where what settled from the
/// hottest water lies deepest.
pub(crate) const MINERALS: [Mineral; 6] = [
    mineral(("gold_quartz", "gold_quartz"), Setting::Basement, (0.25, 90.0), (0.5, 0.12)),
    mineral(("cinnabar", "cinnabar"), Setting::Volcanic, (0.7, 0.0), (0.45, 0.2)),
    mineral(("copper_ore", "malachite"), Setting::Anywhere, (1.0, 0.0), (0.52, 0.25)),
    mineral(("galena", "gossan"), Setting::Sediments, (0.6, 40.0), (0.5, 0.25)),
    mineral(("sphalerite", "gossan"), Setting::Sediments, (0.5, 80.0), (0.5, 0.25)),
    mineral(("hematite", "gossan"), Setting::Anywhere, (1.2, 0.0), (0.5, 0.35)),
];

/// A block that may hold ore.
#[derive(Copy, Clone, Debug)]
pub(super) struct Site {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// Blocks up to the ground.
    pub depth: i32,
    pub body: Body,
    /// Whether volcanoes heated it.
    pub heated: bool,
}

pub(super) struct Ores {
    lodes: [Noise2; MINERALS.len()],
    pockets: Stream,
    choices: Stream,
}

impl Ores {
    pub fn new(params: GenParams, stream: Stream) -> Self {
        Ores {
            lodes: std::array::from_fn(|k| Noise2::new(stream.child(MINERALS[k].ore), params.shape, LODE_SIZE)),
            pockets: stream.child("pockets"),
            choices: stream.child("choices"),
        }
    }

    /// What a lode, or the vein over one, has at a site this far (blocks) into the wall of the fault.
    pub fn lode(&self, at: Site, into_wall: f64) -> Option<Fill> {
        if into_wall >= LODE {
            return None;
        }
        // (It dips with the fault, so what shows on the ground is above it.)
        let height = at.z as f64;
        let (x, y) = (at.x as f64 + FAULT_LEAN.0 * height, at.y as f64 + FAULT_LEAN.1 * height);
        let deep = smoothstep((at.depth as f64 - LODE_DEPTH) / LODE_ONSET);
        for (k, (mineral, pattern)) in MINERALS.iter().zip(&self.lodes).enumerate() {
            if !mineral.suits(at) {
                continue;
            }
            let rich = (pattern.get(x, y) - mineral.lodes) / LODE_RICH;
            if rich <= 0.0 || into_wall >= lerp(VEIN, LODE, deep * rich.min(1.0)) {
                continue;
            }
            let weathered = at.depth <= WEATHERED;
            let grade = if weathered { CAP_GRADE } else { lerp(VEIN_GRADE, mineral.grade, deep) };
            let is_ore = unit(self.choices.hash3(at.x as i64, at.y as i64, at.z as i64)) < grade;
            return Some(if is_ore { Fill::Ore { mineral: k, weathered } } else { Fill::Quartz });
        }
        None
    }

    /// The ore a pocket has at a site, if one is there and `stone` can hold it.
    pub fn pocket(&self, at: Site, stone: impl FnOnce() -> Stone) -> Option<Fill> {
        let cell = [at.x, at.y, at.z].map(|v| v.div_euclid(POCKET_BOX) as i64);
        let id = self.pockets.hash3(cell[0], cell[1], cell[2]);
        let depth = at.depth as f64;
        let of = |k: u64| unit(mix(id ^ k));
        if unit(id) >= lerp(POCKETS.0, POCKETS.1, (depth / POCKETS_DEEP).min(1.0)) {
            return None;
        }
        // (Wholly inside its box.)
        let radius = lerp(POCKET_RADIUS.0, POCKET_RADIUS.1, of(1));
        let size = POCKET_BOX as f64;
        let away = |v: i32, axis: u64| {
            let middle = lerp(radius, size - radius, of(axis));
            v.rem_euclid(POCKET_BOX) as f64 + 0.5 - middle
        };
        let (dx, dy, dz) = (away(at.x, 2), away(at.y, 3), away(at.z, 4));
        if dx * dx + dy * dy + dz * dz > radius * radius
            || unit(self.choices.hash3(at.x as i64, at.y as i64, at.z as i64)) >= POCKET_GRADE
        {
            return None;
        }
        let suits = |m: &Mineral| m.suits(at) && depth >= m.from;
        let total: f64 = MINERALS.iter().filter(|m| suits(m)).map(|m| m.pockets).sum();
        let mut pick = of(5) * total;
        let kinds = MINERALS.iter().enumerate().filter(|(_, m)| suits(m));
        let mut chosen = None;
        for (k, m) in kinds {
            chosen = Some(k);
            pick -= m.pockets;
            if pick < 0.0 {
                break;
            }
        }
        let mineral = chosen.filter(|_| stone().holds_ore())?;
        Some(Fill::Ore { mineral, weathered: at.depth <= WEATHERED })
    }
}

impl Mineral {
    fn suits(&self, at: Site) -> bool {
        match self.setting {
            Setting::Anywhere => true,
            Setting::Sediments => at.body == Body::Sediments,
            Setting::Basement => at.body == Body::Basement,
            Setting::Volcanic => at.heated,
        }
    }
}
