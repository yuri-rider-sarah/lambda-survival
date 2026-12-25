//! The planet's geology: what the crust is built of, as quantities that vary smoothly (chunk
//! generation works out the rock at any place from them, `model::strata`).
//!
//! The crust is described by its history. Sediments covered a basement; mountain belts folded
//! both and raised them; granite rose into them; volcanoes piled up on top; erosion cut into
//! it all, and decides what shows. So thicknesses thin out to nothing rather than end, and
//! contacts between rocks slope.
//!
//! Kept on the tectonic grid: these are structures of hundreds of blocks.

use super::Rock;
use super::grid::Grid;
use crate::math::{catmull_rom, smoothstep};

/// Quantities per cell.
const FIELDS: usize = 9;
/// Stored units of the quantities, in the order of [`Geology`]'s fields.
const UNITS: [f32; FIELDS] = [0.25, 0.25, 0.001, 0.25, 0.25, 0.25, 0.25, 0.001, 0.001];

/// Folded rock buried deeper than this (blocks) under the crust's original surface is wholly
/// recrystallised to schist (see [`Geology::grade`]).
const BURIAL_SCALE: f64 = 1000.0;
/// Grade from which the exposed rock makes a metamorphic province.
const METAMORPHIC_GRADE: f64 = 0.6;
/// Folding from which sediments make a fold belt.
const FOLDED: f64 = 0.25;
/// Thickness of sediments that makes a basin rather than a platform, in blocks.
const BASIN_COVER: f64 = 330.0;

/// The geology at a place. Heights are in blocks above sea level.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub(crate) struct Geology {
    /// Where the crust's original surface would stand had nothing been eroded: the sediments'
    /// top. What is buried under it by how much decides metamorphism.
    pub surface: f64,
    /// Thickness of the sediments under it, over the basement.
    pub cover: f64,
    /// How strongly mountain building folded the rock (0–1).
    pub folding: f64,
    /// Distance from the axis of the nearest mountain belt, young or old, negative on one side
    /// of it: folds run along it.
    pub across: f64,
    /// The surface the volcanoes built, before erosion cut valleys into it.
    pub volcanic_top: f64,
    /// Rock above this is volcanic.
    pub volcanic_base: f64,
    /// Rock below this is granite that rose into the older rocks.
    pub granite_roof: f64,
    /// How much the volcanoes' lava is basalt (hotspots, rifts) rather than andesite (arcs), 0–1.
    pub mafic: f64,
    /// How much the crust is oceanic (0–1): basalt under everything else.
    pub oceanic: f64,
}

impl Geology {
    fn from_array(v: [f64; FIELDS]) -> Self {
        let [surface, cover, folding, across, volcanic_top, volcanic_base, granite_roof, mafic, oceanic] = v;
        Geology { surface, cover, folding, across, volcanic_top, volcanic_base, granite_roof, mafic, oceanic }
    }

    fn to_array(self) -> [f64; FIELDS] {
        let Geology { surface, cover, folding, across, volcanic_top, volcanic_base, granite_roof, mafic, oceanic } =
            self;
        [surface, cover, folding, across, volcanic_top, volcanic_base, granite_roof, mafic, oceanic]
    }

    /// How far mountain building changed rock at height `z`: 0 not at all; from about 0.45
    /// shale is slate, from 0.8 schist.
    pub fn grade(&self, z: f64) -> f64 {
        self.folding * (self.surface - z) / BURIAL_SCALE
    }

    /// The rock province where ground at height `z` cuts into it. `built` is what tectonics
    /// built there, which tells apart kinds the geology doesn't.
    fn province(&self, z: f64, built: Rock) -> Rock {
        if z > self.volcanic_base {
            return match built {
                Rock::Rift | Rock::Basalt | Rock::Volcanic => built,
                _ if self.mafic > 0.5 => Rock::Basalt,
                _ => Rock::Volcanic,
            };
        }
        if self.oceanic > 0.5 {
            return Rock::OceanCrust;
        }
        if z < self.granite_roof {
            return Rock::Granite;
        }
        let metamorphic = if built == Rock::OldOrogen { Rock::OldOrogen } else { Rock::Metamorphic };
        if self.surface - z > self.cover {
            if self.folding > FOLDED { metamorphic } else { Rock::Shield }
        } else if self.grade(z) > METAMORPHIC_GRADE {
            metamorphic
        } else if self.folding > FOLDED {
            Rock::FoldBelt
        } else if self.cover > BASIN_COVER {
            Rock::Basin
        } else {
            Rock::Platform
        }
    }
}

/// What tectonics knows of the geology, per cell of its grid (heights and thicknesses in
/// blocks).
#[derive(Copy, Clone, Debug, Default)]
pub(super) struct Structure {
    /// See [`Geology`].
    pub surface: f32,
    pub cover: f32,
    pub folding: f32,
    pub across: f32,
    pub mafic: f32,
    pub oceanic: f32,
    /// The level of the land the volcanoes stand on.
    pub footing: f32,
    /// Thickness of the volcanic rock piled on it.
    pub volcanic: f32,
    /// How far the granite's roof stands above (below, if negative) the ground's average level.
    pub granite: f32,
}

