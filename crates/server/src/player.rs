//! A player in the game: where they are and their inventory, and what they do (inventory
//! actions, breaking and placing blocks). Clients ask; this checks the request is allowed.
//!
//! Positions are trusted for now (until milestone 5 validates movement), but actions are
//! checked against them: reach, what the player holds, and what's in the world.

use crate::items::LooseItems;
use crate::world::World;
use lambda_core::inventory::{Inventory, InventoryAction, ItemStack};
use lambda_core::physics::BlockSource;
use lambda_core::{BlockPos, BlockState, Content, Face, ItemRegistry, interaction};
use lambda_protocol::Pose;

/// What the player's actions act on.
pub(crate) struct Sim<'a> {
    pub world: &'a mut World,
    pub items: &'a mut LooseItems,
    pub content: &'a Content,
    /// Every player's pose (by player id) as of the start of the tick, for checking that a
    /// placed block doesn't land in someone.
    pub poses: &'a [(u32, Pose)],
}

pub(crate) struct PlayerState {
    /// Unique among connected players.
    pub id: u32,
    pub pose: Pose,
    pub inventory: Inventory,
    /// The client's number for the last inventory action applied.
    pub inventory_seq: u32,
    /// The inventory changed since it was last sent to the client.
    pub inventory_changed: bool,
}

impl PlayerState {
    pub fn new(id: u32, pose: Pose) -> Self {
        Self { id, pose, inventory: Inventory::default(), inventory_seq: 0, inventory_changed: true }
    }

    /// Puts a stack into the inventory. Returns what doesn't fit.
    pub fn give(&mut self, stack: ItemStack, items: &ItemRegistry) -> Option<ItemStack> {
        let rest = self.inventory.add(stack, items);
        self.inventory_changed |= rest != Some(stack);
        rest
    }

    /// Puts a stack into the inventory, dropping what doesn't fit at the player's feet.
    pub fn give_or_drop(&mut self, stack: ItemStack, world: &World, items: &mut LooseItems, content: &Content) {
        if let Some(rest) = self.give(stack, &content.items) {
            items.drop_at_feet(world, &content.blocks, rest, &self.pose);
        }
    }

    pub fn act_on_inventory(&mut self, seq: u32, action: InventoryAction, sim: &mut Sim) {
        match self.inventory.apply(action, &sim.content.items) {
            // Closing the screen puts the carried stack back; what doesn't fit is dropped.
            Some(rest) if action == InventoryAction::Close => {
                sim.items.drop_at_feet(sim.world, &sim.content.blocks, rest, &self.pose)
            }
            Some(thrown) => sim.items.throw(sim.world.shape(), thrown, &self.pose),
            None => {}
        }
        self.inventory_seq = seq;
        self.inventory_changed = true;
    }

    pub fn break_block(&mut self, pos: BlockPos, sim: &mut Sim) {
        let blocks = &sim.content.blocks;
        let Ok(state) = sim.world.block(pos) else { return };
        if interaction::break_time(blocks, state).is_none()
            || !interaction::in_reach(sim.world.shape(), self.pose.eye, pos)
        {
            log::debug!("player {}: refused breaking {pos}", self.id);
            return;
        }
        let after = flooding_liquid(sim.world, sim.content, pos).unwrap_or(BlockState::AIR);
        sim.world.set_block(pos, after).expect("block was readable");
        if let Some(drop) = interaction::drops(sim.content, state) {
            self.give_or_drop(drop, sim.world, sim.items, sim.content);
        }
    }

    pub fn place_block(&mut self, target: BlockPos, face: Face, sim: &mut Sim) {
        let (shape, blocks) = (sim.world.shape(), &sim.content.blocks);
        let block = self.inventory.held().and_then(|s| sim.content.items.get(s.item).block());
        let aimed = sim.world.block(target).is_ok_and(|s| interaction::is_targetable(blocks, s));
        let Some(block) = block.filter(|_| aimed && interaction::in_reach(shape, self.pose.eye, target)) else {
            log::debug!("player {}: refused placing against {target}", self.id);
            return;
        };
        let Some((pos, state)) = interaction::placement(sim.world, blocks, target, face, block) else { return };
        let others = sim.poses.iter().filter(|(id, _)| *id != self.id).map(|(_, pose)| pose);
        let in_the_way =
            std::iter::once(&self.pose).chain(others).any(|p| interaction::body_blocks(shape, p.feet, p.body, pos));
        if blocks.is_solid(state) && in_the_way {
            return;
        }
        sim.world.set_block(pos, state).expect("placement checked the block");
        self.inventory.take_held(1);
        self.inventory_changed = true;
    }
}

/// The liquid that flows into a block broken next to it (above or beside), if any. A stand-in
/// until liquids flow: without it, digging next to water would leave air pockets in it.
fn flooding_liquid(world: &World, content: &Content, pos: BlockPos) -> Option<BlockState> {
    Face::ALL
        .into_iter()
        .filter(|&f| f != Face::Down)
        .filter_map(|f| world.block_at(f.neighbor(pos)))
        .find(|&s| content.blocks.is_liquid(s))
}
