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
//! channels only in floods), except where it meets standing water. The one exception: the
//! ground right at the channel's edge stands at least as high as the water, so water never
//! stands against open air.
//!
//! At confluences and delta splits, all nearby channels carve together (taking the union of
//! their channels and valleys) so there is no hard Voronoi seam between branches.

use crate::math::smoothstep;
use crate::planet::{CELL_SIZE, COURSE_PIECES, COURSE_READS, Cell, Course, MAX_CHANNEL_WIDTH, MOUTH_REACH};

/// The river courses through a cell (cell coordinates, unwrapped).
pub(super) type Courses<'a> = dyn Fn(i64, i64) -> [Option<Course>; 2] + 'a;

/// Height of the sea's surface: water fills the blocks below it, down to the ground.
pub(crate) const SEA_LEVEL: i32 = 0;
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
/// Cells around a column whose river courses can reach it (each way), including rivers that
/// extend by [`MOUTH_REACH`] into standing water.
const RIVER_REACH_CELLS: i64 =
    ((MAX_CHANNEL_WIDTH / 2.0 + VALLEY_REACH + MOUTH_REACH) as i64 + CELL_SIZE as i64 - 1) / CELL_SIZE as i64 + 1;

/// Maximum nearby river segments combined at a single column (confluences / delta splits).
const MAX_LOCAL_RIVERS: usize = 4;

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

/// Standing water derived from the 2×2 cells the column lies between.
#[derive(Copy, Clone)]
pub(super) struct Standing {
    /// Dominant lake surface level (`-inf` if no lake cell is in the 2×2 footprint).
    lake_level: f64,
    /// Bilinear share of cells belonging to that lake (0–1).
    lake_share: f64,
    /// Bilinear share of sea cells in the 2×2 footprint (0–1).
    sea_share: f64,
}

impl Standing {
    /// Standing water from the inner 2×2 cells and bilinear weights `(tx, ty)`.
    pub fn near(inner: [&Cell; 4], tx: f64, ty: f64) -> Self {
        let weights = [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty];
        let mut sea_share = 0.0;
        // Pick the dominant lake level among the 2×2 cells so two adjacent lakes at different
        // heights never flood each other.
        let mut best_lake_w = 0.0;
        let mut lake_level = f64::NEG_INFINITY;
        for (c, &w) in inner.iter().zip(&weights) {
            if c.sea {
                sea_share += w;
            } else if c.has_lake() && w > best_lake_w {
                best_lake_w = w;
                lake_level = c.water as f64;
            }
        }
        let mut lake_share = 0.0;
        if lake_level.is_finite() {
            for (c, &w) in inner.iter().zip(&weights) {
                if c.has_lake() && (c.water as f64 - lake_level).abs() <= 0.5 {
                    lake_share += w;
                }
            }
        }
        Standing { lake_level, lake_share, sea_share }
    }

    /// The highest standing water's surface in the 2×2 footprint, if any. Shaping the ground
    /// (detail, outcrops) never drops it from above this level to below, avoiding pits by water.
    pub fn waterline(&self) -> Option<f64> {
        let level = self.lake_level.max(if self.sea_share > 0.0 { SEA_LEVEL as f64 } else { f64::NEG_INFINITY });
        level.is_finite().then_some(level)
    }
}

/// Nearby river segments affecting a single column (stack-allocated, no per-column Vec).
#[derive(Copy, Clone, Default)]
pub(super) struct LocalRivers {
    items: [River; MAX_LOCAL_RIVERS],
    len: usize,
}

impl LocalRivers {
    pub fn detail(&self) -> f64 {
        self.items[..self.len].iter().map(River::detail).fold(1.0, f64::min)
    }

    fn push(&mut self, river: River) {
        let key = river.distance - river.half_width;
        if self.len < MAX_LOCAL_RIVERS {
            self.items[self.len] = river;
            self.len += 1;
            return;
        }
        // Replace the farthest entry if this one is closer to its channel edge.
        let (worst_i, worst_k) = self.items.iter().enumerate().fold((0, f64::NEG_INFINITY), |(bi, bk), (i, r)| {
            let k = r.distance - r.half_width;
            if k > bk { (i, k) } else { (bi, bk) }
        });
        if key < worst_k {
            self.items[worst_i] = river;
        }
    }
}

