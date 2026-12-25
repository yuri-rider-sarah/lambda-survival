//! Volcanoes: the cones of volcanic arcs, and chains of shield volcanoes over hotspots.
//!
//! A volcanic arc is a row of separate volcanoes above a subducting plate, not a continuous
//! ridge: where it rises from the sea, it is a chain of islands. A hotspot stays put while the
//! plate moves over it, so it leaves a chain of volcanoes, older and lower (sunk and worn)
//! along the plate's motion: a tall volcanic island over the hotspot, smaller islands, then
//! seamounts. On a continent it builds a volcanic field instead.
//!
//! Volcanoes are a few kilometres across, landforms at their own scale (not shrunk with the
//! planet), and are added to the crust's level at the finest grid's resolution.

use super::super::Rock;
use super::super::grid::Grid;
use super::plates::Plates;
use crate::rng::Stream;

/// Spacing of arc volcanoes along the arc, on average, in blocks.
const ARC_SPACING: f64 = 900.0;
/// Height of an arc volcano (stratovolcano) above the ground around it, at the fastest
/// subduction, in metres.
const ARC_HEIGHT: f32 = 550.0;
/// Radius of an arc volcano's base, in blocks.
const ARC_RADIUS: f32 = 700.0;
/// Arc volcanoes rise where the arc's own profile is above this share of its crest's.
const ARC_BAND: f32 = 0.6;
/// Average area of the world per hotspot, in blocks² (Earth has about 40; the default world,
/// with four times Earth's plates, about 40 too: hotspots' chains are long).
const HOTSPOT_AREA: f64 = 7_500.0 * 7_500.0;
/// Volcanoes in a hotspot chain: the fewest and the most.
const HOTSPOT_CHAIN: (u32, u32) = (3, 7);
/// Height of the volcano over a hotspot (a shield volcano) above the ocean floor, in metres.
const HOTSPOT_HEIGHT: f32 = 600.0;
/// Each older volcano of a chain is lower by this factor (subsidence and erosion).
const HOTSPOT_DECAY: f32 = 0.6;
/// Radius of a shield volcano's base, in blocks.
const HOTSPOT_RADIUS: f32 = 850.0;
/// On continental crust a hotspot builds a field of smaller volcanoes: their height and radius
/// are this share of an oceanic one's.
const CONTINENTAL_HOTSPOT: f32 = 0.5;
/// Spacing of the volcanoes of a hotspot chain at a plate speed of 5 cm/yr, in blocks
/// (closer on slower plates).
const HOTSPOT_SPACING: f64 = 1200.0;
/// Range of the random factor on volcanoes' heights, and on their radii.
const HEIGHT_VARIATION: (f32, f32) = (0.6, 1.2);
const RADIUS_VARIATION: (f32, f32) = (0.8, 1.25);
/// A shield volcano's rift zones (lines along which it erupts from its flanks) stretch it into
/// ridges: their number (the fewest and the most), how far they reach (a share of the
/// radius) and how narrow they are (a power of the cosine of the angle off them).
const RIFT_ZONES: (u32, u32) = (2, 3);
const RIFT_REACH: f32 = 0.7;
/// Rock is volcanic where a volcano's profile is above this share of its summit's.
const VOLCANIC_SHARE: f32 = 0.3;

#[derive(Copy, Clone, Debug)]
enum Kind {
    /// Steep and concave: an arc's stratovolcano.
    Strato,
    /// Broad, with ridges along its rift zones (directions, in radians): a hotspot's shield
    /// volcano (basalt).
    Shield([f32; RIFT_ZONES.1 as usize], u32),
}

#[derive(Copy, Clone, Debug)]
pub(super) struct Volcano {
    /// Position of the summit, in blocks.
    x: f64,
    y: f64,
    /// Height above the ground around, in metres.
    height: f32,
    /// Radius of the base, in blocks.
    radius: f32,
    kind: Kind,
    /// How basaltic its lava is (0–1).
    mafic: f32,
}

