//! Rules for breaking and placing blocks: used for aiming and timing (`player::hands`) and for
//! checking actions (`action`).

use crate::physics::{BlockSource, BodyState, PLAYER_HALF_WIDTH};
use crate::raycast::{RayHit, raycast};
use glam::DVec3;
use lambda_world::ItemStack;
use lambda_world::block::Drops;
use lambda_world::coords::{BlockPos, Face, WorldShape};
use lambda_world::{BlockRegistry, BlockState, BlockTypeId, Content};

/// How far from the eyes a player can break blocks, or place them against blocks (blocks).
pub const REACH: f64 = 4.5;
/// Time to break a block, per unit of its hardness, bare-handed (s). Granite (hardness 2) takes
/// 1.5 s, dirt (0.5) 0.375 s.
pub const BREAK_TIME_PER_HARDNESS: f64 = 0.75;

/// Whether the player can aim at a block (to break it or place against it): anything drawn,
/// except liquids, which rays pass through.
pub fn is_targetable(blocks: &BlockRegistry, state: BlockState) -> bool {
    blocks.is_visible(state) && !blocks.is_liquid(state)
}

/// How long breaking a block takes (s), or `None` if it can't be broken.
pub fn break_time(blocks: &BlockRegistry, state: BlockState) -> Option<f64> {
    let hardness = blocks.def_of(state).hardness;
    (is_targetable(blocks, state) && hardness >= 0.0).then_some(hardness as f64 * BREAK_TIME_PER_HARDNESS)
}

/// The block a player with eyes at `eye`, looking along `dir`, aims at, within [`REACH`].
pub fn target(world: &impl BlockSource, blocks: &BlockRegistry, eye: DVec3, dir: DVec3) -> Option<RayHit> {
    raycast(eye, dir, REACH, |p| world.block_at(p).is_some_and(|s| is_targetable(blocks, s)))
}

/// Whether some point of the block at `pos` is within [`REACH`] of `eye` (with a small
/// tolerance so a hit right at `REACH` from `raycast` never fails due to 1-ULP rounding).
pub fn in_reach(shape: WorldShape, eye: DVec3, pos: BlockPos) -> bool {
    const REACH_EPS: f64 = 1e-6;
    let min = DVec3::new(eye.x + shape.delta_x_f64(eye.x, pos.x as f64), pos.y as f64, pos.z as f64);
    let nearest = eye.clamp(min, min + DVec3::ONE);
    let limit = REACH + REACH_EPS;
    nearest.distance_squared(eye) <= limit * limit
}

/// Where placing `block` against `face` of the block at `target` puts it, and in what state.
/// The target itself is replaced if it is replaceable (tall grass); otherwise the block goes
/// next to it, where it must replace something replaceable (air, water) and lie within the
/// world's height range. Blocks with an `axis` property are turned to the face's axis.
pub fn placement(
    world: &impl BlockSource,
    blocks: &BlockRegistry,
    target: BlockPos,
    face: Face,
    block: BlockTypeId,
) -> Option<(BlockPos, BlockState)> {
    let replaceable = |p| world.block_at(p).is_some_and(|s| blocks.def_of(s).replaceable);
    let pos = if replaceable(target) { target } else { face.neighbor(target) };
    if !pos.z_in_range() || !replaceable(pos) {
        return None;
    }
    let state = blocks.block_type(block).default_state();
    let state = blocks.with_property(state, "axis", ["x", "y", "z"][face.axis()]).unwrap_or(state);
    Some((pos, state))
}

/// Whether a player whose feet are at `feet`, in body state `body`, is in the way of a solid
/// block placed at `pos`.
pub fn body_blocks(shape: WorldShape, feet: DVec3, body: BodyState, pos: BlockPos) -> bool {
    let dx = shape.delta_x_f64(feet.x, pos.x as f64 + 0.5);
    let dy = pos.y as f64 + 0.5 - feet.y;
    let overlap = |d: f64| d.abs() < 0.5 + PLAYER_HALF_WIDTH;
    overlap(dx) && overlap(dy) && (pos.z as f64) < feet.z + body.height() && pos.z as f64 + 1.0 > feet.z
}

