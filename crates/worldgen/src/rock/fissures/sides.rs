//! Side passages: caves that leave the fault, where its own passages can only follow it.
//!
//! - **Partings**: water from the fault spread along level weaknesses in the rock and widened them into
//!   low, wide passages. Where beds lie nearly flat, those are the contacts between them; in other
//!   rock, level joints, which open as the rock over it wears away. Here and there they pinch to a
//!   crawl, but only where the floor is level: crawlers can't climb steps.
//!   Their walls lean in or out towards the roof, differently from place to place.
//! - **Mazes** in gypsum, which dissolves along every small crack: tight, and as high as the bed.

use super::network::{Plan, open_at};
use super::walls::{self, Walls};
use crate::GenParams;
use crate::math::{floor, lerp, smoothstep};
use crate::noise::Noise2;
use crate::rng::Stream;
use crate::rock::pile::Layer;
use crate::rock::strata::{Body, Distortion, contact_under, unit};
use crate::rock::{ColumnStrata, Stone, Strata};

/// How far from the fault they reach, from place to place: between these, in blocks, over this distance.
pub(super) const REACH: (f64, f64) = (20.0, 100.0);
const REACH_WAVELENGTH: f64 = 210.0;
/// How near they are looked for, in blocks.
pub(super) const NEAR: f64 = 2.0;
/// Partings: how far apart their passages are, roughly (blocks), and the share of these that is open.
const SPACING: f64 = 38.0;
const OPEN: f64 = 0.8;
/// Half their width by the fault, and how much of it is left at the end, in blocks.
const HALF_WIDTH: f64 = 2.5;
const WIDTH_LEFT: f64 = 0.5;
/// The least there is of half their width anywhere, in blocks: one block, also slantwise.
const TIGHTEST: f64 = 0.8;
/// Half the width they are open to along the fault itself, in blocks: that joins them to one another and to
/// its passages, which pass at other heights in most places.
const SEAM: f64 = 1.2;
/// Their height, usually, how much it varies, and its limits, in blocks; and over what distance.
const HEIGHT: f64 = 2.7;
const HEIGHT_VARIES: f64 = 3.6;
const HEIGHTS: (f64, f64) = (1.0, 4.6);
const HEIGHT_WAVELENGTH: f64 = 34.0;
/// Their height with all the roughness of the roof, at most.
const HIGHEST: f64 = HEIGHTS.1 + walls::MOST;
/// How far their walls lean: the share of the width that is left at the roof or, where they lean the other
/// way, at the floor; and over what distance that changes, in blocks.
const LEAN: f64 = 0.45;
const LEAN_WAVELENGTH: f64 = 55.0;
/// Where the floor steps up or down, there is room to jump, in blocks: within this of the step, as a
/// share of a block's height.
const STEP_ROOM: f64 = 3.2;
const STEP_NEAR: f64 = 0.2;
/// Share of the contacts between beds that opened.
const OPEN_CONTACTS: f64 = 0.35;
/// Level joints: how far apart they are and how much that varies (blocks), the share that opened, and
/// how far they rise and fall with the patches in the rock (blocks).
const JOINT_SPACING: f64 = 26.0;
const JOINT_JITTER: f64 = 12.0;
const OPEN_JOINTS: f64 = 0.4;
const JOINT_ROUGHNESS: f64 = 3.0;
/// Mazes: how far apart the passages are, half their width (blocks), and the share that is open.
const MAZE_SPACING: f64 = 10.0;
const MAZE_HALF_WIDTH: f64 = 1.0;
const MAZE_OPEN: f64 = 0.85;

pub(super) struct Sides {
    reach: Noise2,
    height: Noise2,
    lean: Noise2,
    plan: Plan,
    maze: Plan,
    choices: Stream,
}

impl Sides {
    pub fn new(params: GenParams, stream: Stream) -> Self {
        Sides {
            reach: Noise2::new(stream.child("reach"), params.shape, REACH_WAVELENGTH),
            height: Noise2::new(stream.child("height"), params.shape, HEIGHT_WAVELENGTH),
            lean: Noise2::new(stream.child("lean"), params.shape, LEAN_WAVELENGTH),
            plan: Plan::new(stream.child("plan"), params.shape, SPACING, OPEN),
            maze: Plan::new(stream.child("maze"), params.shape, MAZE_SPACING, MAZE_OPEN),
            choices: stream.child("choices"),
        }
    }

    /// How far from the fault they reach in a column, in blocks.
    pub fn reach(&self, x: f64, y: f64) -> f64 {
        lerp(REACH.0, REACH.1, smoothstep(0.5 + 0.8 * self.reach.get(x, y)))
    }

