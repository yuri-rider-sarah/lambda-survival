//! Plates, their motions, and what each stretch of boundary between them does.

use super::super::grid::Grid;
use super::crust::{Crust, GROWTH_SPEED, seed_cell};
use crate::rng::Stream;

/// Average area of a plate, in blocks². The default world has about 60 (Earth has about 15).
const PLATE_AREA: f64 = 6_000.0 * 6_000.0;
/// Attempts to seed an oceanic plate in the ocean.
const PLATE_SEED_TRIES: u32 = 20;
/// How much irregularity bends plate boundaries.
const PLATE_ROUGHNESS: f64 = 2.0;
/// Plate speeds, in cm/yr (Earth's range).
const PLATE_SPEED: (f64, f64) = (1.0, 8.0);
/// Continental plates are slower: a plate's speed is reduced by this share of its
/// continental fraction.
const CONTINENTAL_DRAG: f64 = 0.6;
/// Radius over which a boundary's direction is measured, in blocks.
const NORMAL_RADIUS: f64 = 200.0;
/// Plates closing or opening slower than this (cm/yr) slide past each other (transform).
const TRANSFORM_RATE: f64 = 0.8;
/// Share of subduction zones whose trench retreats (rolls back), stretching the overriding
/// plate behind its arc into a back-arc basin (the Sea of Japan, the Philippine Sea).
const BACKARC_SHARE: f64 = 0.5;
/// Convergence or divergence rate (cm/yr) at which a boundary builds half its full relief.
const HALF_RATE: f64 = 3.0;

/// The plates and their motions.
pub(super) struct Plates {
    pub plate: Vec<u32>,
    /// Velocity of each plate, in cm/yr (east, north).
    pub velocity: Vec<(f64, f64)>,
    /// Which plate of a pair of oceanic plates subducts under the other: the one with the
    /// lower rank.
    rank: Vec<u64>,
}

impl Plates {
    /// `roughness`: noise (about −1 to 1) that bends the boundaries.
    pub fn new(grid: &Grid, stream: &Stream, roughness: &[f32], crust: &Crust) -> Self {
        // A plate for each continent, carrying it (boundaries mostly run through the oceans
        // and along margins, as on Earth), and the rest seeded in the oceans.
        let area = grid.len() as f64 * grid.area();
        let count = (area / PLATE_AREA).round().max(crust.centres.len() as f64) as u32;
        let mut seeds: Vec<(usize, u32)> = crust.centres.iter().enumerate().map(|(k, &c)| (c, k as u32)).collect();
        let mut speeds = Vec::new();
        for k in 0..count {
            let mut rng = stream.child("plate").rng2(k as i64, 0);
            if k as usize >= seeds.len() {
                let ocean = (0..PLATE_SEED_TRIES).map(|_| seed_cell(grid, &mut rng)).find(|&c| !crust.continental[c]);
                seeds.push((ocean.unwrap_or_else(|| seed_cell(grid, &mut rng)), k));
            }
            speeds.push(GROWTH_SPEED.0 + rng.unit() * (GROWTH_SPEED.1 - GROWTH_SPEED.0));
        }
        let g = grid.grow(seeds, f32::INFINITY, usize::MAX, |n, p| {
            (libm::exp(PLATE_ROUGHNESS * roughness[n] as f64) / speeds[p as usize]) as f32
        });
        let mut cells = vec![0usize; count as usize];
        let mut continental = vec![0usize; count as usize];
        for (i, &p) in g.region.iter().enumerate() {
            cells[p as usize] += 1;
            continental[p as usize] += crust.continental[i] as usize;
        }
        let (velocity, rank) = (0..count as usize)
            .map(|k| {
                let mut rng = stream.child("plate motion").rng2(k as i64, 0);
                let share = continental[k] as f64 / cells[k].max(1) as f64;
                let speed =
                    (PLATE_SPEED.0 + rng.unit() * (PLATE_SPEED.1 - PLATE_SPEED.0)) * (1.0 - CONTINENTAL_DRAG * share);
                let angle = rng.unit() * std::f64::consts::TAU;
                ((speed * libm::cos(angle), speed * libm::sin(angle)), rng.next_u64())
            })
            .unzip();
        Plates { plate: g.region, velocity, rank }
    }
}

/// Boundary cells by what they build, each with the strength of its process (0–1, from the
/// rate). Each side of a boundary has its own cells.
#[derive(Default)]
pub(super) struct Boundaries {
    pub collision: Vec<(usize, f32)>,
    /// On the overriding plate of a subduction zone.
    pub arc: Vec<(usize, f32)>,
    /// For each of `arc`'s cells, whether its trench retreats, opening a back-arc basin.
    pub backarc: Vec<bool>,
    /// On the subducting plate.
    pub trench: Vec<(usize, f32)>,
    pub rift: Vec<(usize, f32)>,
    /// Spreading ridges, with the half-spreading rate in cm/yr (not a strength).
    pub ridge: Vec<(usize, f32)>,
}

pub(super) fn boundaries(grid: &Grid, stream: &Stream, crust: &Crust, plates: &Plates) -> Boundaries {
    let rollback = stream.child("rollback");
    let mut b = Boundaries::default();
    let r = (NORMAL_RADIUS / grid.cell).round().max(1.0) as i32;
    for i in 0..grid.len() {
        let a = plates.plate[i];
        let Some(other) = grid.neighbours(i).map(|(_, n)| plates.plate[n]).find(|&p| p != a) else { continue };
        // The boundary's normal, towards the other plate, and the crust beyond it.
        let (mut nx, mut ny, mut cont, mut count) = (0.0, 0.0, 0, 0);
        for dy in -r..=r {
            for dx in -r..=r {
                if let Some(k) = grid.offset(i, dx, dy)
                    && plates.plate[k] == other
                {
                    let len = libm::sqrt((dx * dx + dy * dy) as f64);
                    nx += dx as f64 / len;
                    ny += dy as f64 / len;
                    cont += crust.continental[k] as usize;
                    count += 1;
                }
            }
        }
        let len = libm::sqrt(nx * nx + ny * ny);
        if len == 0.0 {
            continue;
        }
        let (va, vb) = (plates.velocity[a as usize], plates.velocity[other as usize]);
        let closing = ((va.0 - vb.0) * nx + (va.1 - vb.1) * ny) / len;
        let strength = (closing.abs() / (closing.abs() + HALF_RATE)) as f32;
        let (own, beyond) = (crust.continental[i], cont * 2 > count);
        if closing > TRANSFORM_RATE {
            let subducts = match (own, beyond) {
                (true, true) => {
                    b.collision.push((i, strength));
                    continue;
                }
                (false, true) => true,
                (true, false) => false,
                (false, false) => plates.rank[a as usize] < plates.rank[other as usize],
            };
            if subducts {
                b.trench.push((i, strength));
            } else {
                b.arc.push((i, strength));
                let mut rng = rollback.rng2(a as i64, other as i64);
                b.backarc.push(rng.chance(BACKARC_SHARE));
            }
        } else if closing < -TRANSFORM_RATE {
            if own {
                b.rift.push((i, strength));
            } else {
                b.ridge.push((i, (-closing / 2.0) as f32));
            }
        }
    }
    b
}