/// What breaking a block in `state` gives.
pub fn drops(content: &Content, state: BlockState) -> Option<ItemStack> {
    let block = content.blocks.type_of(state);
    match &content.blocks.block_type(block).def.drops {
        Drops::Nothing => None,
        Drops::Itself => content.items.for_block(block).map(|item| ItemStack::new(item, 1)),
        Drops::Item { item, count } => {
            let item = content.items.by_name(item).expect("drops are checked when content loads");
            (*count > 0).then(|| ItemStack::new(item, (*count).min(u16::MAX as u32) as u16))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct TestWorld(HashMap<BlockPos, BlockState>);

    impl BlockSource for TestWorld {
        fn block_at(&self, p: BlockPos) -> Option<BlockState> {
            Some(self.0.get(&p).copied().unwrap_or(BlockState::AIR))
        }
    }

    #[test]
    fn break_times_and_drops() {
        let content = Content::load_default().unwrap();
        let b = &content.blocks;
        assert_eq!(break_time(b, b.default_state_of("granite")), Some(2.0 * BREAK_TIME_PER_HARDNESS));
        assert_eq!(break_time(b, b.default_state_of("tall_grass")), Some(0.0));
        assert_eq!(break_time(b, b.default_state_of("bedrock")), None);
        assert_eq!(break_time(b, b.default_state_of("water")), None);
        assert_eq!(break_time(b, BlockState::AIR), None);

        let dirt = content.items.by_name("dirt").unwrap();
        assert_eq!(drops(&content, b.default_state_of("dirt")), Some(ItemStack::new(dirt, 1)));
        assert_eq!(drops(&content, b.default_state_of("grass")), Some(ItemStack::new(dirt, 1)));
        assert_eq!(drops(&content, b.default_state_of("glass")), None);
    }

    #[test]
    fn placing_against_faces() {
        let content = Content::load_default().unwrap();
        let b = &content.blocks;
        let stone = b.default_state_of("granite");
        let target = BlockPos::new(0, 0, 0);
        let mut world = TestWorld(HashMap::from([(target, stone)]));
        let log = b.type_by_name("oak_log").unwrap();

        let (pos, state) = placement(&world, b, target, Face::East, log).unwrap();
        assert_eq!(pos, BlockPos::new(1, 0, 0));
        assert_eq!(b.property(state, "axis"), Some("x"));
        let (pos, state) = placement(&world, b, target, Face::Up, log).unwrap();
        assert_eq!((pos, b.property(state, "axis")), (BlockPos::new(0, 0, 1), Some("z")));

        // Tall grass is replaced in place; a solid block in the way blocks placement.
        world.0.insert(BlockPos::new(0, 0, 1), b.default_state_of("tall_grass"));
        assert_eq!(placement(&world, b, BlockPos::new(0, 0, 1), Face::Up, log).unwrap().0, BlockPos::new(0, 0, 1));
        world.0.insert(BlockPos::new(0, 1, 0), stone);
        assert_eq!(placement(&world, b, target, Face::North, log), None);
    }

    #[test]
    fn reach_and_bodies_across_the_seam() {
        let shape = WorldShape::new(4, 4).unwrap();
        let c = shape.circumference_blocks();
        let eye = DVec3::new(0.5, 0.5, 1.6);
        assert!(in_reach(shape, eye, BlockPos::new(c - 4, 0, 1)), "4 blocks west, across the seam");
        assert!(!in_reach(shape, eye, BlockPos::new(c - 6, 0, 1)));
        assert!(in_reach(shape, eye, BlockPos::new(0, 0, -3)));

        let feet = DVec3::new(0.2, 0.5, 0.0);
        assert!(body_blocks(shape, feet, BodyState::Standing, BlockPos::new(c - 1, 0, 1)));
        assert!(!body_blocks(shape, feet, BodyState::Standing, BlockPos::new(0, 0, 2)));
        assert!(!body_blocks(shape, feet, BodyState::Crawling, BlockPos::new(0, 0, 1)));
        assert!(!body_blocks(shape, feet, BodyState::Standing, BlockPos::new(1, 0, 0)));
    }
}
