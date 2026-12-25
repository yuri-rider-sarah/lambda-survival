//! Features: things placed on the terrain (trees, later boulders, ore bodies, plants).
//!
//! Each feature type has a grid of cells and its own random stream. A chunk visits every cell
//! near enough to reach it, plans that cell's feature from the cell's random values and the
//! [`Model`] (never from other chunks' blocks), and writes only its own blocks. So a feature
//! crossing chunk borders comes out the same on every side, whichever chunk is generated first.
//!
//! Limits (checked): a cell lies within one chunk (its size divides the chunk size), and a
//! feature reaches less than one chunk beyond its cell. The world upgrade relies on the
//! second (design doc §7).
//!
//! In a world upgrade, a feature is placed only if it also fits the blocks players left
//! ([`PlayerBlocks`]): every block it would write must be replaceable there, and every block
//! it stands on must still be what it needs. All chunks see the same player blocks, so they
//! agree on the decision.

mod tree;

use crate::PlayerBlocks;
use crate::generator::Palette;
use crate::model::Area;
use crate::rng::{Rng, Stream};
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{BlockPos, BlockState, ChunkColumn, LocalPos};

/// One kind of feature.
pub(crate) trait Feature: Send + Sync {
    /// Stable name, which names its random stream: never change it.
    fn id(&self) -> &'static str;

    /// Edge length of the feature's cells, in blocks. Must divide the chunk size.
    fn cell_size(&self) -> i32;

    /// How far, in blocks, the feature may reach beyond its cell horizontally. Must be less than
    /// the chunk size.
    fn reach(&self) -> i32;

    /// Plans the feature of the cell whose minimum corner is `(x, y)` (in the frame of `area`),
    /// if it has one. Positions in the plan are canonical in X.
    fn plan(&self, area: &Area<'_>, palette: &Palette, x: i32, y: i32, rng: &mut Rng) -> Option<Plan>;
}

/// What a planned feature needs from the blocks under it.
#[derive(Copy, Clone, Debug)]
pub(crate) enum Support {
    /// Soil plants can root in.
    Soil,
}

/// A feature instance: the blocks it writes and the blocks it stands on.
#[derive(Default, Debug)]
pub(crate) struct Plan {
    /// Written only where the generated block is replaceable (air, water, tall grass).
    pub blocks: Vec<(BlockPos, BlockState)>,
    pub supports: Vec<(BlockPos, Support)>,
}

/// A feature with its random stream.
pub(crate) struct Placer {
    feature: Box<dyn Feature>,
    stream: Stream,
}

impl Placer {
    fn new(seed: u64, feature: Box<dyn Feature>) -> Self {
        let (cell, reach) = (feature.cell_size(), feature.reach());
        assert!(cell > 0 && CHUNK_SIZE % cell == 0, "{}: cell size must divide the chunk size", feature.id());
        assert!((0..CHUNK_SIZE).contains(&reach), "{}: reach must be less than a chunk", feature.id());
        let stream = Stream::new(seed, &format!("feature/{}", feature.id()));
        Placer { feature, stream }
    }
}

/// All features, in the order they are placed.
pub(crate) fn all(seed: u64) -> Vec<Placer> {
    vec![Placer::new(seed, Box::new(tree::Tree))]
}

/// Maximum horizontal margin (in blocks) any placer's cells can read beyond a chunk's edge.
pub(crate) fn max_margin(placers: &[Placer]) -> i32 {
    placers.iter().map(|p| p.feature.reach() + p.feature.cell_size()).max().unwrap_or(0)
}

/// Places every feature reaching into `col`, reading the terrain model from `area` (which must
/// cover `col` expanded by [`max_margin`]).
pub(crate) fn place(
    col: &mut ChunkColumn,
    placers: &[Placer],
    area: &Area<'_>,
    palette: &Palette,
    player: &dyn PlayerBlocks,
) {
    let shape = area.params().shape;
    let origin = col.pos().origin(0);
    for placer in placers {
        let (cell, reach) = (placer.feature.cell_size(), placer.feature.reach());
        let cells_around = shape.circumference_blocks() / cell;
        let min_cy = shape.min_block_y().div_euclid(cell);
        let max_cy = (shape.max_block_y() - 1).div_euclid(cell);
        let x_range = (origin.x - reach).div_euclid(cell)..=(origin.x + CHUNK_SIZE - 1 + reach).div_euclid(cell);
        let y_range = ((origin.y - reach).div_euclid(cell).max(min_cy))
            ..=((origin.y + CHUNK_SIZE - 1 + reach).div_euclid(cell).min(max_cy));
        // Canonical cell coordinates, deduplicated and in a fixed order so that overlapping
        // features resolve identically in every chunk (even across the seam on small worlds).
        let mut cells: Vec<(i32, i32)> =
            y_range.flat_map(|cy| x_range.clone().map(move |cx| (cy, cx.rem_euclid(cells_around)))).collect();
        cells.sort_unstable();
        cells.dedup();
        for (cy, cx) in cells {
            // Map canonical cell X into the unwrapped frame around `origin.x` used by `area`.
            let dx_block = shape.delta_block_x(origin.x, cx * cell);
            let (x, y) = (origin.x + dx_block, cy * cell);
            let mut rng = placer.stream.rng2(cx as i64, cy as i64);
            let Some(plan) = placer.feature.plan(area, palette, x, y, &mut rng) else { continue };
            debug_assert!(
                plan.blocks.iter().map(|(p, _)| *p).chain(plan.supports.iter().map(|(p, _)| *p)).all(|p| {
                    let canonical_x = shape.wrap_block_x(p.x);
                    let dx = shape.delta_block_x(cx * cell, p.x);
                    p.x == canonical_x
                        && (-reach..cell + reach).contains(&dx)
                        && (y - reach..y + cell + reach).contains(&p.y)
                }),
                "{} reaches beyond its limit or emitted non-canonical X",
                placer.feature.id()
            );
            if !fits(&plan, palette, player) {
                continue;
            }
            for &(p, state) in &plan.blocks {
                let (dx, dy) = (shape.delta_block_x(origin.x, p.x), p.y - origin.y);
                if !(0..CHUNK_SIZE).contains(&dx) || !(0..CHUNK_SIZE).contains(&dy) || !(MIN_Z..MAX_Z).contains(&p.z) {
                    continue;
                }
                let local = LocalPos::new(dx as u8, dy as u8, p.z);
                if palette.is_replaceable(col.get(local)) {
                    col.set_natural(local, state);
                }
            }
        }
    }
}

/// Whether a plan fits the blocks players left.
fn fits(plan: &Plan, palette: &Palette, player: &dyn PlayerBlocks) -> bool {
    plan.blocks.iter().all(|&(p, _)| player.get(p).is_none_or(|s| palette.is_replaceable(s)))
        && plan.supports.iter().all(|&(p, support)| player.get(p).is_none_or(|s| palette.supports(support, s)))
}
