//! Applying the server's updates to a replica: confirming or correcting its predictions.
//!
//! **The rule:** the server's state in an update is as of the local player's actions up to the
//! update's acknowledgement. The client runs ahead of that (it may show actions the server
//! hasn't seen), so server state is compared with the client's prediction *as of the
//! acknowledged actions*, never with what the client shows:
//!
//! - **Agreement** (the usual case) confirms the prediction and changes nothing.
//! - **Disagreement** (another player got there first, or the server refused one of our
//!   actions) rebuilds the prediction on the server's state, keeping the pending actions'
//!   changes on top where they still fit (the server will refuse the others).
//! - **A rejected action** is undone by the same rebuild, from the state before it.
//!
//! To keep it that way, server state only comes in through [`Replica::apply`], as whole
//! [`ServerUpdate`]s that carry their acknowledgement; every part is applied here, in order.
//!
//! **Loose items** are deterministic: the client simulates them with the same physics in the
//! same world, so the server's state of an item is normally one the client's own simulation of
//! it already went through (a little earlier, since the client runs ahead). Each item's recent
//! states are kept; a server state found among them confirms the prediction and costs nothing.
//! Only one that isn't (the client didn't know about something that disturbed it) replaces the
//! item's state and is simulated forward to the client's present.

use super::{Played, PlayerChange, Replica};
use crate::action;
use crate::inventory::Inventory;
use crate::items::EntityId;
use crate::physics::ItemBody;
use lambda_world::{BlockPos, BlockState, ChunkColumn, ChunkPos, ItemStack};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;

/// Most ticks an item from the server is simulated forward to reach the client's present.
const MAX_CATCH_UP: i64 = 60;
/// How many recent states of each item are kept (they change only while it moves), for
/// recognising the server's states of it. Must cover how far the client runs ahead, the way
/// back and the playout's delay, plus the interval between the server's motion updates.
const ITEM_HISTORY: usize = 120;

/// What changed in the client's view during one server tick, as of the end of that tick.
#[derive(Debug, Default)]
pub struct ServerUpdate {
    /// The server's tick.
    pub tick: u64,
    /// The local player's actions up to this one are included (processed by the server).
    pub acknowledged: u32,
    /// Included actions the server refused.
    pub rejected: Vec<u32>,
    /// Columns entering the view.
    pub columns: Vec<Arc<ChunkColumn>>,
    /// Columns leaving the view.
    pub unloaded: Vec<ChunkPos>,
    /// Block changes, in order.
    pub blocks: Vec<(BlockPos, BlockState)>,
    /// The player's inventory, if it changed.
    pub inventory: Option<Inventory>,
    pub items: Vec<ItemChange>,
    /// How far the server has played back the local player, and their state there; `None` if
    /// unchanged since the last update.
    pub played: Option<Played>,
    /// Other players in view, in order.
    pub players: Vec<PlayerChange>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ItemChange {
    /// An item entered the view (or appeared, or its stack changed). `cause` is the local
    /// player's action that spawned it, if one did (so the client can keep the item it
    /// predicted, instead of replacing it).
    Added { id: EntityId, stack: ItemStack, body: ItemBody, cause: Option<u32> },
    /// A moving item's state, sent regularly.
    Moved { id: EntityId, body: ItemBody },
    /// An item left the view (or was picked up, or despawned).
    Removed(EntityId),
}

impl Replica {
    /// Applies an update from the server (when the playout says it's due).
    pub(super) fn apply(&mut self, update: ServerUpdate) {
        if let Some(played) = update.played {
            let lead_change = self.timing.played(played.tick, played.at, played.wait, self.tick);
            self.items_lead_changed(lead_change);
        }
        let changes_before = self.world.block_change_count();
        let columns: Vec<_> = update.columns.iter().map(|c| c.pos()).collect();
        for column in update.columns {
            self.world.insert(column, false);
        }
        for pos in update.unloaded {
            self.world.remove(pos);
        }
        for (pos, state) in update.blocks {
            self.server_block(pos, state, update.acknowledged);
        }
        if let Some(inventory) = update.inventory {
            self.server_inventory = inventory;
            self.server_inventory_includes = update.acknowledged;
        }
        for change in update.items {
            match change {
                ItemChange::Added { id, stack, body, cause } => {
                    if let Some(seq) = cause {
                        self.adopt(id, seq);
                    }
                    self.server_item(id, Some(stack), body, update.tick)
                }
                ItemChange::Moved { id, body } => self.server_item(id, None, body, update.tick),
                ItemChange::Removed(id) => self.items.remove(id),
            }
        }
        self.others.next_update();
        for change in update.players {
            self.others.apply(change);
        }
        for seq in update.rejected {
            self.reject(seq);
        }
        self.acknowledge(update.acknowledged);
        // Last, in the world as the update left it: the server simulates the player in it.
        let blocks: Vec<_> = self.world.block_changes_after(changes_before).iter().map(|c| c.pos).collect();
        self.server_own(update.played, &blocks, &columns);
    }

