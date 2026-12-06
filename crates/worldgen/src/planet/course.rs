//! A river's course through a cell, as a smooth curve: from the cell's course point to that of
//! the cell it drains to, along a Catmull–Rom spline through the course points of the main
//! cell upstream and the next cell downstream. Consecutive cells' curves meet with the same
//! direction, so rivers bend smoothly rather than at each cell's point.
//!
//! Chunk generation carves along these curves and the map viewer draws them; both read them
//! from the stored planet alone, so they agree everywhere (across chunk borders too).

use super::{CELL_SIZE, Cell, Planet};

/// Straight pieces each cell's curve is drawn with.
pub const COURSE_PIECES: usize = 6;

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

/// The course of the river through cell `(x, y)` (cell coordinates, unwrapped; `cells` gives
/// the cell at any), if it has one. Points are in blocks from cell (0, 0)'s corner.
pub(crate) fn course(x: i64, y: i64, cells: &dyn Fn(i64, i64) -> Cell) -> Option<Course> {
    let c = cells(x, y);
    if !c.has_river() {
        return None;
    }
    let (dx, dy) = c.flow?;
    let (rx, ry) = (x + dx as i64, y + dy as i64);
    let down = cells(rx, ry);
    let point = |x: i64, y: i64, c: &Cell| {
        let size = CELL_SIZE as f64;
        [(x as f64 + 0.5) * size + c.course[0] as f64, (y as f64 + 0.5) * size + c.course[1] as f64]
    };
    let (p1, p2) = (point(x, y, &c), point(rx, ry, &down));
    // Upstream: the largest river draining into this cell.
    let up = (-1..=1)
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
        .map(|(p, _)| p);
    // Downstream: the next cell's point, if the river goes on.
    let next = (down.has_river() && !down.sea)
        .then_some(down.flow)
        .flatten()
        .map(|(i, j)| point(rx + i as i64, ry + j as i64, &cells(rx + i as i64, ry + j as i64)));
    // Without a neighbour, continue straight.
    let p0 = up.unwrap_or([2.0 * p1[0] - p2[0], 2.0 * p1[1] - p2[1]]);
    let p3 = next.unwrap_or([2.0 * p2[0] - p1[0], 2.0 * p2[1] - p1[1]]);
    let points = std::array::from_fn(|k| {
        let t = k as f64 / COURSE_PIECES as f64;
        std::array::from_fn(|a| catmull_rom(p0[a], p1[a], p2[a], p3[a], t))
    });
    Some(Course {
        points,
        surface: [c.water as f64, down.water as f64],
        discharge: c.discharge as f64,
        in_lake: c.has_lake(),
    })
}

/// Catmull–Rom interpolation between `b` (t = 0) and `c` (t = 1).
fn catmull_rom(a: f64, b: f64, c: f64, d: f64, t: f64) -> f64 {
    0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * (b - c) + d - a) * t * t * t)
}

impl Planet {
    /// The course of the river through a cell, if it has one, in world blocks (X unwrapped
    /// next to the cell).
    pub fn river_course(&self, cx: usize, cy: usize) -> Option<Course> {
        let (w, h) = self.size();
        let cells = |x: i64, y: i64| self.cell(x.rem_euclid(w as i64) as usize, y.clamp(0, h as i64 - 1) as usize);
        let mut c = course(cx as i64, cy as i64, &cells)?;
        let south = self.shape.min_block_y() as f64;
        for p in &mut c.points {
            p[1] += south;
        }
        Some(c)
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
                let Some(a) = planet.river_course(cx, cy) else { continue };
                let (dx, dy) = planet.cell(cx, cy).flow.unwrap();
                let (rx, ry) =
                    ((cx as i64 + dx as i64).rem_euclid(w as i64) as usize, (cy as i64 + dy as i64) as usize);
                let Some(b) = planet.river_course(rx, ry) else { continue };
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
                // where corners between cells were 45° or more.)
                if a.discharge as f32 >= main {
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