    /// Whether any may be at most [`NEAR`] from the stretch of a column between two heights, along which
    /// the distortion is linear. (To rule out most places cheaply.)
    pub fn may_be_near(
        &self,
        strata: &Strata,
        c: &ColumnStrata,
        reach: f64,
        (a, b): ((i32, Distortion), (i32, Distortion)),
    ) -> bool {
        if (a.1.fault > 0.0) == (b.1.fault > 0.0) && a.1.fault.abs().min(b.1.fault.abs()) >= reach {
            return false;
        }
        let body = strata.body(c, a.0, a.1);
        if !c.unbroken(a.1, b.1) || body != strata.body(c, b.0, b.1) {
            return true;
        }
        let left_open = open_at(a.0.max(b.0) as f64);
        if body == Body::Sediments {
            let beds = strata.beds_between(c, (a, b), (NEAR, HIGHEST + NEAR));
            let opened = |l: &Layer| contact_under(l).is_some_and(|id| self.is_open(id, OPEN_CONTACTS * left_open));
            if beds.iter().any(|l| l.may_be(Stone::Gypsum) || c.has_flat_beds() && opened(l)) {
                return true;
            }
            if c.has_flat_beds() {
                return false;
            }
        }
        let (a, b) = (above_joints(a.0, a.1), above_joints(b.0, b.1));
        let joints = floor((a.min(b) - HIGHEST - NEAR) / JOINT_SPACING)..=floor((a.max(b) + NEAR) / JOINT_SPACING);
        joints.into_iter().any(|k| {
            let at = self.joint(k);
            at >= a.min(b) - HIGHEST - NEAR && at <= a.max(b) + NEAR && self.is_open(k, OPEN_JOINTS * left_open)
        })
    }

    /// How far a place at height `z` is from being open, in blocks (0 or less: it is); infinite if
    /// farther than [`NEAR`]. `reach` is the column's.
    pub fn gap(
        &self,
        strata: &Strata,
        (body, c, reach): (Body, &ColumnStrata, f64),
        (x, y, z): (f64, f64, i32),
        d: Distortion,
        walls: &Walls,
    ) -> f64 {
        let left = 1.0 - d.fault.abs() / reach;
        if left <= 0.0 {
            return f64::INFINITY;
        }
        let left_open = open_at(z as f64);
        // Where a contact or joint is: how far above it this is, and which it is.
        let partings = match strata.flat_contacts(body, c, z, d) {
            Some(contacts) => contacts.map(|k| k.filter(|&(_, id)| self.is_open(id, OPEN_CONTACTS * left_open))),
            None => {
                let height = above_joints(z, d);
                let below = floor(height / JOINT_SPACING);
                [below, below + 1]
                    .map(|k| self.is_open(k, OPEN_JOINTS * left_open).then(|| (height - self.joint(k), k)))
            }
        };
        let mut gap = f64::INFINITY;
        for (above, id) in partings.into_iter().flatten() {
            // (Most places are far above or below one, which is the cheapest to find.)
            if above < -NEAR || above > HIGHEST + NEAR {
                continue;
            }
            let mut height = (HEIGHT + HEIGHT_VARIES * self.height.get(x, y)).clamp(HEIGHTS.0, HEIGHTS.1);
            let part = above - floor(above) as f64;
            if part.min(1.0 - part) < STEP_NEAR {
                height = height.max(STEP_ROOM);
            }
            // (Only the roof and walls are rough: on the floor one has to crawl.)
            let rough = walls.roughness([x, y, z as f64 + 0.5]);
            height += rough.max(0.0);
            let upright = (-above).max(above - height);
            if upright > NEAR {
                continue;
            }
            // The share of the width there is at this height: less towards the roof, or the floor.
            let up = (above / height).clamp(0.0, 1.0);
            let shape = lerp(LEAN, 1.0, lerp(1.0 - up, up, smoothstep(0.5 + 1.2 * self.lean.get(x, y))));
            let half_width = HALF_WIDTH * lerp(WIDTH_LEFT, 1.0, left);
            let half_width = (half_width * shape + rough).max(TIGHTEST);
            let across = self.plan.distance(x, y, id) - half_width;
            let across = across.min(d.opening.abs() - (SEAM + rough).max(TIGHTEST));
            gap = gap.min(upright.max(across));
        }
        // (Beds of gypsum are few, and only in sediments.)
        if body == Body::Sediments && gap > 0.0 && strata.stone(body, c, z, d) == Stone::Gypsum {
            let rough = walls.roughness([x, y, z as f64 + 0.5]);
            gap = gap.min(self.maze.distance(x, y, 0) - (MAZE_HALF_WIDTH + rough).max(TIGHTEST));
        }
        if gap > NEAR { f64::INFINITY } else { gap }
    }

    /// The height of a level joint, as [`above_joints`] measures it. (Never above the next one's.)
    fn joint(&self, k: i64) -> f64 {
        k as f64 * JOINT_SPACING + JOINT_JITTER * unit(self.choices.hash2(k, 1))
    }

    fn is_open(&self, id: i64, share: f64) -> bool {
        unit(self.choices.hash2(id, 0)) < share
    }
}

/// The height of a place among the level joints, which rise and fall with the patches in the rock.
#[inline]
fn above_joints(z: i32, d: Distortion) -> f64 {
    z as f64 + 0.5 + JOINT_ROUGHNESS * d.patch
}
