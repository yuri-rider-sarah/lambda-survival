//! Water at block resolution: rivers, lakes and the sea.
//!
//! A river runs along the planet's courses: smooth curves from each river cell's course point
//! to the course point of the cell it drains to. Its surface falls linearly between the cells'
//! water levels, so it meets the next segment, a lake or the sea exactly, across chunk
//! borders too. Its channel's width and depth follow the discharge as natural rivers' do
//! (hydraulic geometry), and the ground beside it comes down (or up) to its surface over a
//! valley floor and walls as wide as the height they have to cover needs, so water never
//! stands against open air and banks never wall the river in. Lakes fill the ground below
//! their level near their cells, or it is raised to their level as a shore; the sea fills the
//! ground below 0 near sea cells.

use crate::planet::{CELL_SIZE, COURSE_PIECES, COURSE_READS, Cell, Course, MAX_CHANNEL_WIDTH};

/// The river courses through a cell (cell coordinates, unwrapped).
pub(super) type Courses<'a> = dyn Fn(i64, i64) -> [Option<Course>; 2] + 'a;

/// Height of the sea's surface: water fills the blocks below it, down to the ground.
const SEA_LEVEL: i32 = 0;
/// The narrowest valley beside a channel (its floor and walls), on each side, in blocks.
const VALLEY_FLOOR: f64 = 6.0;
/// Steepest that valley walls coming down to a river are (rise over run).
const VALLEY_SLOPE: f64 = 0.6;
/// The widest valley beside a channel, on each side, in blocks.
const VALLEY_REACH: f64 = 40.0;
/// Cells around a column whose river courses can reach it (each way).
const RIVER_REACH_CELLS: i64 =
    ((MAX_CHANNEL_WIDTH / 2.0 + VALLEY_REACH) as i64 + CELL_SIZE as i64 - 1) / CELL_SIZE as i64 + 1;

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
    river: Option<&River>,
) -> WaterAt {
    let size = CELL_SIZE as f64;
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
    if let Some(r) = river {
        let excess = r.distance - r.half_width;
        if excess < 0.0 {
            let t = r.distance / r.half_width;
            let bed = r.surface - (r.depth * (1.0 - t * t)).max(1.0);
            ground = ground.min(bed);
            level = r.surface.round() as i32;
            body = Water::River;
        } else {
            // The valley: the ground comes to the river's surface, as steeply as walls stand.
            // (Under a lake or the sea, ground below the river's surface stays: the water
            // around holds the river, where on land banks must.)
            let rise = ground - r.surface;
            let reach = (VALLEY_FLOOR + rise.abs() / VALLEY_SLOPE).min(VALLEY_REACH);
            if excess < reach && (rise > 0.0 || !(lake || sea)) {
                ground = r.surface + rise * smoothstep(excess / reach);
            }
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
    // Ground under standing water lies at least a block below it, however little lower it is.
    if matches!(body, Water::Sea | Water::Lake) {
        ground = ground.min(level as f64 - 1.0);
    }
    WaterAt { ground, level, body, seaward }
}

/// The river channel nearest a point.
pub(super) struct River {
    /// Distance from the course, in blocks.
    distance: f64,
    half_width: f64,
    depth: f64,
    /// Height of the water's surface, in metres.
    surface: f64,
}

impl River {
    /// How much of the relief's detail shows at the point (0–1): none at the river and on its
    /// valley floor, all of it beyond its valley.
    pub fn detail(&self) -> f64 {
        smoothstep((self.distance - self.half_width - VALLEY_FLOOR) / VALLEY_REACH)
    }
}

/// The cells (the first and the last, along one axis) whose courses [`Nearby::around`] looks
/// at for the columns from `lo` to `hi` (blocks, from cell (0, 0)'s corner, both included).
fn searched(lo: i64, hi: i64) -> (i64, i64) {
    let cell = |v: i64| v.div_euclid(CELL_SIZE as i64);
    (cell(lo) - RIVER_REACH_CELLS, cell(hi) + RIVER_REACH_CELLS)
}

/// The cells (the first and the last, along one axis) that [`Nearby::around`] reads for
/// the columns from `lo` to `hi` (as for [`searched`]): those it looks at, and those their
/// courses read.
pub(super) fn cells_read(lo: i64, hi: i64) -> (i64, i64) {
    let (a, b) = searched(lo, hi);
    (a - COURSE_READS, b + COURSE_READS)
}

/// The river courses near an area (not under lakes, whose water covers them), each with the
/// bounds within which its channel or valley can reach.
#[derive(Default)]
pub(super) struct Nearby(Vec<(Course, [f64; 4])>);

impl Nearby {
    /// The courses that can reach the columns from `(x0, y0)` to `(x1, y1)` (blocks, from cell
    /// (0, 0)'s corner, both included), from the cells around them. It reads the cells
    /// [`cells_read`] gives.
    pub fn around(x0: i64, y0: i64, x1: i64, y1: i64, courses: &Courses) -> Self {
        let reach = MAX_CHANNEL_WIDTH / 2.0 + VALLEY_REACH;
        let ((cx0, cx1), (cy0, cy1)) = (searched(x0, x1), searched(y0, y1));
        // The columns' centres.
        let (x0, y0, x1, y1) = (x0 as f64 + 0.5, y0 as f64 + 0.5, x1 as f64 + 0.5, y1 as f64 + 0.5);
        let mut out = Vec::new();
        for y in cy0..=cy1 {
            for x in cx0..=cx1 {
                for c in courses(x, y).into_iter().flatten().filter(|c| !c.in_lake) {
                    let b = c
                        .points
                        .iter()
                        .fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| {
                            [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]
                        });
                    let b = [b[0] - reach, b[1] - reach, b[2] + reach, b[3] + reach];
                    if b[0] <= x1 && b[2] >= x0 && b[1] <= y1 && b[3] >= y0 {
                        out.push((c, b));
                    }
                }
            }
        }
        Nearby(out)
    }

    /// The river whose channel edge is nearest `(fx, fy)` (blocks, from cell (0, 0)'s corner),
    /// if one is near enough to matter.
    pub fn nearest(&self, fx: f64, fy: f64) -> Option<River> {
        let mut best: Option<River> = None;
        for (c, b) in &self.0 {
            if fx < b[0] || fx > b[2] || fy < b[1] || fy > b[3] {
                continue;
            }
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
            let river = River {
                distance,
                half_width: c.width() / 2.0,
                depth: c.depth(),
                surface: c.surface[0] + (c.surface[1] - c.surface[0]) * along,
            };
            if best.as_ref().is_none_or(|b| river.distance - river.half_width < b.distance - b.half_width) {
                best = Some(river);
            }
        }
        best
    }
}

fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
