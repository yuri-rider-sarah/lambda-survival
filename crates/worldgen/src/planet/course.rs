//! A river's course through a cell, as a smooth curve: from the cell's course point to that of
//! the cell it drains to, along a Catmull–Rom spline through the course points of the main
//! cell upstream and the next cell downstream. Consecutive cells' curves meet with the same
//! direction, so rivers bend smoothly rather than at each cell's point.
//!
//! Chunk generation carves along these curves and the map viewer draws them; both read them
//! from the stored planet alone, so they agree everywhere (across chunk borders too).

use super::{CELL_SIZE, Cell, Planet};

/// The courses of a cell read cells up to this far from it (each way): the next cell
/// downstream and the one after, the main one upstream, and a distributary's apex and the
/// river into it.
pub(crate) const COURSE_READS: i64 = 2;
/// A river ending in the sea or a lake carries on this far (blocks) past the course point of
/// the cell it drains into, so that its channel reaches the water wherever the shore falls
/// between the cells.
const MOUTH_REACH: f64 = CELL_SIZE as f64;
/// Straight pieces each cell's curve is drawn with.
pub const COURSE_PIECES: usize = 6;
/// Channel width per √(m³/s), in metres (natural rivers: about 2.5 to 7).
const WIDTH_PER_ROOT_DISCHARGE: f64 = 4.0;
/// Channel depth per (m³/s)^0.4, in metres (natural rivers: about 0.3 to 0.5).
const DEPTH_PER_DISCHARGE: f64 = 0.4;
/// Narrowest channel, in blocks.
const MIN_WIDTH: f64 = 2.0;
/// Widest channel, in blocks (chunk generation looks for channels this wide nearby).
pub const MAX_CHANNEL_WIDTH: f64 = 32.0;
/// Shallowest channel, in blocks.
const MIN_DEPTH: f64 = 2.0;
/// A channel's banks stand this share of its depth above the water: rivers fill their
/// channels to the brim only in floods (bankfull depth is about 1.5 to 2 times the usual).
const BANK_SHARE: f64 = 0.6;
/// The lowest banks, in blocks.
const MIN_BANK: f64 = 1.0;

/// A river's course through a cell.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Course {
    /// Points along the curve, in blocks (in the frame of the cells it was made from), from
    /// the cell's course point to the next cell's.
    pub points: [[f64; 2]; COURSE_PIECES + 1],
    /// The water's surface at the two ends, in metres.
    pub surface: [f64; 2],
    /// Discharge, in m³/s.
    pub discharge: f64,
    /// Whether the cell lies under a lake (whose water covers the river).
    pub in_lake: bool,
}

/// The courses of rivers through cell `(x, y)` (cell coordinates, unwrapped; `cells` gives
/// the cell at any): the river leaving it, if it has one, and a distributary coming into it
/// from its delta's apex, if it has one. Points are in blocks from cell (0, 0)'s corner.
pub(crate) fn courses(x: i64, y: i64, cells: &dyn Fn(i64, i64) -> Cell) -> [Option<Course>; 2] {
    let c = cells(x, y);
    if !c.has_river() {
        return [None, None];
    }
    [outflow(x, y, &c, cells), distributary(x, y, &c, cells)]
}

/// The river leaving a cell: from its course point to the next cell's.
fn outflow(x: i64, y: i64, c: &Cell, cells: &dyn Fn(i64, i64) -> Cell) -> Option<Course> {
    let (dx, dy) = c.flow?;
    let (rx, ry) = (x + dx as i64, y + dy as i64);
    let down = cells(rx, ry);
    // Upstream: where a distributary comes from, or the largest river draining into the cell.
    let up = match c.source {
        Some((sx, sy)) => Some(point(x + sx as i64, y + sy as i64, &cells(x + sx as i64, y + sy as i64))),
        None => upstream(x, y, cells),
    };
    // Downstream: where the next cell's river goes, if the river goes on.
    let next = (down.has_river() && !ends(c, &down)).then(|| outflow_end(rx, ry, &down, cells)).flatten();
    Some(Course {
        points: curve(up, point(x, y, c), outflow_end(x, y, c, cells)?, next),
        surface: [c.water as f64, down.water as f64],
        discharge: c.discharge as f64,
        in_lake: c.has_lake(),
    })
}

/// Whether a river leaving cell `c` into `down` ends there, in the sea or a lake.
fn ends(c: &Cell, down: &Cell) -> bool {
    (down.sea || down.has_lake()) && !c.has_lake()
}

