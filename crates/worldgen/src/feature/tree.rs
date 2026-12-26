//! Trees. Placeholder until milestone 6d (species by climate).

use super::{Feature, Plan, Support};
use crate::caves;
use crate::generator::Palette;
use crate::model::{Area, Material};
use crate::rng::Rng;
use lambda_world::BlockPos;
use lambda_world::coords::MAX_Z;

/// Edge length of a tree's cell, in blocks: at most one tree per cell.
const CELL: i32 = 8;
/// Trunks stand at least this far inside their cell, so neighbouring crowns don't touch.
const INSET: i32 = 2;
/// Radius of the crown's lower layers, in blocks.
const CROWN_RADIUS: i32 = 2;
/// Chance that a cell has a tree.
const DENSITY: f64 = 0.12;
/// Chance that each corner of a lower crown layer has a leaf, so crowns aren't square.
const CORNER_LEAF_CHANCE: f64 = 0.5;
/// Shortest trunk, in blocks, and how many more it may have.
const TRUNK_MIN: i32 = 4;
const TRUNK_EXTRA: u32 = 3;

pub(super) struct Tree;

impl Feature for Tree {
    fn id(&self) -> &'static str {
        "tree"
    }

    fn cell_size(&self) -> i32 {
        CELL
    }

    fn reach(&self) -> i32 {
        (CROWN_RADIUS - INSET).max(0)
    }

    fn plan(&self, area: &Area<'_>, palette: &Palette, x: i32, y: i32, rng: &mut Rng) -> Option<Plan> {
        if !rng.chance(DENSITY) {
            return None;
        }
        let span = (CELL - 2 * INSET) as u32;
        let ax = x + INSET + rng.below(span) as i32;
        let ay = y + INSET + rng.below(span) as i32;
        let column = area.column(ax, ay);
        let h = column.ground;
        let trunk = TRUNK_MIN + rng.below(TRUNK_EXTRA) as i32;
        // (Soil is dry ground's: never under water or on a beach.)
        let rooted = column.cover().material == Material::Soil;
        if column.polar || !rooted || column.alpine || h + trunk + 2 >= MAX_Z {
            return None;
        }
        // Not over a cave's entrance, or on a vein that stands out of the soil.
        if caves::at(area, &column, (ax, ay, h - 1), palette).is_some() {
            return None;
        }
        let shape = area.params().shape;
        let at = |dx: i32, dy: i32, z: i32| shape.canonical_block(BlockPos::new(ax + dx, ay + dy, z));
        let mut plan = Plan::default();
        plan.supports.push((at(0, 0, h - 1), Support::Soil));
        for z in h..h + trunk {
            plan.blocks.push((at(0, 0, z), palette.oak_log));
        }
        let top = h + trunk;
        for z in top - 2..=top {
            let r = if z < top { CROWN_RADIUS } else { 1 };
            for dy in -r..=r {
                for dx in -r..=r {
                    let corner = dx.abs() == r && dy.abs() == r;
                    if (dx, dy) == (0, 0) && z < top || corner && (r == 1 || rng.chance(1.0 - CORNER_LEAF_CHANCE)) {
                        continue;
                    }
                    plan.blocks.push((at(dx, dy, z), palette.oak_leaves));
                }
            }
        }
        Some(plan)
    }
}
