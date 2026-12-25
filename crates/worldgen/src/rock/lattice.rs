//! The rock of a whole chunk. What bends and mixes the rock (`Distortion`) varies smoothly, so
//! it is worked out on a lattice and interpolated; and where a stretch between two lattice
//! heights is one body of one stone, that is found from its ends.

use super::strata::{Body, Distortion, Layered, settled_between};
use super::{ColumnStrata, GeologyMap, Ground, Strata};
use lambda_world::coords::CHUNK_SIZE;
use std::ops::Range;

/// Spacing of the lattice, in blocks. Divides the chunk size.
const LATTICE: i32 = 8;
const _: () = assert!(CHUNK_SIZE % LATTICE == 0);
/// Lattice points along a chunk's side.
const SIDE: usize = (CHUNK_SIZE / LATTICE) as usize + 1;

/// The rock of a chunk, with the distortion's lattice worked out once.
pub(crate) struct ChunkStrata<'a> {
    strata: &'a Strata,
    /// Lattice points, column by column from `bottom` up, then along X, then Y.
    lattice: Vec<Distortion>,
    /// Lattice points of a column.
    levels: usize,
    /// Height of the lowest lattice points.
    bottom: i32,
}

impl<'a> ChunkStrata<'a> {
    /// The rock from height `bottom` up to below `top` of the chunk whose minimum corner is
    /// `(x0, y0)`.
    pub fn new(strata: &'a Strata, map: &GeologyMap, (x0, y0): (i32, i32), (bottom, top): (i32, i32)) -> Self {
        let bottom = bottom.div_euclid(LATTICE) * LATTICE;
        let levels = ((top - bottom).max(0) as usize).div_ceil(LATTICE as usize) + 1;
        let mut lattice = Vec::with_capacity(SIDE * SIDE * levels);
        for j in 0..SIDE as i32 {
            for i in 0..SIDE as i32 {
                let upright = strata.upright(map, (x0 + i * LATTICE) as f64, (y0 + j * LATTICE) as f64);
                lattice.extend((0..levels as i32).map(|k| strata.distortion(&upright, (bottom + k * LATTICE) as f64)));
            }
        }
        ChunkStrata { strata, lattice, levels, bottom }
    }

    /// Calls `put` with what the ground is like at each height `range` of the column at `(x, y)`
    /// from the chunk's corner, whose rock is like `c`, from the bottom up: its rock, and loose
    /// sediment from `loose_from` up.
    pub fn each(
        &self,
        (x, y): (usize, usize),
        c: &ColumnStrata,
        range: Range<i32>,
        loose_from: i32,
        mut put: impl FnMut(Ground),
    ) {
        let s = self.strata;
        let step = LATTICE as usize;
        let (i, j) = (x / step, y / step);
        let (tx, ty) = ((x % step) as f64 / step as f64, (y % step) as f64 / step as f64);
        let column = |di: usize, dj: usize| {
            let start = ((j + dj) * SIDE + i + di) * self.levels;
            &self.lattice[start..start + self.levels]
        };
        let corners = [column(0, 0), column(1, 0), column(0, 1), column(1, 1)];
        let point = |k: usize| {
            let row = |a: usize| Distortion::lerp(corners[a][k], corners[a + 1][k], tx);
            Distortion::lerp(row(0), row(2), ty)
        };
        let mut z = range.start;
        // The last stretch's upper end is the next one's lower.
        let mut known: Option<(usize, Distortion)> = None;
        while z < range.end {
            // A stretch between two lattice heights, all rock or all loose.
            let loose = z >= loose_from;
            let k = ((z - self.bottom) / LATTICE) as usize;
            let low = self.bottom + k as i32 * LATTICE;
            let end = (low + LATTICE).min(range.end).min(if loose { i32::MAX } else { loose_from });
            let a = known.filter(|&(at, _)| at == k).map_or_else(|| point(k), |(_, d)| d);
            let b = point(k + 1);
            known = Some((k + 1, b));
            let at = |z: i32| Distortion::lerp(a, b, (z - low) as f64 * (1.0 / LATTICE as f64));
            let (first, last) = (at(z), at(end - 1));
            if loose {
                match settled_between((z, first), (end - 1, last), LATTICE) {
                    Some(sediment) => (z..end).for_each(|_| put(Ground::Loose(sediment))),
                    None => (z..end).for_each(|z| put(s.ground(c, z, at(z), true))),
                }
            } else {
                let body = s.body(c, z, first);
                let stones = (s.stone(body, c, z, first), s.stone(body, c, end - 1, last));
                if !c.unbroken(first, last) || body != s.body(c, end - 1, last) {
                    (z..end).for_each(|z| put(s.ground(c, z, at(z), false)));
                } else if matches!(body, Body::Volcanic | Body::Sediments) {
                    let (from, to) = (Layered::at(body, c, z, first), Layered::at(body, c, end - 1, last));
                    let steps = 1.0 / (end - 1 - z).max(1) as f64;
                    (0..end - z).for_each(|k| {
                        put(Ground::Rock(s.layered(body, Layered::lerp(from, to, k as f64 * steps))));
                    });
                } else if stones.0 == stones.1 && Strata::is_uniform(body, (first, last)) {
                    (z..end).for_each(|_| put(Ground::Rock(stones.0)));
                } else {
                    (z..end).for_each(|z| put(Ground::Rock(s.stone(body, c, z, at(z)))));
                }
            }
            z = end;
        }
    }
}