/// Where the river leaving a cell ends: at the next cell's course point, or, if it ends in
/// standing water, carried on into it (nothing joins it there). Every curve ending there or
/// heading for it takes the point from here, so that they meet.
fn outflow_end(x: i64, y: i64, c: &Cell, cells: &dyn Fn(i64, i64) -> Cell) -> Option<[f64; 2]> {
    let (dx, dy) = c.flow?;
    let (rx, ry) = (x + dx as i64, y + dy as i64);
    let down = cells(rx, ry);
    let (p1, p2) = (point(x, y, c), point(rx, ry, &down));
    if !ends(c, &down) {
        return Some(p2);
    }
    let (vx, vy) = (p2[0] - p1[0], p2[1] - p1[1]);
    let len = libm::sqrt(vx * vx + vy * vy).max(1e-9);
    Some([p2[0] + vx / len * MOUTH_REACH, p2[1] + vy / len * MOUTH_REACH])
}

/// A distributary coming into a cell: from its delta's apex's course point to the cell's.
fn distributary(x: i64, y: i64, c: &Cell, cells: &dyn Fn(i64, i64) -> Cell) -> Option<Course> {
    let (sx, sy) = c.source?;
    let (ax, ay) = (x + sx as i64, y + sy as i64);
    let apex = cells(ax, ay);
    Some(Course {
        points: curve(upstream(ax, ay, cells), point(ax, ay, &apex), point(x, y, c), outflow_end(x, y, c, cells)),
        surface: [apex.water as f64, c.water as f64],
        discharge: c.discharge as f64,
        in_lake: false,
    })
}

/// Where a river crosses a cell, in blocks from cell (0, 0)'s corner.
fn point(x: i64, y: i64, c: &Cell) -> [f64; 2] {
    let size = CELL_SIZE as f64;
    [(x as f64 + 0.5) * size + c.course[0] as f64, (y as f64 + 0.5) * size + c.course[1] as f64]
}

/// The course point of the largest river draining into a cell, if any.
fn upstream(x: i64, y: i64, cells: &dyn Fn(i64, i64) -> Cell) -> Option<[f64; 2]> {
    (-1..=1)
        .flat_map(|j| (-1..=1).map(move |i| (i, j)))
        .filter(|&(i, j)| (i, j) != (0, 0))
        .filter_map(|(i, j)| {
            let n = cells(x + i, y + j);
            (n.has_river() && n.flow == Some((-i as i32, -j as i32))).then(|| (point(x + i, y + j, &n), n.discharge))
        })
        .fold(None, |best: Option<([f64; 2], f32)>, (p, q)| match best {
            Some((_, bq)) if bq >= q => best,
            _ => Some((p, q)),
        })
        .map(|(p, _)| p)
}

/// The curve from `p1` to `p2`, leaving and arriving in the directions from `p0` and to `p3`
/// (straight on without them).
fn curve(p0: Option<[f64; 2]>, p1: [f64; 2], p2: [f64; 2], p3: Option<[f64; 2]>) -> [[f64; 2]; COURSE_PIECES + 1] {
    let p0 = p0.unwrap_or([2.0 * p1[0] - p2[0], 2.0 * p1[1] - p2[1]]);
    let p3 = p3.unwrap_or([2.0 * p2[0] - p1[0], 2.0 * p2[1] - p1[1]]);
    std::array::from_fn(|k| {
        let t = k as f64 / COURSE_PIECES as f64;
        std::array::from_fn(|a| catmull_rom(p0[a], p1[a], p2[a], p3[a], t))
    })
}

impl Course {
    /// Width of the channel, in blocks: from the discharge, as natural rivers' (hydraulic
    /// geometry: width ∝ Q^0.5).
    pub fn width(&self) -> f64 {
        (WIDTH_PER_ROOT_DISCHARGE * libm::sqrt(self.discharge)).clamp(MIN_WIDTH, MAX_CHANNEL_WIDTH)
    }

    /// Depth of the channel, in blocks (depth ∝ Q^0.4).
    pub fn depth(&self) -> f64 {
        (DEPTH_PER_DISCHARGE * libm::pow(self.discharge, 0.4)).max(MIN_DEPTH)
    }