    /// The server's state of a block, as of the local player's actions up to `included`.
    fn server_block(&mut self, pos: BlockPos, state: BlockState, included: u32) {
        let pos = self.world.shape().canonical_block(pos);
        // The included actions' changes to the block are settled either way; the last of them
        // is what the client predicted the server would now have.
        let mut confirmed = None;
        for pending in self.pending.iter_mut().take_while(|p| p.seq <= included) {
            confirmed = pending.blocks.iter().rfind(|c| c.pos == pos).map(|c| c.new).or(confirmed);
            pending.blocks.retain(|c| c.pos != pos);
        }
        let mut later = self.pending.iter().flat_map(|p| &p.blocks).filter(|c| c.pos == pos);
        let expected = confirmed.or_else(|| later.next().map(|c| c.old)).or_else(|| self.world.block(pos).ok());
        if expected != Some(state) {
            self.rebuild_block(pos, state);
        }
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

    /// The server refused action `seq`: undoes it. Each block it changed is predicted again
    /// from what it was before.
    fn reject(&mut self, seq: u32) {
        let Some(i) = self.pending.iter().position(|p| p.seq == seq) else { return };
        let pending = self.pending.remove(i).expect("found");
        for change in &pending.blocks {
            self.rebuild_block(change.pos, change.old);
        }
        for id in pending.items {
            self.items.remove(id);
        }
    }

    /// The server has processed the local player's actions up to `seq` (accepting those it
    /// didn't reject). Their provisional items go: the server's real ones came in the same
    /// update.
    fn acknowledge(&mut self, seq: u32) {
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

    /// The inventory: the server's, with the pending actions it doesn't include redone on top.
    fn redo_inventory(&mut self) {
        let mut inventory = self.server_inventory.clone();
        for pending in self.pending.iter().filter(|p| p.seq > self.server_inventory_includes) {
            action::redo_on_inventory(&mut inventory, &pending.action, &self.content);
        }
        self.player.inventory = inventory;
    }

    /// Takes the item the server spawned as `id` for the local player's action `seq` to be the
    /// one the client predicted for that action (the first of its items not yet taken): that
    /// item takes the server's id and keeps its state, history and look, so the server's state
    /// of it is checked against the prediction like any other.
    fn adopt(&mut self, id: EntityId, seq: u32) {
        let Some(pending) = self.pending.iter_mut().find(|p| p.seq == seq) else { return };
        if pending.items.is_empty() {
            return;
        }
        let predicted = pending.items.remove(0);
        self.items.rename(predicted, id);
        if let Some(history) = self.item_history.remove(&predicted) {
            self.item_history.insert(id, history);
        }
    }

    /// The server's state of an item as of server tick `server_tick` (with its stack if it is
    /// new to the client or changed). A state the client's own simulation already went
    /// through confirms the prediction; anything else replaces it, simulated forward to the
    /// client's present.
    fn server_item(&mut self, id: EntityId, stack: Option<ItemStack>, body: ItemBody, server_tick: u64) {
        // Its states so far: the recorded ones, and the current one (not yet recorded if the item
        // appeared since the last tick).
        let predicted = self
            .items
            .get(id)
            .is_some_and(|item| item.body() == body || self.item_history.get(&id).is_some_and(|h| h.contains(&body)));
        match (stack, self.items.get_mut(id)) {
            (Some(stack), Some(item)) if predicted => {
                item.stack = stack;
                return;
            }
            (Some(stack), _) => self.items.insert(id, stack, body),
            (None, _) if predicted => return,
            (None, Some(item)) => item.body = body,
            // Motion of an item the client doesn't have (it left the view meanwhile).
            (None, None) => return,
        }
        self.corrected_items += 1;
        // Simulated forward to the present, recording the states it goes through.
        let ticks = (self.tick as i64 - (server_tick as i64 - self.timing.lead())).clamp(0, MAX_CATCH_UP);
        let history = self.item_history.entry(id).or_default();
        history.clear();
        history.push_back(body);
        let item = self.items.get_mut(id).expect("just set");
        for _ in 0..ticks {
            item.step(&self.world, &self.content);
            push_capped(history, item.body());
        }
    }

    /// The lead changed by `change` ticks: playback paused (or the lead was learned), so the
    /// server's items are that many ticks further along for each of the client's ticks than
    /// before. The client's predictions of them are brought forward as far.
    fn items_lead_changed(&mut self, change: i64) {
        for _ in 0..change.clamp(0, MAX_CATCH_UP) {
            self.items.tick_motion(&self.world, &self.content);
            self.record_item_motion();
        }
    }

    /// Records each item's state after a tick (if it changed), and forgets items that are gone.
    pub(super) fn record_item_motion(&mut self) {
        let items = &self.items;
        self.item_history.retain(|id, _| items.get(*id).is_some());
        for (id, item) in items.iter() {
            let history = self.item_history.entry(id).or_default();
            if history.back() != Some(&item.body()) {
                push_capped(history, item.body());
            }
        }
    }
}

fn push_capped(history: &mut VecDeque<ItemBody>, body: ItemBody) {
    if history.len() == ITEM_HISTORY {
        history.pop_front();
    }
    history.push_back(body);
}