/// The water over ground of height and steepness `ground` (metres, and rise over run), given
/// the smooth meandering `threshold` (0–1), 2×2 `standing` water, and nearby `rivers`.
pub(super) fn at(
    (mut ground, mut steepness): (f64, f64),
    threshold: f64,
    standing: Standing,
    rivers: &LocalRivers,
) -> WaterAt {
    // Near a lake or the sea, ground below its level is either under it or a dry shore that
    // slopes smoothly from the water's edge down to the surrounding ground as `share` drops to 0.
    let mut apply_standing = |level: f64, share: f64| {
        if share <= 0.0 || !level.is_finite() {
            return false;
        }
        let under = ground < level && share > threshold;
        if ground < level && !under && threshold > 0.0 {
            let blend = smoothstep(share / threshold);
            let shore = ground + (level - ground) * blend;
            if shore > ground {
                (ground, steepness) = (shore, steepness * (1.0 - blend));
            }
        }
        under
    };
    let lake = apply_standing(standing.lake_level, standing.lake_share);
    let sea = apply_standing(SEA_LEVEL as f64, standing.sea_share);

    let mut level = i32::MIN;
    let mut body = Water::None;
    let mut riverside = false;
    // Apply the union of all nearby rivers so confluences and delta splits join seamlessly.
    for r in &rivers.items[..rivers.len] {
        let water = (r.surface - r.bank).round();
        let excess = r.distance - r.half_width;
        if excess < 0.0 {
            let t = r.distance / r.half_width;
            let bed = water - (r.depth * (1.0 - t * t * t * t)).max(1.0);
            ground = ground.min(bed);
            let w = water as i32;
            if body != Water::River || w > level {
                (level, body) = (w, Water::River);
            }
        } else if let Some((v_height, v_slope)) = valley(excess) {
            if ground > r.surface + v_height {
                (ground, steepness, riverside) = (r.surface + v_height, v_slope, true);
            }
            if excess < BANK_WIDTH && ground < water && body != Water::River && !(lake || sea) {
                (ground, steepness, riverside) = (water, 0.0, true);
            }
        }
    }
    if lake {
        let l = standing.lake_level.round() as i32;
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
    WaterAt { ground, level, body, seaward: standing.sea_share, steepness, riverside }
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

/// One river channel near a point.
#[derive(Copy, Clone, Default)]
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
/// tight bounds within which its channel or valley can reach.
pub(super) struct Nearby {
    courses: Vec<(Course, [f64; 4], f64, f64)>,
    /// The first column's centre of the area, and its size in buckets.
    origin: (f64, f64),
    size: (usize, usize),
    /// For each bucket (square of [`BUCKET`] blocks) of the area, row by row, the courses that
    /// can reach it, in order.
    buckets: Vec<Vec<u32>>,
}

impl Default for Nearby {
    fn default() -> Self {
        Nearby { courses: Vec::new(), origin: (0.0, 0.0), size: (0, 0), buckets: Vec::new() }
    }
}

/// Edge length of [`Nearby`]'s buckets, in blocks: a column looks only at the courses that can
/// reach its bucket.
const BUCKET: f64 = 16.0;

impl Nearby {
    /// The courses that can reach the columns from `(x0, y0)` to `(x1, y1)` (blocks, from cell
    /// (0, 0)'s corner, both included), from the cells around them.
    pub fn around(x0: i64, y0: i64, x1: i64, y1: i64, courses: &Courses) -> Self {
        let ((cx0, cx1), (cy0, cy1)) = (searched(x0, x1), searched(y0, y1));
        let (x0, y0, x1, y1) = (x0 as f64 + 0.5, y0 as f64 + 0.5, x1 as f64 + 0.5, y1 as f64 + 0.5);
        let size = (((x1 - x0) / BUCKET) as usize + 1, ((y1 - y0) / BUCKET) as usize + 1);
        let mut out =
            Nearby { courses: Vec::new(), origin: (x0, y0), size, buckets: vec![Vec::new(); size.0 * size.1] };
        for y in cy0..=cy1 {
            for x in cx0..=cx1 {
                for c in courses(x, y).into_iter().flatten().filter(|c| !c.in_lake) {
                    let half_width = c.width() / 2.0;
                    let depth = c.depth();
                    let reach = half_width + VALLEY_REACH;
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
                        out.courses.push((c, b, half_width, depth));
                    }
                }
            }
        }
        out
    }

    fn bucket(&self, fx: f64, fy: f64) -> (usize, usize) {
        let at = |v: f64, o: f64, n: usize| (((v - o) / BUCKET).max(0.0) as usize).min(n - 1);
        (at(fx, self.origin.0, self.size.0), at(fy, self.origin.1, self.size.1))
    }

    /// All river channels within valley reach of `(fx, fy)` (blocks, from cell (0, 0)'s corner).
    pub fn local(&self, fx: f64, fy: f64) -> LocalRivers {
        let mut found = LocalRivers::default();
        if self.buckets.is_empty() {
            return found;
        }
        let (bx, by) = self.bucket(fx, fy);
        for &k in &self.buckets[by * self.size.0 + bx] {
            let &(ref c, b, half_width, depth) = &self.courses[k as usize];
            if fx < b[0] || fx > b[2] || fy < b[1] || fy > b[3] {
                continue;
            }
            let (mut best_d2, mut along) = (f64::INFINITY, 0.0);
            for (seg, piece) in c.points.windows(2).enumerate() {
                let (a, b) = (piece[0], piece[1]);
                let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
                let len2 = vx * vx + vy * vy;
                let t = if len2 > 0.0 { (((fx - a[0]) * vx + (fy - a[1]) * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (px, py) = (a[0] + t * vx - fx, a[1] + t * vy - fy);
                let d2 = px * px + py * py;
                if d2 < best_d2 {
                    (best_d2, along) = (d2, (seg as f64 + t) / COURSE_PIECES as f64);
                }
            }
            let max_reach = half_width + VALLEY_REACH;
            if best_d2 >= max_reach * max_reach {
                continue;
            }
            let distance = libm::sqrt(best_d2);
            found.push(River {
                distance,
                half_width,
                depth,
                bank: c.bank(along),
                surface: c.surface[0] + (c.surface[1] - c.surface[0]) * along,
            });
        }
        found
    }
}