/// Where there are no volcanoes, volcanic rock would start this far above the land (blocks), and
/// it comes down by this much per block of lava: a pile thinner than their ratio is taken to
/// be eroded away.
const NO_LAVA: f32 = 200.0;
const LAVA_REACH: f32 = 12.0;
/// Volcanoes have roots this deep (blocks) in the land they stand on, and this share of their
/// height more.
const VOLCANIC_ROOTS: f32 = 100.0;
const VOLCANIC_SINKING: f32 = 0.2;

/// The planet's geology, on the tectonic grid, as stored: fixed-point numbers.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct GeologyMap {
    grid: Grid,
    cells: Vec<[i16; FIELDS]>,
}

impl GeologyMap {
    /// Puts together the geology once erosion is done: `ground` is the eroded ground (m) on the
    /// planet's grid `fine`.
    pub fn new(grid: Grid, structure: &[Structure], fine: &Grid, ground: &[f32]) -> Self {
        // The ground's average level, and the envelope of its ridges: the surface valleys were
        // cut into.
        let per = (grid.cell / fine.cell).round().max(1.0) as i32;
        let (mean, highest): (Vec<f32>, Vec<f32>) = grid
            .field(|i| {
                let centre = fine.at(grid.center(i));
                let (mut sum, mut count, mut top) = (0.0, 0, f32::MIN);
                for dy in -per..=per {
                    for dx in -per..=per {
                        if let Some(n) = fine.offset(centre, dx, dy) {
                            sum += ground[n];
                            count += 1;
                            top = top.max(ground[n]);
                        }
                    }
                }
                (sum / count as f32, top)
            })
            .into_iter()
            .unzip();
        let mean = grid.smooth(&mean, 2.0 * grid.cell, |_| true);
        let envelope = grid.smooth(&highest, grid.cell, |_| true);
        let cells = grid.field(|i| {
            let s = &structure[i];
            let reach = (LAVA_REACH * s.volcanic).min(NO_LAVA + VOLCANIC_ROOTS + VOLCANIC_SINKING * s.volcanic);
            let g = Geology {
                surface: s.surface as f64,
                cover: s.cover as f64,
                folding: s.folding as f64,
                across: s.across as f64,
                volcanic_top: envelope[i] as f64,
                volcanic_base: (s.footing + NO_LAVA - reach) as f64,
                granite_roof: (mean[i] + s.granite) as f64,
                mafic: s.mafic as f64,
                oceanic: s.oceanic as f64,
            };
            let v = g.to_array();
            std::array::from_fn(|k| (v[k] / UNITS[k] as f64).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16)
        });
        GeologyMap { grid, cells }
    }

    /// The geology at a position (blocks), interpolated smoothly.
    pub fn at(&self, x: f64, y: f64) -> Geology {
        let g = &self.grid;
        let fx = x / g.cell - 0.5;
        let fy = (y - g.shape.min_block_y() as f64) / g.cell - 0.5;
        let (x0, y0) = (fx.floor(), fy.floor());
        let weights = |t: f64| -> [f64; 4] {
            std::array::from_fn(|k| catmull_rom(std::array::from_fn(|j| (j == k) as u8 as f64), t))
        };
        let (wx, wy) = (weights(fx - x0), weights(fy - y0));
        let mut v = [0.0; FIELDS];
        for (j, wy) in wy.iter().enumerate() {
            let row = (y0 as i64 + j as i64 - 1).clamp(0, g.h as i64 - 1) as usize * g.w;
            for (i, wx) in wx.iter().enumerate() {
                let c = &self.cells[row + (x0 as i64 + i as i64 - 1).rem_euclid(g.w as i64) as usize];
                let w = wx * wy;
                for (v, &c) in v.iter_mut().zip(c) {
                    *v += w * c as f64;
                }
            }
        }
        Geology::from_array(std::array::from_fn(|k| v[k] * UNITS[k] as f64))
    }

    /// The rock province of each cell of the planet's grid: what its bedrock's surface, `ground`,
    /// is cut into.
    /// `built` is what tectonics built there.
    pub fn provinces(&self, fine: &Grid, ground: &[f32], built: &[Rock]) -> Vec<Rock> {
        fine.field(|i| {
            let (x, y) = fine.center(i);
            self.at(x, y).province(ground[i] as f64, built[i])
        })
    }

    /// Bytes of the stored map of a grid of `cells` cells.
    pub const fn stored_len(cells: usize) -> Option<usize> {
        cells.checked_mul(2 * FIELDS)
    }

    /// The stored numbers, one quantity after the other (which compresses best).
    pub fn values(&self) -> impl Iterator<Item = i16> + '_ {
        (0..FIELDS).flat_map(|k| self.cells.iter().map(move |c| c[k]))
    }

    /// The map from its stored numbers, if there are as many as `grid` needs.
    pub fn from_values(grid: Grid, values: &[i16]) -> Option<Self> {
        let n = grid.len();
        (values.len() == n * FIELDS)
            .then(|| GeologyMap { grid, cells: (0..n).map(|i| std::array::from_fn(|k| values[k * n + i])).collect() })
    }
}

/// How much of the way from `a` to `b` a value is, eased at both ends.
pub(super) fn between(a: f32, b: f32, v: f32) -> f32 {
    smoothstep(((v - a) / (b - a)) as f64) as f32
}