impl Volcano {
    /// Share of the summit's height at an offset from it (blocks).
    fn profile(&self, dx: f64, dy: f64) -> f32 {
        let mut s = (libm::sqrt(dx * dx + dy * dy) / self.radius as f64) as f32;
        if let Kind::Shield(zones, count) = self.kind {
            // Rift zones reach further.
            let angle = libm::atan2(dy, dx) as f32;
            let stretch: f32 = zones[..count as usize]
                .iter()
                .map(|&z| {
                    let c = libm::cosf(angle - z).max(0.0);
                    let c2 = c * c;
                    c2 * c2 * c2
                })
                .sum();
            s /= 1.0 + RIFT_REACH * stretch.min(1.0);
        }
        if s >= 1.0 { 0.0 } else { (1.0 - s) * (1.0 - s) }
    }
}

/// The arcs' volcanoes: random places a jittered lattice apart, kept where they fall on the
/// crest of an arc. `arc` is each cell's arc profile (a share of the crest's height, 0–1)
/// and the subduction's strength; `mafic`, how basaltic an arc's lava is in a cell.
pub(super) fn arcs(grid: &Grid, stream: &Stream, arc: &[(f32, f32)], mafic: impl Fn(usize) -> f32) -> Vec<Volcano> {
    let stream = stream.child("arc volcanoes");
    let mut out = Vec::new();
    lattice(grid, ARC_SPACING, |i, j, x, y, sx| {
        let mut rng = stream.rng2(i, j);
        let (x, y) = (x + rng.unit() * sx, y + rng.unit() * ARC_SPACING);
        if y >= grid.shape.max_block_y() as f64 {
            return;
        }
        let (profile, strength) = arc[grid.at((x, y))];
        if profile > ARC_BAND {
            out.push(Volcano {
                x,
                y,
                height: ARC_HEIGHT * strength * vary(&mut rng, HEIGHT_VARIATION),
                radius: ARC_RADIUS * vary(&mut rng, RADIUS_VARIATION),
                kind: Kind::Strato,
                mafic: mafic(grid.at((x, y))),
            });
        }
    });
    out
}

/// Hotspots, each with its chain of volcanoes along its plate's motion.
pub(super) fn hotspots(grid: &Grid, stream: &Stream, plates: &Plates, continental: &[bool]) -> Vec<Volcano> {
    let stream = stream.child("hotspots");
    let area = grid.len() as f64 * grid.area();
    let count = (area / HOTSPOT_AREA).round() as u32;
    let (circumference, span) = (grid.shape.circumference_blocks() as f64, grid.h as f64 * grid.cell);
    let mut out = Vec::new();
    for k in 0..count {
        let mut rng = stream.rng2(k as i64, 0);
        let (x, y) = (rng.unit() * circumference, grid.shape.min_block_y() as f64 + (0.1 + 0.8 * rng.unit()) * span);
        let plate = plates.plate[grid.at((x, y))];
        let (vx, vy) = plates.velocity[plate as usize];
        let speed = libm::sqrt(vx * vx + vy * vy).max(1e-6);
        let spacing = HOTSPOT_SPACING * (speed / 5.0).clamp(0.4, 1.6);
        let chain = HOTSPOT_CHAIN.0 + rng.below(HOTSPOT_CHAIN.1 - HOTSPOT_CHAIN.0 + 1);
        let mut height = HOTSPOT_HEIGHT * vary(&mut rng, HEIGHT_VARIATION);
        for v in 0..chain {
            // Older volcanoes have moved on with the plate.
            let along = v as f64 * spacing * (0.85 + 0.3 * rng.unit());
            let (cx, cy) = (x + vx / speed * along, y + vy / speed * along);
            if cy.abs() >= grid.shape.max_block_y() as f64 || plates.plate[grid.at((cx, cy))] != plate {
                break;
            }
            let size = if continental[grid.at((cx, cy))] { CONTINENTAL_HOTSPOT } else { 1.0 };
            let count = RIFT_ZONES.0 + rng.below(RIFT_ZONES.1 - RIFT_ZONES.0 + 1);
            let first = rng.unit() as f32 * std::f32::consts::TAU;
            // Spread around the summit, unevenly.
            let zones = std::array::from_fn(|k| {
                first + k as f32 * std::f32::consts::TAU / count as f32 + (rng.unit() as f32 - 0.5)
            });
            out.push(Volcano {
                x: cx,
                y: cy,
                height: height * size,
                radius: HOTSPOT_RADIUS * size * vary(&mut rng, RADIUS_VARIATION),
                kind: Kind::Shield(zones, count),
                mafic: 1.0,
            });
            height *= HOTSPOT_DECAY;
        }
    }
    out
}

