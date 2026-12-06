//! Water at block resolution: rivers, lakes and the sea.
//!
//! A river runs along the planet's courses: smooth curves from each river cell's course point
//! to the course point of the cell it drains to. Its surface falls linearly between the cells'
//! water levels, so it meets the next segment, a lake or the sea exactly, across chunk
//! borders too. Its channel's width and depth follow the discharge as natural rivers' do
//! (hydraulic geometry: width ∝ Q^0.5, depth ∝ Q^0.4), and its banks are cut down to (or
//! raised up to) the water near it, so water never stands against open air. Lakes fill the
//! ground below their level near their cells, or it is raised to their level as a shore; the
//! sea fills the ground below 0 near sea cells.

use crate::planet::{CELL_SIZE, COURSE_PIECES, Cell, Course};

/// The river course through a cell (cell coordinates, unwrapped), if any.
pub(super) type Courses<'a> = dyn Fn(i64, i64) -> Option<Course> + 'a;

/// Height of the sea's surface: water fills the blocks below it, down to the ground.
const SEA_LEVEL: i32 = 0;
/// Channel width per √(m³/s), in metres (natural rivers: about 2.5 to 7).
const WIDTH_PER_ROOT_DISCHARGE: f64 = 4.0;
/// Channel depth per (m³/s)^0.4, in metres (natural rivers: about 0.3 to 0.5).
const DEPTH_PER_DISCHARGE: f64 = 0.4;
/// Narrowest channel, in blocks.
const MIN_WIDTH: f64 = 2.0;
/// Widest channel, in blocks (so that a channel and its banks stay within the cells around
/// its course).
const MAX_WIDTH: f64 = 24.0;
/// Shallowest channel, in blocks.
const MIN_DEPTH: f64 = 1.5;
/// How far beyond a channel its banks reach, in blocks.
const BANK_REACH: f64 = 8.0;
/// Rise of the banks per block from the channel, in metres.
const BANK_SLOPE: f64 = 0.5;
/// Cells around a column whose river courses can reach it (each way).
pub(super) const RIVER_SEARCH: i64 = 2;

/// The kind of water over a column.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Water {
    None,
    Sea,
    Lake,
    River,
}

pub(super) struct WaterAt {
    /// The ground's height, after channels are cut (metres).
    pub ground: f64,
    /// Water fills the blocks below this.
    pub level: i32,
    pub body: Water,
    /// The share of sea among the cells around (interpolated: 0 inland, 1 at sea).
    pub seaward: f64,
}

