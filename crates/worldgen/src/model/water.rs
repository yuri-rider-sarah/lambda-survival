//! Water at block resolution: rivers, lakes and the sea.
//!
//! A river runs along the planet's courses: smooth curves from each river cell's course point
//! to the course point of the cell it drains to. Its surface falls linearly between the cells'
//! water levels, so it meets the next segment, a lake or the sea exactly, across chunk
//! borders too. Its channel's width and depth follow the discharge as natural rivers' do
//! (hydraulic geometry).
//!
//! **A river only cuts down.** Its valley is a trough (a floor at the river's surface, walls
//! rising from it, steepening until they meet the ground), and the ground is the lower of the
//! two: the ground beside a river is never raised into a ridge, whatever the relief around
//! does. Its water lies below the valley floor by the banks' height (rivers fill their
//! channels only in floods), but where it meets standing water. The one exception: the
//! ground right at the channel's edge stands at least as high as the water, so water never
//! stands against open air. Lakes fill the ground below their level near their cells, or it
//! is raised to their level as a shore; the sea fills the ground below 0 near sea cells.

use crate::math::smoothstep;
use crate::planet::{CELL_SIZE, COURSE_PIECES, COURSE_READS, Cell, Course, MAX_CHANNEL_WIDTH};

/// The river courses through a cell (cell coordinates, unwrapped).
pub(super) type Courses<'a> = dyn Fn(i64, i64) -> [Option<Course>; 2] + 'a;

/// Height of the sea's surface: water fills the blocks below it, down to the ground.
const SEA_LEVEL: i32 = 0;
/// How far (metres) a dry shore comes down from the level of standing water beside it, at most,
/// where the water's cells give way to land's.
const SHORE_DROP: f64 = 1.5;
/// Width of a river valley's floor beside the channel, on each side, in blocks.
const VALLEY_FLOOR: f64 = 6.0;
/// Slope of a valley's walls rising from its floor (rise over run); they steepen further out,
/// to meet the ground before [`VALLEY_REACH`] however high it stands.
const VALLEY_SLOPE: f64 = 0.6;
/// Width of the bank at a channel's edge that holds the water in, in blocks: ground lower than
/// the water there is raised to it.
const BANK_WIDTH: f64 = 2.0;
/// The relief's detail (and outcrops) is gone this close to a channel's edge (blocks), and comes
/// back fully over the distance after: a river's banks are as rough as the ground around.
const DETAIL_CLEAR: f64 = 2.0;
const DETAIL_FADE: f64 = 10.0;
/// The widest valley beside a channel, on each side, in blocks (where its walls would be
/// vertical).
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
    /// Steepness of the ground (rise over run), as reshaped.
    pub steepness: f64,
    /// Whether the ground was brought to a river, in its valley.
    pub riverside: bool,
}

