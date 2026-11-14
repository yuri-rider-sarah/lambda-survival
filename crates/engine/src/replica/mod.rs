//! A predicting engine: a client's copy of the part of the world the server shows it, with the
//! local player in it (design doc §12).
//!
//! The local player is simulated here, as in single-player, and their actions take effect at
//! once. Each action is also queued for the server, numbered, and remembered with the block
//! changes it made and the items it spawned until the server acknowledges or rejects it.
//!
//! What the server says arrives only as whole updates ([`ServerUpdate`], applied by
//! [`Replica::apply`]), each stating which of the local player's actions it includes. Server
//! state is only ever compared with the prediction *as of those actions*: the client runs
//! ahead, so what it shows may include actions the server hasn't seen yet. See `server`.
//!
//! Loose items move here between server updates; picking them up and despawning are left to
//! the server. Other players are shown as the server last saw them, a little behind (see
//! `others`).
//!
//! - `server`: applying the server's updates: confirming or correcting predictions.
//! - `lead`: how far the client's timeline runs ahead of the server's.
//! - `others`: other players, played back through a jitter buffer.

mod lead;
mod others;
mod server;

pub use others::PlayerChange;
pub use server::{ItemChange, ServerUpdate};

use crate::action::{Action, Refusal, Sim};
use crate::inventory::{Inventory, InventoryAction};
use crate::items::{EntityId, LooseItems};
use crate::physics::ItemBody;
use crate::player::{Appearance, Control, Player, PlayerId, PlayerInput, Pose};
use crate::world::{BlockChange, Changes, World};
use glam::DVec3;
use lambda_save::PlayerRecord;
use lambda_world::{Content, WorldShape};
use lead::Lead;
use others::Others;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;

/// Provisional items (spawned by the local player's unconfirmed actions) get ids from here up,
/// clear of the server's.
const PROVISIONAL_ITEM_IDS: u64 = 1 << 63;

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
    /// Recent states of each loose item, oldest first, for recognising the server's states of
    /// it (see `server`).
    item_history: FxHashMap<EntityId, VecDeque<ItemBody>>,
    /// How many server states of items the client hadn't predicted (diagnostics).
    corrected_items: u64,
    others: Others,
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
            item_history: FxHashMap::default(),
            corrected_items: 0,
            others: Others::default(),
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

    /// The client's own clock (ticks): steady, unlike [`game_time`](Self::game_time), which
    /// follows the lead estimate.
    pub fn clock(&self) -> u64 {
        self.tick
    }

    /// Moves the client's clock ahead by `ticks` without simulating them: after a stall, so it
    /// keeps pace with the server's (which kept ticking).
    pub fn skip_ticks(&mut self, ticks: u64) {
        self.tick += ticks;
    }

    /// The server's game time (ticks) that the client's present corresponds to.
    pub fn game_time(&self) -> u64 {
        (self.tick as i64 + self.lead.get()).max(0) as u64
    }

    /// The other players in view as shown at client time `clock` (ticks, fractional between
    /// ticks, as [`clock`](Self::clock) runs; not before the last tick).
    pub fn others(&self, clock: f64) -> Vec<(PlayerId, Appearance)> {
        self.others.at(clock, self.world.shape())
    }

    /// Another player's name, if they are in view.
    pub fn other_name(&self, id: PlayerId) -> Option<&str> {
        self.others.name(id)
    }

    /// Unconfirmed actions.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// How many server states of loose items the client hadn't predicted (and so corrected).
    pub fn corrected_items(&self) -> u64 {
        self.corrected_items
    }

    pub fn set_input(&mut self, input: PlayerInput) {
        self.player.set_input(input);
    }

    /// Advances the local player and the loose items by one tick. Returns what changed in the
    /// world, including what the server changed since the last tick.
    pub fn tick(&mut self) -> Changes {
        let poses = self.poses();
        let mut sim = Sim { world: &mut self.world, items: &mut self.items, content: &self.content, poses: &poses };
        for action in self.player.tick(&mut sim) {
            let _ = self.act(action);
        }
        self.outgoing.push(Outgoing::Pose { tick: self.tick, pose: self.player.pose() });
        self.items.tick_motion(&self.world, &self.content);
        self.record_item_motion();
        self.world.light_for_a_tick();
        self.tick += 1;
        self.others.tick(self.tick);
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
        let poses = self.poses();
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

    /// Every player's pose as shown now: the local player's, and the others' (so a block isn't
    /// predicted to be placed where one stands).
    fn poses(&self) -> Vec<(PlayerId, Pose)> {
        let others = self.others(self.tick as f64).into_iter().map(|(id, a)| (id, a.pose));
        std::iter::once((self.player.id(), self.player.pose())).chain(others).collect()
    }

    /// What to send to the server since the last call.
    pub fn take_outgoing(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.outgoing)
    }
}

#[cfg(test)]
mod tests;