/// The water at `(fx, fy)` (blocks, from cell (0, 0)'s corner), over ground of height `ground`
/// (metres).
///
/// `threshold` (0–1, varying smoothly) decides between the cells where standing water meets
/// land.
pub(super) fn at(
    fx: f64,
    fy: f64,
    mut ground: f64,
    threshold: f64,
    cells: &dyn Fn(i64, i64) -> Cell,
    courses: &Courses,
) -> WaterAt {
    let size = CELL_SIZE as f64;
    let (cx, cy) = ((fx / size).floor() as i64, (fy / size).floor() as i64);
    let (x0, y0) = ((fx / size - 0.5).floor() as i64, (fy / size - 0.5).floor() as i64);
    // The cells the ground was interpolated between decide the standing water.
    let footprint: [Cell; 4] = std::array::from_fn(|k| cells(x0 + (k & 1) as i64, y0 + (k >> 1) as i64));
    let (tx, ty) = (fx / size - 0.5 - x0 as f64, fy / size - 0.5 - y0 as f64);
    let share = |k: usize, f: &dyn Fn(&Cell) -> bool| if f(&footprint[k]) { 1.0 } else { 0.0 };
    let bilinear = |f: &dyn Fn(&Cell) -> bool| {
        (share(0, f) * (1.0 - tx) + share(1, f) * tx) * (1.0 - ty) + (share(2, f) * (1.0 - tx) + share(3, f) * tx) * ty
    };
    let seaward = bilinear(&|c| c.sea);
    // Near a lake (the cells the ground is interpolated from include one), ground below its
    // level is either under it or a flat shore at its level, as the share of lake cells around
    // compares with the random threshold: shores meander, and no dry pit lies below the
    // water's surface beside it.
    let around = || (-1..3).flat_map(|dy| (-1..3).map(move |dx| cells(x0 + dx, y0 + dy)));
    let lake_level = around().filter(|c| c.has_lake()).map(|c| c.water as f64).fold(f64::NEG_INFINITY, f64::max);
    let mut standing = |level: f64, share: f64| {
        let under = ground < level && share > threshold;
        if ground < level && !under {
            ground = level;
        }
        under
    };
    let lake = standing(lake_level, bilinear(&|c| c.has_lake()));
    // The sea fills all ground below its level near sea cells (the cells around don't dip
    // below it: the interpolation doesn't overshoot).
    let sea = ground < SEA_LEVEL as f64 && around().any(|c| c.sea);

    let mut level = i32::MIN;
    let mut body = Water::None;
    if let Some(r) = nearest_river(fx, fy, cx, cy, courses) {
        let excess = r.distance - r.half_width;
        if excess < 0.0 {
            let t = r.distance / r.half_width;
            let bed = r.surface - (r.depth * (1.0 - t * t)).max(1.0);
            ground = ground.min(bed);
            level = r.surface.round() as i32;
            body = Water::River;
        } else if excess < BANK_REACH {
            ground = ground.clamp(r.surface, r.surface + excess * BANK_SLOPE);
        }
    }
    if lake {
        let l = lake_level.round() as i32;
        if l >= level {
            (level, body) = (l, Water::Lake);
        }
    }
    if sea && SEA_LEVEL >= level {
        (level, body) = (SEA_LEVEL, Water::Sea);
    }
    WaterAt { ground, level, body, seaward }
}

/// The river channel nearest a point.
struct River {
    /// Distance from the course, in blocks.
    distance: f64,
    half_width: f64,
    depth: f64,
    /// Height of the water's surface, in metres.
    surface: f64,
}

/// The river whose channel edge is nearest `(fx, fy)`, among the courses through the cells
/// around cell `(cx, cy)`.
fn nearest_river(fx: f64, fy: f64, cx: i64, cy: i64, courses: &Courses) -> Option<River> {
    let mut best: Option<River> = None;
    for y in cy - RIVER_SEARCH..=cy + RIVER_SEARCH {
        for x in cx - RIVER_SEARCH..=cx + RIVER_SEARCH {
            // Within lakes the water covers the river.
            let Some(c) = courses(x, y).filter(|c| !c.in_lake) else { continue };
            // The nearest point of the curve, and how far along it lies.
            let (mut distance, mut along) = (f64::INFINITY, 0.0);
            for (k, piece) in c.points.windows(2).enumerate() {
                let (a, b) = (piece[0], piece[1]);
                let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
                let len2 = vx * vx + vy * vy;
                let t = if len2 > 0.0 { (((fx - a[0]) * vx + (fy - a[1]) * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (px, py) = (a[0] + t * vx - fx, a[1] + t * vy - fy);
                let d = libm::sqrt(px * px + py * py);
                if d < distance {
                    (distance, along) = (d, (k as f64 + t) / COURSE_PIECES as f64);
                }
            }
            let q = c.discharge;
            let river = River {
                distance,
                half_width: (WIDTH_PER_ROOT_DISCHARGE * libm::sqrt(q)).clamp(MIN_WIDTH, MAX_WIDTH) / 2.0,
                depth: (DEPTH_PER_DISCHARGE * libm::pow(q, 0.4)).max(MIN_DEPTH),
                surface: c.surface[0] + (c.surface[1] - c.surface[0]) * along,
            };
            if best.as_ref().is_none_or(|b| river.distance - river.half_width < b.distance - b.half_width) {
                best = Some(river);
            }
        }
    }
    best
}
