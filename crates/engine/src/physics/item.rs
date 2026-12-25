//! Loose items in the world (dropped or thrown): small boxes that fall, slide to a stop on the
//! ground, and sink slowly through liquids.

use super::collision::{any_cell, is_solid, sweep_box};
use super::{BlockSource, GRAVITY, LIQUID_DRAG, LIQUID_GRAVITY_FACTOR, TERMINAL_VELOCITY};
use glam::DVec3;
use lambda_world::BlockRegistry;

/// Half the edge of a loose item's box (blocks).
pub const ITEM_HALF_SIZE: f64 = 0.125;
/// Coefficient of kinetic friction between an item and the ground: sliding items slow down by
/// this times gravity (about wood on stone).
pub const ITEM_FRICTION: f64 = 0.6;
/// How quickly an item's velocity decays in the air (1/s).
pub const ITEM_AIR_DRAG: f64 = 0.4;
/// Highest an item stuck inside blocks (one placed on it) is lifted to get out (blocks).
const MAX_UNSTICK: i32 = 4;

/// A loose item's box. `pos` is the centre of its bottom face.
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ItemBody {
    pub pos: DVec3,
    pub vel: DVec3,
    /// Resting or sliding on something (set by [`step_item`]).
    pub on_ground: bool,
}

impl ItemBody {
    pub fn new(pos: DVec3, vel: DVec3) -> Self {
        Self { pos, vel, on_ground: false }
    }

    fn min(&self) -> DVec3 {
        self.pos - DVec3::new(ITEM_HALF_SIZE, ITEM_HALF_SIZE, 0.0)
    }

    fn max(&self) -> DVec3 {
        self.pos + DVec3::new(ITEM_HALF_SIZE, ITEM_HALF_SIZE, 2.0 * ITEM_HALF_SIZE)
    }
}

/// Advances a loose item by `dt` seconds.
pub fn step_item(item: &mut ItemBody, dt: f64, world: &impl BlockSource, blocks: &BlockRegistry) {
    let solid = |s| is_solid(s, blocks);
    if any_cell(item.min(), item.max(), world, solid) {
        // A block was put where the item is: lift it onto the first open space within
        // `MAX_UNSTICK` blocks above. If still deeply buried, stay put instead of rocketing up.
        let mut probe = *item;
        for _ in 0..MAX_UNSTICK {
            probe.pos.z = probe.pos.z.floor() + 1.0;
            if !any_cell(probe.min(), probe.max(), world, solid) {
                item.pos.z = probe.pos.z;
                break;
            }
        }
        item.vel = DVec3::ZERO;
        return;
    }

    let in_liquid = any_cell(item.min(), item.max(), world, |s| s.is_some_and(|s| blocks.is_liquid(s)));
    let (gravity, drag) =
        if in_liquid { (GRAVITY * LIQUID_GRAVITY_FACTOR, LIQUID_DRAG) } else { (GRAVITY, ITEM_AIR_DRAG) };
    item.vel.z = (item.vel.z - gravity * dt).max(-TERMINAL_VELOCITY);
    item.vel *= libm::exp(-drag * dt);
    if item.on_ground {
        let horizontal = item.vel.truncate();
        let slowed = horizontal.length() - ITEM_FRICTION * GRAVITY * dt;
        let horizontal = horizontal.normalize_or_zero() * slowed.max(0.0);
        item.vel = horizontal.extend(item.vel.z);
    }

    item.on_ground = false;
    for axis in [2, 0, 1] {
        let wanted = item.vel[axis] * dt;
        let moved = sweep_box(item.min(), item.max(), axis, wanted, world, blocks);
        item.pos[axis] += moved;
        if moved != wanted {
            item.vel[axis] = 0.0;
            item.on_ground |= axis == 2 && wanted < 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::{BlockPos, BlockState, Content};
    use std::collections::HashMap;

    const DT: f64 = 1.0 / 60.0;

    /// Granite below z = 0, plus extra blocks.
    struct TestWorld(HashMap<BlockPos, BlockState>, BlockState);

    impl BlockSource for TestWorld {
        fn block_at(&self, p: BlockPos) -> Option<BlockState> {
            Some(self.0.get(&p).copied().unwrap_or(if p.z < 0 { self.1 } else { BlockState::AIR }))
        }
    }

    fn setup() -> (Content, TestWorld) {
        let content = Content::load_default().unwrap();
        let stone = content.blocks.default_state_of("granite");
        (content, TestWorld(HashMap::new(), stone))
    }

    #[test]
    fn a_thrown_item_lands_and_slides_to_a_stop() {
        let (content, world) = setup();
        let mut item = ItemBody::new(DVec3::new(0.5, 0.5, 1.3), DVec3::new(5.0, 0.0, 1.5));
        for _ in 0..180 {
            step_item(&mut item, DT, &world, &content.blocks);
        }
        assert!(item.on_ground && item.pos.z.abs() < 1e-3, "rests on the ground: {item:?}");
        assert_eq!(item.vel.truncate(), glam::DVec2::ZERO, "stopped sliding");
        // In the air for about 0.4 s at nearly 5 blocks/s, then sliding v²/(2μg) ≈ 0.6.
        assert!((2.0..3.5).contains(&item.pos.x), "landed a couple of blocks away: {}", item.pos.x);
    }

    #[test]
    fn items_sink_slowly_in_liquids_and_are_pushed_out_of_blocks() {
        let (content, mut world) = setup();
        let water = content.blocks.default_state_of("water");
        for z in 0..10 {
            world.0.insert(BlockPos::new(0, 0, z), water);
        }
        let mut item = ItemBody::new(DVec3::new(0.5, 0.5, 9.0), DVec3::ZERO);
        for _ in 0..60 {
            step_item(&mut item, DT, &world, &content.blocks);
        }
        assert!(item.pos.z > 6.0, "sank slowly: {}", item.pos.z);

        let mut item = ItemBody::new(DVec3::new(0.5, 0.5, 0.0), DVec3::ZERO);
        world.0.insert(BlockPos::new(0, 0, 0), world.1);
        step_item(&mut item, DT, &world, &content.blocks);
        assert_eq!(item.pos.z, 1.0, "lifted on top of the block placed on it");
    }
}