    /// Height of the channel's banks above the water, `along` the curve (0–1), in blocks. The
    /// water never lies lower than where the curve ends (the next cell's, or the sea or lake
    /// the river ends in), so the banks are no higher than the river falls on the way there:
    /// rivers meet the water they flow into at its level, and the banks of slow lowland rivers
    /// are low.
    pub fn bank(&self, along: f64) -> f64 {
        let fall = (self.surface[0] - self.surface[1]).max(0.0) * (1.0 - along);
        (BANK_SHARE * self.depth()).max(MIN_BANK).min(fall)
    }
}

/// Catmull–Rom interpolation between `b` (t = 0) and `c` (t = 1).
fn catmull_rom(a: f64, b: f64, c: f64, d: f64, t: f64) -> f64 {
    0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * (b - c) + d - a) * t * t * t)
}

impl Planet {
    /// The courses of rivers through a cell (see [`Course`]), in world blocks (X unwrapped
    /// next to the cell): the river leaving it, and a distributary coming into it.
    pub fn river_courses(&self, cx: usize, cy: usize) -> impl Iterator<Item = Course> {
        let (w, h) = self.size();
        let cells = |x: i64, y: i64| self.cell(x.rem_euclid(w as i64) as usize, y.clamp(0, h as i64 - 1) as usize);
        let south = self.shape.min_block_y() as f64;
        courses(cx as i64, cy as i64, &cells).into_iter().flatten().map(move |mut c| {
            for p in &mut c.points {
                p[1] += south;
            }
            c
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GenParams;
    use lambda_world::WorldShape;

    #[test]
    fn courses_join_without_corners() {
        let shape = WorldShape::new(512, 256).unwrap();
        let planet = Planet::simulate(GenParams { seed: 1, shape }).unwrap();
        let (w, h) = planet.size();
        let mut checked = 0;
        for cy in 0..h {
            for cx in 0..w {
                let Some(a) = planet.river_courses(cx, cy).next() else { continue };
                let (dx, dy) = planet.cell(cx, cy).flow.unwrap();
                let (rx, ry) =
                    ((cx as i64 + dx as i64).rem_euclid(w as i64) as usize, (cy as i64 + dy as i64) as usize);
                let Some(b) = planet.river_courses(rx, ry).next() else { continue };
                // A river ending in a lake carries on into it, past the lake's own course.
                if b.in_lake && !a.in_lake {
                    continue;
                }
                // Unwrap across the seam.
                let shift = (a.points[COURSE_PIECES][0] - b.points[0][0]).round();
                let end = a.points[COURSE_PIECES];
                assert!((end[0] - b.points[0][0] - shift).abs() < 1e-9 && (end[1] - b.points[0][1]).abs() < 1e-9);
                // Where `a` is the main river into `b`, the curves leave and arrive the same way.
                let main = (-1..=1i64)
                    .flat_map(|j| (-1..=1i64).map(move |i| (i, j)))
                    .filter(|&(i, j)| (i, j) != (0, 0))
                    .filter_map(|(i, j)| {
                        let (nx, ny) = ((rx as i64 + i).rem_euclid(w as i64) as usize, ry as i64 + j);
                        let n = planet.cell(nx, ny.clamp(0, h as i64 - 1) as usize);
                        (n.has_river() && n.flow == Some((-i as i32, -j as i32))).then_some(n.discharge)
                    })
                    .fold(0.0f32, f32::max);
                // (The pieces either side of the join turn with the curve a little: under 30°,
                // where corners between cells were 45° or more.) A distributary's first cell
                // continues the curve from its apex instead.
                // Where the river turns by a right angle or more within a cell (on flat ground)
                // the pieces either side of the join differ more, though the curve is smooth.
                let turn = planet.cell(rx, ry).flow.is_some_and(|(ex, ey)| dx * ex + dy * ey <= 0);
                if a.discharge as f32 >= main && planet.cell(rx, ry).source.is_none() && !turn {
                    let into = [end[0] - a.points[COURSE_PIECES - 1][0], end[1] - a.points[COURSE_PIECES - 1][1]];
                    let out = [b.points[1][0] - b.points[0][0], b.points[1][1] - b.points[0][1]];
                    let cross = into[0] * out[1] - into[1] * out[0];
                    let dot = into[0] * out[0] + into[1] * out[1];
                    assert!(dot > 0.0 && cross.abs() < 0.58 * dot, "a corner at {cx}, {cy}: {into:?} then {out:?}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 20, "only {checked} joins");
    }
}
