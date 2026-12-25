//! Moving boxes against solid blocks, and queries over the blocks a box overlaps.

use super::{BlockSource, Body};
use glam::DVec3;
use lambda_world::{BlockPos, BlockRegistry, BlockState};

/// Gap kept between a body and the blocks it touches, so it never ends up inside them through
/// rounding.
const SKIN: f64 = 1e-4;

/// Whether a block blocks movement. Unknown blocks (not loaded) do.
pub(super) fn is_solid(block: Option<BlockState>, blocks: &BlockRegistry) -> bool {
    block.is_none_or(|s| blocks.is_solid(s))
}

/// How far the body can move along `axis` (0 = x, 1 = y, 2 = z), up to `delta`, before it
/// would overlap a solid block.
pub(super) fn sweep(body: &Body, axis: usize, delta: f64, world: &impl BlockSource, blocks: &BlockRegistry) -> f64 {
    sweep_box(body.min(), body.max(), axis, delta, world, blocks)
}

/// How far the box `min..max` can move along `axis`, up to `delta`, before it would overlap a
/// solid block.
pub(super) fn sweep_box(
    min: DVec3,
    max: DVec3,
    axis: usize,
    delta: f64,
    world: &impl BlockSource,
    blocks: &BlockRegistry,
) -> f64 {
    if delta == 0.0 {
        return 0.0;
    }
    let mut lo = min;
    let mut hi = max;
    if delta > 0.0 {
        hi[axis] += delta;
    } else {
        lo[axis] += delta;
    }
    let mut allowed = delta;
    for_each_cell(lo, hi, |cell| {
        if !is_solid(world.block_at(cell), blocks) {
            return;
        }
        let c = [cell.x as f64, cell.y as f64, cell.z as f64];
        // Only cells that overlap the box on the other two axes block it.
        let overlaps = (0..3).filter(|&a| a != axis).all(|a| c[a] < max[a] && c[a] + 1.0 > min[a]);
        if !overlaps {
            return;
        }
        if delta > 0.0 {
            if c[axis] >= max[axis] - SKIN {
                allowed = allowed.min((c[axis] - max[axis] - SKIN).max(0.0));
            } else if c[axis] + 1.0 > max[axis] {
                // Leading face is already embedded deeper than `SKIN`: block moving further in.
                allowed = 0.0;
            }
        } else if c[axis] + 1.0 <= min[axis] + SKIN {
            allowed = allowed.max((c[axis] + 1.0 - min[axis] + SKIN).min(0.0));
        } else if c[axis] < min[axis] {
            allowed = 0.0;
        }
    });
    allowed
}

/// Whether any block overlapping the box `min..max` satisfies `pred` (short-circuiting).
pub(super) fn any_cell(
    min: DVec3,
    max: DVec3,
    world: &impl BlockSource,
    pred: impl Fn(Option<BlockState>) -> bool,
) -> bool {
    let lo = min.floor().as_ivec3();
    let hi = (max - DVec3::splat(1e-9)).floor().as_ivec3();
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                if pred(world.block_at(BlockPos::new(x, y, z))) {
                    return true;
                }
            }
        }
    }
    false
}

/// Calls `f` for every block overlapping the box `lo..hi`.
pub(super) fn for_each_cell(lo: DVec3, hi: DVec3, mut f: impl FnMut(BlockPos)) {
    let lo = lo.floor().as_ivec3();
    // Exclusive upper bound: a box ending exactly on a block boundary doesn't touch that block.
    let hi = (hi - DVec3::splat(1e-9)).floor().as_ivec3();
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                f(BlockPos::new(x, y, z));
            }
        }
    }
}

/// Whether the body overlaps no solid block.
pub(super) fn fits(body: &Body, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    !any_cell(body.min(), body.max(), world, |s| is_solid(s, blocks))
}

/// How much of a horizontal move `delta` along `axis` the body can make while keeping ground
/// within `max_drop` under it (so it doesn't walk off an edge). Computed analytically in O(1)
/// against the supporting unit-cube block edges.
pub(super) fn keep_supported(
    body: &Body,
    axis: usize,
    delta: f64,
    max_drop: f64,
    world: &impl BlockSource,
    blocks: &BlockRegistry,
) -> f64 {
    if delta == 0.0 {
        return 0.0;
    }
    let mut moved = *body;
    moved.pos[axis] += delta;
    if sweep(&moved, 2, -max_drop, world, blocks) > -max_drop {
        return delta;
    }
    // Find the farthest solid supporting cell along the move within `[min.z - max_drop, min.z]`
    // and stop with `SKIN` overlap remaining on that block.
    let min = body.min();
    let max = body.max();
    let mut lo = min;
    let mut hi = max;
    lo.z = min.z - max_drop;
    hi.z = min.z + SKIN;
    if delta > 0.0 {
        hi[axis] += delta;
    } else {
        lo[axis] += delta;
    }
    let mut best = 0.0f64;
    for_each_cell(lo, hi, |cell| {
        if !is_solid(world.block_at(cell), blocks) {
            return;
        }
        let cz = cell.z as f64;
        if cz + 1.0 > min.z + SKIN || cz + 1.0 <= min.z - max_drop {
            return;
        }
        let other = 1 - axis;
        let co = if other == 0 { cell.x as f64 } else { cell.y as f64 };
        if co >= max[other] || co + 1.0 <= min[other] {
            return;
        }
        let ca = if axis == 0 { cell.x as f64 } else { cell.y as f64 };
        if delta > 0.0 {
            let limit = (ca + 1.0 - min[axis] - SKIN).clamp(0.0, delta);
            best = best.max(limit);
        } else {
            let limit = (ca - max[axis] + SKIN).clamp(delta, 0.0);
            best = best.min(limit);
        }
    });
    best
}
