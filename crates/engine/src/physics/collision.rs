//! Moving boxes against solid blocks, and queries over the blocks a box overlaps.

use super::{BlockSource, Body};
use glam::DVec3;
use lambda_world::{BlockPos, BlockRegistry, BlockState};

/// Bisection steps when finding how far a body can move before losing support (each halves
/// the uncertainty).
const SUPPORT_SEARCH_STEPS: u32 = 12;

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
    // Cells overlapped by the box swept along the axis.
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
        if delta > 0.0 && c[axis] >= max[axis] - SKIN {
            allowed = allowed.min((c[axis] - max[axis] - SKIN).max(0.0));
        } else if delta < 0.0 && c[axis] + 1.0 <= min[axis] + SKIN {
            allowed = allowed.max((c[axis] + 1.0 - min[axis] + SKIN).min(0.0));
        }
    });
    allowed
}

/// Whether any block overlapping the box `min..max` satisfies `pred`.
pub(super) fn any_cell(
    min: DVec3,
    max: DVec3,
    world: &impl BlockSource,
    pred: impl Fn(Option<BlockState>) -> bool,
) -> bool {
    let mut found = false;
    for_each_cell(min, max, |cell| found |= pred(world.block_at(cell)));
    found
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
/// within `max_drop` under it (so it doesn't walk off an edge). Assumes it has ground now.
pub(super) fn keep_supported(
    body: &Body,
    axis: usize,
    delta: f64,
    max_drop: f64,
    world: &impl BlockSource,
    blocks: &BlockRegistry,
) -> f64 {
    let supported = |d: f64| {
        let mut moved = *body;
        moved.pos[axis] += d;
        sweep(&moved, 2, -max_drop, world, blocks) > -max_drop
    };
    if delta == 0.0 || supported(delta) {
        return delta;
    }
    // Bisect on the fraction of the move: `lo` keeps support, `hi` doesn't.
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..SUPPORT_SEARCH_STEPS {
        let mid = (lo + hi) / 2.0;
        if supported(delta * mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    delta * lo
}