/// The water at `(fx, fy)` (blocks, from cell (0, 0)'s corner), over ground of height and
/// steepness `ground` (metres, and rise over run).
///
/// `threshold` (0–1, varying smoothly) decides between the cells where standing water meets
/// land.
pub(super) fn at(
    fx: f64,
    fy: f64,
    (mut ground, mut steepness): (f64, f64),
    threshold: f64,
    cells: &dyn Fn(i64, i64) -> Cell,
    standing_near: Standing,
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
    // Near a lake or the sea (the cells the ground is interpolated from include one), ground
    // below its level is either under it or a dry shore, as the share of its cells around
    // compares with the random threshold: shores meander (rather than follow the cells
    // around). The shore stands at the water's level at its edge and comes down away from it
    // as the share falls, so no dry pit lies below the water's surface beside it.
    let Standing { lake: lake_level, sea: near_sea } = standing_near;
    let mut standing = |level: f64, share: f64| {
        let under = ground < level && share > threshold;
        if ground < level && !under {
            let away = (1.0 - share / threshold).clamp(0.0, 1.0);
            let shore = level - SHORE_DROP * away;
            if shore > ground {
                (ground, steepness) = (shore, 0.0);
            }
        }
        under
    };
    let lake = standing(lake_level, bilinear(&|c| c.has_lake()));
    let sea = near_sea && standing(SEA_LEVEL as f64, seaward);

    let mut level = i32::MIN;
    let mut body = Water::None;
    let mut riverside = false;
    if let Some(r) = river {
        // The water lies the banks' height below the valley floor.
        let water = (r.surface - r.bank).round();
        let excess = r.distance - r.half_width;
        if excess < 0.0 {
            // A flat bed, shelving up near the banks, its depth below the blocks' water.
            let t = r.distance / r.half_width;
            ground = ground.min(water - (r.depth * (1.0 - t * t * t * t)).max(1.0));
            (level, body) = (water as i32, Water::River);
        } else if let Some((valley, slope)) = valley(excess) {
            if ground > r.surface + valley {
                (ground, steepness, riverside) = (r.surface + valley, slope, true);
            }
            if excess < BANK_WIDTH && ground < water && !(lake || sea) {
                (ground, steepness, riverside) = (water, 0.0, true);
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
    WaterAt { ground, level, body, seaward, steepness, riverside }
}

/// The height (m) of a river valley's trough above the river's surface at `excess` blocks
/// beyond its channel's edge, and its slope; `None` beyond the valley's reach.
fn valley(excess: f64) -> Option<(f64, f64)> {
    let q = excess / VALLEY_REACH;
    if q >= 1.0 {
        return None;
    }
    let u = excess - VALLEY_FLOOR;
    if u <= 0.0 {
        return Some((0.0, 0.0));
    }
    // A wall of the valley's slope, steepening to vertical at its reach.
    let k = 1.0 - q * q;
    Some((VALLEY_SLOPE * u / k, VALLEY_SLOPE / k + VALLEY_SLOPE * u * 2.0 * q / (VALLEY_REACH * k * k)))
}

/// The standing water near a point: among the 4 × 4 cells the ground there is interpolated
/// from.
#[derive(Copy, Clone)]
pub(super) struct Standing {
    /// The highest lake's level (−∞ if none).
    lake: f64,
    /// Whether the sea is among them.
    sea: bool,
}

impl Standing {
    /// The standing water near `(fx, fy)` (blocks, from cell (0, 0)'s corner).
    pub fn near(fx: f64, fy: f64, cells: &dyn Fn(i64, i64) -> Cell) -> Self {
        let size = CELL_SIZE as f64;
        let (x0, y0) = ((fx / size - 0.5).floor() as i64, (fy / size - 0.5).floor() as i64);
        let mut s = Standing { lake: f64::NEG_INFINITY, sea: false };
        for c in (-1..3).flat_map(|dy| (-1..3).map(move |dx| cells(x0 + dx, y0 + dy))) {
            s.sea |= c.sea;
            if c.has_lake() {
                s.lake = s.lake.max(c.water as f64);
            }
        }
        s
    }

    /// The highest standing water's surface, if any. Shaping the ground (its detail, cliffs)
    /// never takes it from above this level to below, which would leave a pit by the water.
    pub fn waterline(&self) -> Option<f64> {
        let level = self.lake.max(if self.sea { SEA_LEVEL as f64 } else { f64::NEG_INFINITY });
        level.is_finite().then_some(level)
    }
}

/// The river channel nearest a point.
#[derive(Copy, Clone)]
pub(super) struct River {
    /// Distance from the course, in blocks.
    distance: f64,
    half_width: f64,
    depth: f64,
    /// Height of the banks above the water's surface, in metres.
    bank: f64,
    /// Height of the water's surface, in metres.
    surface: f64,
}

impl River {
    /// How much of the relief's detail shows at the point (0–1): none at the river's edge, all
    /// of it a little way beyond.
    pub fn detail(&self) -> f64 {
        smoothstep((self.distance - self.half_width - DETAIL_CLEAR) / DETAIL_FADE)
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
pub(super) struct Nearby {
    /// The courses, with the bounds within which their channels or valleys can reach.
    courses: Vec<(Course, [f64; 4])>,
    /// The first column's centre of the area, and its size in buckets.
    origin: (f64, f64),
    size: (usize, usize),
    /// For each bucket (square of [`BUCKET`] blocks) of the area, row by row, the courses that
    /// can reach it, in order.
    buckets: Vec<Vec<u32>>,
}

impl Default for Nearby {
    /// No courses at all.
    fn default() -> Self {
        Nearby { courses: Vec::new(), origin: (0.0, 0.0), size: (0, 0), buckets: Vec::new() }
    }
}

/// Edge length of [`Nearby`]'s buckets, in blocks: a column looks only at the courses that can
/// reach its bucket.
const BUCKET: f64 = 16.0;

impl Nearby {
    /// The courses that can reach the columns from `(x0, y0)` to `(x1, y1)` (blocks, from cell
    /// (0, 0)'s corner, both included), from the cells around them. It reads the cells
    /// [`cells_read`] gives.
    pub fn around(x0: i64, y0: i64, x1: i64, y1: i64, courses: &Courses) -> Self {
        let reach = MAX_CHANNEL_WIDTH / 2.0 + VALLEY_REACH;
        let ((cx0, cx1), (cy0, cy1)) = (searched(x0, x1), searched(y0, y1));
        // The columns' centres.
        let (x0, y0, x1, y1) = (x0 as f64 + 0.5, y0 as f64 + 0.5, x1 as f64 + 0.5, y1 as f64 + 0.5);
        let size = (((x1 - x0) / BUCKET) as usize + 1, ((y1 - y0) / BUCKET) as usize + 1);
        let mut out =
            Nearby { courses: Vec::new(), origin: (x0, y0), size, buckets: vec![Vec::new(); size.0 * size.1] };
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
                        let k = out.courses.len() as u32;
                        let (bx0, by0) = out.bucket(b[0].max(x0), b[1].max(y0));
                        let (bx1, by1) = out.bucket(b[2].min(x1), b[3].min(y1));
                        for by in by0..=by1 {
                            for bx in bx0..=bx1 {
                                out.buckets[by * size.0 + bx].push(k);
                            }
                        }
                        out.courses.push((c, b));
                    }
                }
            }
        }
        out
    }

    /// The bucket holding a point of the area.
    fn bucket(&self, fx: f64, fy: f64) -> (usize, usize) {
        let at = |v: f64, o: f64, n: usize| (((v - o) / BUCKET).max(0.0) as usize).min(n - 1);
        (at(fx, self.origin.0, self.size.0), at(fy, self.origin.1, self.size.1))
    }

    /// The river whose channel edge is nearest `(fx, fy)` (blocks, from cell (0, 0)'s corner),
    /// if one is near enough to matter.
    pub fn nearest(&self, fx: f64, fy: f64) -> Option<River> {
        let mut best: Option<River> = None;
        if self.buckets.is_empty() {
            return None;
        }
        let (bx, by) = self.bucket(fx, fy);
        for &k in &self.buckets[by * self.size.0 + bx] {
            let (c, b) = &self.courses[k as usize];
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
                bank: c.bank(along),
                surface: c.surface[0] + (c.surface[1] - c.surface[0]) * along,
            };
            if best.as_ref().is_none_or(|b| river.distance - river.half_width < b.distance - b.half_width) {
                best = Some(river);
            }
        }
        best
    }
}
