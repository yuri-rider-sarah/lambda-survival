//! A predicting engine: a client's copy of the part of the world the server shows it, with the
//! local player in it (design doc §12).
//!
//! The local player is simulated here, as in single-player, and their actions take effect at
//! once. Each action is also queued for the server, numbered, and remembered with the block
//! changes it made and the items it spawned until the server acknowledges or rejects it:
//!
//! - A server block change usually confirms the prediction as of the actions the server has
//!   processed (its update's acknowledgement), and changes nothing. If the server disagrees,
//!   its state replaces the prediction, with the changes of actions it hasn't processed yet
//!   kept on top where they still fit.
//! - A rejected action's block changes are undone and its items removed.
//! - An acknowledged action's provisional items are removed: the server's real ones arrive in
//!   the same update.
//! - The inventory is the server's latest copy with the unconfirmed actions redone on top.
//!
//! Loose items move here between server updates. Their state from the server is stamped with
//! the server's tick and brought forward to the client's present (see `lead`). Picking them up
//! and despawning are left to the server.
//!
//! - `lead`: how far the client's timeline runs ahead of the server's.

mod lead;

use crate::action::{self, Action, Refusal, Sim};
use crate::inventory::{Inventory, InventoryAction};
use crate::items::{EntityId, LooseItems};
use crate::physics::ItemBody;
use crate::player::{Control, Player, PlayerId, PlayerInput, Pose};
use crate::world::{BlockChange, Changes, World};
use glam::DVec3;
use lambda_save::PlayerRecord;
use lambda_world::{BlockPos, BlockState, ChunkColumn, ChunkPos, Content, ItemStack, WorldShape};
use lead::Lead;
use std::collections::VecDeque;
use std::sync::Arc;

/// Provisional items (spawned by the local player's unconfirmed actions) get ids from here up,
/// clear of the server's.
const PROVISIONAL_ITEM_IDS: u64 = 1 << 63;
/// Most ticks an item from the server is simulated forward to reach the client's present.
const MAX_CATCH_UP: i64 = 60;

/// What the client tells the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Outgoing {
    /// Where the local player is at client tick `tick`.
    Pose { tick: u64, pose: Pose },
    /// The local player took `action` at client tick `tick`.
    Action { seq: u32, tick: u64, action: Action },
}

/// An action not yet acknowledged or rejected.
struct Pending {
    seq: u32,
    action: Action,
    /// The block changes it made, in order.
    blocks: Vec<BlockChange>,
    /// The provisional items it spawned.
    items: Vec<EntityId>,
}

pub struct Replica {
    content: Content,
    world: World,
    player: Player,
    items: LooseItems,
    /// The client's clock (ticks).
    tick: u64,
    /// The player's inventory as the server last sent it, and the last of the local player's
    /// actions it includes.
    server_inventory: Inventory,
    server_inventory_includes: u32,
    pending: VecDeque<Pending>,
    next_seq: u32,
    outgoing: Vec<Outgoing>,
    lead: Lead,
}

impl Replica {
    /// A replica for player `id`, as the server restored them, starting at server tick `tick`.
    pub fn new(
        content: Content,
        shape: WorldShape,
        tick: u64,
        id: PlayerId,
        name: &str,
        player: &PlayerRecord,
    ) -> Self {
        let mut local = Player::new(id, name.to_owned(), Control::Local, (DVec3::ZERO, 0.0, 0.0));
        local.restore(player, &content.items);
        Self {
            world: World::new(shape, content.blocks.clone()),
            server_inventory: local.inventory.clone(),
            server_inventory_includes: 0,
            player: local,
            items: LooseItems::with_ids_from(PROVISIONAL_ITEM_IDS),
            content,
            tick,
            pending: VecDeque::new(),
            next_seq: 1,
            outgoing: Vec::new(),
            lead: Lead::default(),
        }
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn content(&self) -> &Content {
        &self.content
    }

    pub fn player(&self) -> &Player {
        &self.player
    }

    pub fn player_mut(&mut self) -> &mut Player {
        &mut self.player
    }

    pub fn loose_items(&self) -> &LooseItems {
        &self.items
    }

    /// The server's game time (ticks) that the client's present corresponds to.
    pub fn game_time(&self) -> u64 {
        (self.tick as i64 + self.lead.get()).max(0) as u64
    }

    /// Unconfirmed actions.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn set_input(&mut self, input: PlayerInput) {
        self.player.set_input(input);
    }