/// Adds the volcanoes to the crust's `level` (m) of `grid`'s cells, and sets their rock.
pub(super) fn build(grid: &Grid, volcanoes: &[Volcano], level: &mut [f32], rock: &mut [Rock]) {
    each_cell(grid, volcanoes, |i, v, p| {
        level[i] += v.height * p;
        if p > VOLCANIC_SHARE {
            rock[i] = match v.kind {
                Kind::Strato => Rock::Volcanic,
                Kind::Shield(..) => Rock::Basalt,
            };
        }
    });
}

/// What volcanoes piled up in a cell.
#[derive(Copy, Clone, Default)]
pub(super) struct Heap {
    /// How high (m), and how much of that is basalt.
    pub height: f32,
    pub basalt: f32,
    /// How near its volcano's summit it is (the one it is nearest, for its size): the share of
    /// the summit's height there; and the way from the summit, in blocks.
    pub nearness: f32,
    pub from_summit: [f32; 2],
}

pub(super) fn piles(grid: &Grid, volcanoes: &[Volcano]) -> Vec<Heap> {
    let mut out = vec![Heap::default(); grid.len()];
    each_cell(grid, volcanoes, |i, v, p| {
        let heap = &mut out[i];
        heap.height += v.height * p;
        heap.basalt += v.height * p * v.mafic;
        if p > heap.nearness {
            let (x, y) = grid.center(i);
            heap.nearness = p;
            heap.from_summit = [grid.shape.delta_x_f64(v.x, x) as f32, (y - v.y) as f32];
        }
    });
    out
}

/// Calls `f` with every cell a volcano covers, the volcano, and the share of its height there.
fn each_cell(grid: &Grid, volcanoes: &[Volcano], mut f: impl FnMut(usize, &Volcano, f32)) {
    for v in volcanoes {
        // The farthest a rift zone reaches.
        let r = v.radius as f64 * (1.0 + RIFT_REACH as f64);
        let x0 = ((v.x - r) / grid.cell).floor() as i64;
        let x1 = (((v.x + r) / grid.cell).ceil() as i64).min(x0 + grid.w as i64 - 1);
        let south = grid.shape.min_block_y() as f64;
        let y0 = (((v.y - r - south) / grid.cell).floor() as i64).max(0);
        let y1 = (((v.y + r - south) / grid.cell).ceil() as i64).min(grid.h as i64 - 1);
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                let i = grid.index(cx.rem_euclid(grid.w as i64) as usize, cy as usize);
                let (x, y) = grid.center(i);
                let p = v.profile(grid.shape.delta_x_f64(v.x, x), y - v.y);
                if p > 0.0 {
                    f(i, v, p);
                }
            }
        }
    }
}

/// Calls `f` with each cell of a lattice of about `spacing` blocks over the world (fitting
/// whole cells around it), with its indices, south-west corner, and east–west cell width.
fn lattice(grid: &Grid, spacing: f64, mut f: impl FnMut(i64, i64, f64, f64, f64)) {
    let circumference = grid.shape.circumference_blocks() as f64;
    let across = (circumference / spacing).round().max(1.0) as i64;
    let sx = circumference / across as f64;
    let south = grid.shape.min_block_y() as f64;
    let rows = ((grid.h as f64 * grid.cell) / spacing).ceil() as i64;
    for j in 0..rows {
        for i in 0..across {
            f(i, j, i as f64 * sx, south + j as f64 * spacing, sx);
        }
    }
}

fn vary(rng: &mut crate::rng::Rng, (a, b): (f32, f32)) -> f32 {
    a + rng.unit() as f32 * (b - a)
}
