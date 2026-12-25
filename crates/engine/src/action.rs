//! Actions: what players do to the world, stated together with what they expect to act on, so
//! that an action taken on a stale view of the world is refused instead of acting on the wrong
//! thing (breaking a block that was swapped for another in the meantime, say).
//!
//! The engine checks every action against the rules ([`crate::interaction`],
//! [`crate::inventory`]) and the player's pose. Breaking and placing must also be what the
//! player's hands did in their last tick (`Player::act`): that is where break times, aim and
//! repeat rates are checked, by the same simulation that produced them. The changes an accepted action makes are
//! recorded like any others (see [`crate::world::Changes`]).

use crate::entities::{Entities, EntityId};
use crate::interaction;
use crate::inventory::{Expected, Inventory, InventoryAction};
use crate::player::{Player, PlayerId, Pose};
use crate::world::World;
use lambda_world::{BlockPos, BlockState, Content, Face};

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    /// Breaks the block at `pos`, which is `block`.
    Break { pos: BlockPos, block: BlockState },
    /// Places `block` at `pos`, replacing `replaced`, using the item held in hotbar slot `slot`,
    /// by aiming at `face` of the block at `target`.
    Place { target: BlockPos, face: Face, pos: BlockPos, block: BlockState, replaced: BlockState, slot: u8 },
    /// Does something with the inventory, which holds `expected` where the action acts.
    Inventory { action: InventoryAction, expected: Expected },
}

/// Why an action was refused.
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the player's hands didn't do that")]
    NotByHands,
    #[error("the world or inventory isn't as the player expected")]
    Unexpected,
    #[error("out of reach")]
    OutOfReach,
    #[error("can't be broken")]
    Unbreakable,
    #[error("can't be placed there")]
    CantPlace,
    #[error("a player is in the way")]
    InTheWay,
}

/// What actions act on, besides the player taking them.
pub(crate) struct Sim<'a> {
    pub world: &'a mut World,
    pub entities: &'a mut Entities,
    pub content: &'a Content,
    /// Every player's pose as of the start of the tick, for checking that a placed block doesn't
    /// land in someone.
    pub poses: &'a [(PlayerId, Pose)],
}

/// Checks an action and carries it out. Returns any entities spawned by the action.
pub(crate) fn apply(player: &mut Player, action: Action, sim: &mut Sim) -> Result<Vec<EntityId>, Refusal> {
    match action {
        Action::Break { pos, block } => break_block(player, pos, block, sim),
        Action::Place { target, face, pos, block, replaced, slot } => {
            place_block(player, Placing { target, face, pos, block, replaced, slot }, sim)?;
            Ok(Vec::new())
        }
        Action::Inventory { action, expected } => {
            if !player.inventory.is_valid_action(action) || player.inventory.expected(action) != expected {
                return Err(Refusal::Unexpected);
            }
            Ok(player.act_on_inventory(action, sim).into_iter().collect())
        }
    }
}

fn break_block(player: &mut Player, pos: BlockPos, block: BlockState, sim: &mut Sim) -> Result<Vec<EntityId>, Refusal> {
    let blocks = &sim.content.blocks;
    if sim.world.block(pos) != Ok(block) {
        return Err(Refusal::Unexpected);
    }
    if interaction::break_time(blocks, block).is_none() {
        return Err(Refusal::Unbreakable);
    }
    if !interaction::in_reach(sim.world.shape(), player.eye(), pos) {
        return Err(Refusal::OutOfReach);
    }
    let after = flooding_liquid(sim.world, sim.content, pos).unwrap_or(BlockState::AIR);
    sim.world.set_block(pos, after).expect("block was readable");
    let mut spawned = Vec::new();
    if let Some(drop) = interaction::drops(sim.content, block)
        && let Some(id) = player.give_or_drop(drop, sim.world, sim.entities, sim.content)
    {
        spawned.push(id);
    }
    Ok(spawned)
}

struct Placing {
    target: BlockPos,
    face: Face,
    pos: BlockPos,
    block: BlockState,
    replaced: BlockState,
    slot: u8,
}

fn place_block(player: &mut Player, p: Placing, sim: &mut Sim) -> Result<(), Refusal> {
    let (shape, blocks) = (sim.world.shape(), &sim.content.blocks);
    let held = player.inventory.held().and_then(|s| sim.content.items.get(s.item).block());
    let block_type = blocks.type_of(p.block);
    if player.inventory.selected() != Some(p.slot) || held != Some(block_type) {
        return Err(Refusal::Unexpected);
    }
    if !sim.world.block(p.target).is_ok_and(|s| interaction::is_targetable(blocks, s)) {
        return Err(Refusal::CantPlace);
    }
    if !interaction::in_reach(shape, player.eye(), p.target) {
        return Err(Refusal::OutOfReach);
    }
    let Some((pos, state)) = interaction::placement(sim.world, blocks, p.target, p.face, block_type) else {
        return Err(Refusal::CantPlace);
    };
    let pos = shape.canonical_block(pos);
    if (pos, state) != (shape.canonical_block(p.pos), p.block) || sim.world.block(pos) != Ok(p.replaced) {
        return Err(Refusal::Unexpected);
    }
    let others = sim.poses.iter().filter(|(id, _)| *id != player.id()).map(|(_, pose)| *pose);
    let in_the_way =
        std::iter::once(player.pose()).chain(others).any(|q| interaction::body_blocks(shape, q.feet, q.body, pos));
    if blocks.is_solid(state) && in_the_way {
        return Err(Refusal::InTheWay);
    }
    sim.world.set_block(pos, state).expect("placement checked the block");
    player.inventory.take_held(1);
    Ok(())
}

/// Does again to `inventory` what an action already accepted once did to its player's
/// inventory: for a predicting engine, which replays its unconfirmed actions on top of each
/// inventory the server sends. Only the inventory is touched (what an action throws or drops
/// is the server's to spawn).
pub(crate) fn redo_on_inventory(inventory: &mut Inventory, action: &Action, content: &Content) {
    match *action {
        Action::Break { block, .. } => {
            if let Some(drop) = interaction::drops(content, block) {
                inventory.add(drop, &content.items);
            }
        }
        Action::Place { block, slot, .. } => {
            let held = inventory.held().and_then(|s| content.items.get(s.item).block());
            if inventory.selected() == Some(slot) && held == Some(content.blocks.type_of(block)) {
                inventory.take_held(1);
            }
        }
        Action::Inventory { action, expected } => {
            if inventory.is_valid_action(action) && inventory.expected(action) == expected {
                inventory.apply(action, &content.items);
            }
        }
    }
}

/// The liquid that flows into a block broken next to it (above or beside), if any. A stand-in
/// until liquids flow: without it, digging next to water would leave air pockets in it.
fn flooding_liquid(world: &World, content: &Content, pos: BlockPos) -> Option<BlockState> {
    use crate::physics::BlockSource;
    Face::ALL
        .into_iter()
        .filter(|&f| f != Face::Down)
        .filter_map(|f| world.block_at(f.neighbor(pos)))
        .find(|&s| content.blocks.is_liquid(s))
}