    /// Advances the local player and the loose items by one tick. Returns what changed in the
    /// world, including what the server changed since the last tick.
    pub fn tick(&mut self) -> Changes {
        let poses = [(self.player.id(), self.player.pose())];
        let mut sim = Sim { world: &mut self.world, items: &mut self.items, content: &self.content, poses: &poses };
        for action in self.player.tick(&mut sim) {
            let _ = self.act(action);
        }
        self.outgoing.push(Outgoing::Pose { tick: self.tick, pose: self.player.pose() });
        self.items.tick_motion(&self.world, &self.content);
        self.world.light_for_a_tick();
        self.tick += 1;
        self.world.take_changes()
    }

    /// Does something with the inventory, as it is now.
    pub fn inventory_action(&mut self, action: InventoryAction) -> Result<(), Refusal> {
        self.act(self.player.inventory_action(action))
    }

    /// Carries out an action of the local player's, if it's valid here, and queues it for the
    /// server.
    pub fn act(&mut self, action: Action) -> Result<(), Refusal> {
        let blocks_before = self.world.block_change_count();
        let first_item = self.items.next_id();
        let poses = [(self.player.id(), self.player.pose())];
        let mut sim = Sim { world: &mut self.world, items: &mut self.items, content: &self.content, poses: &poses };
        self.player.act(action, &mut sim)?;
        let seq = self.next_seq;
        self.next_seq += 1;
        self.pending.push_back(Pending {
            seq,
            action,
            blocks: self.world.block_changes_after(blocks_before).to_vec(),
            items: (first_item..self.items.next_id()).map(EntityId).collect(),
        });
        self.outgoing.push(Outgoing::Action { seq, tick: self.tick, action });
        Ok(())
    }