impl Strata {
    /// What the ground is like at one block of a column whose rock is like `c`, as
    /// [`ChunkStrata::each`] has it: its rock, or `loose` sediment.
    pub fn at(&self, map: &GeologyMap, c: &ColumnStrata, (x, y, z): (i32, i32, i32), loose: bool) -> Ground {
        let corner = |v: i32| v.div_euclid(LATTICE) * LATTICE;
        let share = |v: i32| v.rem_euclid(LATTICE) as f64 / LATTICE as f64;
        let (x0, y0, z0) = (corner(x), corner(y), corner(z));
        let point = |dx: i32, dy: i32, dz: i32| {
            let upright = self.upright(map, (x0 + dx) as f64, (y0 + dy) as f64);
            self.distortion(&upright, (z0 + dz) as f64)
        };
        // (In the same order as for a chunk, so the results are the same to the last bit.)
        let layer = |dz: i32| {
            let row = |dy: i32| Distortion::lerp(point(0, dy, dz), point(LATTICE, dy, dz), share(x));
            Distortion::lerp(row(0), row(LATTICE), share(y))
        };
        self.ground(c, z, Distortion::lerp(layer(0), layer(LATTICE), share(z)), loose)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GenParams;
    use crate::planet::Planet;
    use lambda_world::WorldShape;
    use lambda_world::coords::{MAX_Z, MIN_Z};

    #[test]
    fn stretches_are_as_their_blocks_one_by_one() {
        let params = GenParams { seed: 5, shape: WorldShape::new(128, 64).unwrap() };
        let planet = Planet::simulate(params).unwrap();
        let map = planet.geology();
        let strata = Strata::new(params);
        for (x0, y0) in (0..14).map(|k| (k * 9 * CHUNK_SIZE, (k * 5 % 60 - 30) * CHUNK_SIZE)) {
            let chunk = ChunkStrata::new(&strata, map, (x0, y0), (MIN_Z, MAX_Z));
            let (x, y) = (11, 22);
            let c = strata.column(map, (x0 + x) as f64 + 0.5, (y0 + y) as f64 + 0.5);
            for loose_from in [MIN_Z, MAX_Z] {
                let mut z = MIN_Z;
                chunk.each((x as usize, y as usize), &c, MIN_Z..MAX_Z, loose_from, |ground| {
                    let one = strata.at(map, &c, (x0 + x, y0 + y, z), z >= loose_from);
                    assert_eq!(ground, one, "{x0}, {y0}, {z}");
                    z += 1;
                });
                assert_eq!(z, MAX_Z);
            }
        }
    }
}