    /// What to send to the server since the last call.
    pub fn take_outgoing(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.outgoing)
    }

    // --- the server's view ----------------------------------------------------------------------

    /// A column the server shows.
    pub fn insert_column(&mut self, column: Arc<ChunkColumn>) {
        self.world.insert(column, false);
    }

    /// A column the server no longer shows.
    pub fn remove_column(&mut self, pos: ChunkPos) {
        self.world.remove(pos);
    }

    /// The server's state of a block, as of the local player's actions up to `included` (the
    /// acknowledgement in the same update).
    ///
    /// Usually this confirms the prediction: the block is what the client predicted it would be
    /// once those actions were done, and nothing changes (the client may already show the
    /// effects of later actions the server hasn't processed yet). Otherwise the server disagrees
    /// (another player changed the block, or one of our actions was refused): the server's
    /// state replaces the prediction, and later pending actions' changes to the block are kept
    /// only where they still fit (the block is what they changed); the server will refuse the
    /// others.
    pub fn server_block(&mut self, pos: BlockPos, state: BlockState, included: u32) {
        let pos = self.world.shape().canonical_block(pos);
        // The processed actions' changes to the block are settled either way; the last of them
        // is what the client predicted the server would now have.
        let mut confirmed = None;
        for pending in self.pending.iter_mut().take_while(|p| p.seq <= included) {
            confirmed = pending.blocks.iter().rfind(|c| c.pos == pos).map(|c| c.new).or(confirmed);
            pending.blocks.retain(|c| c.pos != pos);
        }
        let mut later = self.pending.iter().flat_map(|p| &p.blocks).filter(|c| c.pos == pos);
        let expected = confirmed.or_else(|| later.next().map(|c| c.old)).or_else(|| self.world.block(pos).ok());
        if expected == Some(state) {
            return;
        }

        // A conflict: the server's state replaces the prediction.
        self.rebuild_block(pos, state);
    }

    /// Rebuilds the prediction of a block on `base`: the pending actions' changes to it are
    /// kept, in order, where they still fit (the block is what they changed), and dropped
    /// otherwise (the server will refuse those actions).
    fn rebuild_block(&mut self, pos: BlockPos, base: BlockState) {
        let mut predicted = base;
        for pending in &mut self.pending {
            pending.blocks.retain(|c| {
                if c.pos != pos {
                    true
                } else if c.old == predicted {
                    predicted = c.new;
                    true
                } else {
                    false
                }
            });
        }
        if self.world.block(pos).is_ok_and(|s| s != predicted) {
            let _ = self.world.set_block(pos, predicted);
        }
    }

    /// The player's inventory as the server has it, as of the local player's actions up to
    /// `included` (the acknowledgement in the same update).
    pub fn server_inventory(&mut self, inventory: Inventory, included: u32) {
        self.server_inventory = inventory;
        self.server_inventory_includes = included;
        self.redo_inventory();
    }

    /// An item the server shows, as of server tick `server_tick`.
    pub fn server_item(&mut self, id: EntityId, stack: ItemStack, body: ItemBody, server_tick: u64) {
        self.items.insert(id, stack, body);
        self.catch_up(id, server_tick);
    }

    /// An item's motion as of server tick `server_tick`.
    pub fn server_item_motion(&mut self, id: EntityId, body: ItemBody, server_tick: u64) {
        if let Some(item) = self.items.get_mut(id) {
            item.body = body;
            self.catch_up(id, server_tick);
        }
    }

    /// An item the server no longer shows.
    pub fn remove_item(&mut self, id: EntityId) {
        self.items.remove(id);
    }

    /// The server applied the local player's pose of client tick `client_tick` at server tick
    /// `server_tick`.
    pub fn pose_applied(&mut self, client_tick: u64, server_tick: u64) {
        self.lead.sample(client_tick, server_tick, self.tick);
    }

    /// The server rejected action `seq`: undoes it. Each block it changed is predicted again
    /// from what it was before, with later pending actions' changes on top where they still fit.
    pub fn reject(&mut self, seq: u32) {
        let Some(i) = self.pending.iter().position(|p| p.seq == seq) else { return };
        let pending = self.pending.remove(i).expect("found");
        for change in &pending.blocks {
            self.rebuild_block(change.pos, change.old);
        }
        for id in pending.items {
            self.items.remove(id);
        }
        self.redo_inventory();
    }

    /// The server has processed the local player's actions up to `seq` (accepting those it
    /// didn't reject).
    pub fn acknowledge(&mut self, seq: u32) {
        while let Some(pending) = self.pending.front()
            && pending.seq <= seq
        {
            for &id in &pending.items {
                self.items.remove(id);
            }
            self.pending.pop_front();
        }
        self.redo_inventory();
    }

    /// The inventory: the server's, with the actions it doesn't include redone on top.
    fn redo_inventory(&mut self) {
        let mut inventory = self.server_inventory.clone();
        for pending in self.pending.iter().filter(|p| p.seq > self.server_inventory_includes) {
            action::redo_on_inventory(&mut inventory, &pending.action, &self.content);
        }
        self.player.inventory = inventory;
    }

    /// Simulates an item from the server's tick to the client's present.
    fn catch_up(&mut self, id: EntityId, server_tick: u64) {
        let ticks = (self.tick as i64 - (server_tick as i64 - self.lead.get())).clamp(0, MAX_CATCH_UP);
        if let Some(item) = self.items.get_mut(id) {
            for _ in 0..ticks {
                item.step(&self.world, &self.content);
            }
        }
    }
}

#[cfg(test)]
mod tests;
