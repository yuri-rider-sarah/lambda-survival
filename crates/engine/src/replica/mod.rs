//! A predicting engine: a client's copy of the part of the world the server shows it, with the
//! local player in it (design doc §12).
//!
//! The local player is simulated here, as in single-player, and their actions take effect at
//! once. The controls of every tick, and each action, are queued for the server in order (the
//! server simulates the player again from them; see `own`). Each action is numbered and
//! remembered with the block changes it made and the entities it spawned until the server
//! acknowledges or rejects it.
//!
//! What the server says arrives only as whole updates ([`ServerUpdate`], taken in by
//! [`Replica::receive`]), each stating which of the local player's actions it includes. They
//! take effect at an even pace, a little after they arrive (see `playout`). Server
//! state is only ever compared with the prediction *as of those actions*: the client runs
//! ahead, so what it shows may include actions the server hasn't seen yet. See `server`.
//!
//! Entities are predicted here between server updates (see `entities`); for loose items,
//! picking them up and despawning are left to
//! the server. Other players are shown as the server simulated them (see `others`).
//!
//! - `server`: applying the server's updates: confirming or correcting predictions.
//! - `own`: the local player's simulation, recorded and checked against the server's.
//! - `timing`: how far the client's timeline runs ahead of the server's, and how fast its
//!   clock runs.
//! - `playout`: when the server's updates take effect: a jitter buffer.
//! - `others`: other players, between the last two updates.

mod entities;
mod others;
mod own;
mod playout;
mod server;
mod timing;

pub use entities::EntityChange;
pub use others::PlayerChange;
pub use own::Played;
pub use server::ServerUpdate;

use crate::action::{Action, Refusal, Sim};
use crate::entities::{Entities, EntityId};
use crate::inventory::{Inventory, InventoryAction};
use crate::player::{Appearance, Control, Player, PlayerId, PlayerInput, Pose};
use crate::world::{BlockChange, Changes, World};
use glam::DVec3;
use lambda_save::PlayerRecord;
use lambda_world::{Content, WorldShape};
use others::Others;
use own::Own;
use playout::Playout;
use std::collections::VecDeque;
use timing::Timing;

/// Provisional entities (spawned by the local player's unconfirmed actions) get ids from here up,
/// clear of the server's.
const PROVISIONAL_ENTITY_IDS: u64 = 1 << 63;

/// What the client tells the server, in order: the server plays it back in the same order.
#[derive(Clone, Debug, PartialEq)]
pub enum Outgoing {
    /// The client simulated the next tick of its clock with these controls.
    Tick(PlayerInput),
    /// The client's clock skipped this many ticks without simulating them.
    Skip(u64),
    /// The local player took an action (numbered from 1), after the ticks sent before it.
    Action { seq: u32, action: Action },
}

/// An action not yet acknowledged or rejected.
struct Pending {
    seq: u32,
    action: Action,
    /// The block changes it made, in order.
    blocks: Vec<BlockChange>,
    /// The provisional entities it spawned.
    entities: Vec<EntityId>,
}

pub struct Replica {
    content: Content,
    world: World,
    player: Player,
    entities: Entities,
    /// The client's clock (ticks).
    tick: u64,
    /// The player's inventory as the server last sent it, and the last of the local player's
    /// actions it includes.
    server_inventory: Inventory,
    server_inventory_includes: u32,
    pending: VecDeque<Pending>,
    next_seq: u32,
    outgoing: Vec<Outgoing>,
    timing: Timing,
    own: Own,
    /// Recent states of each loose item, oldest first, for recognising the server's states of
    /// it (see `server`).
    entity_history: entities::History,
    /// How many server states of entities the client hadn't predicted (diagnostics).
    corrected_entities: u64,
    others: Others,
    playout: Playout,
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
            entities: Entities::with_ids_from(PROVISIONAL_ENTITY_IDS),
            content,
            tick,
            pending: VecDeque::new(),
            next_seq: 1,
            outgoing: Vec::new(),
            timing: Timing::default(),
            own: Own::default(),
            entity_history: entities::History::default(),
            corrected_entities: 0,
            others: Others::default(),
            playout: Playout::default(),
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

    pub fn entities(&self) -> &Entities {
        &self.entities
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
        self.timing.skipped(ticks);
        self.outgoing.push(Outgoing::Skip(ticks));
    }

    /// How fast the client's clock should run (1 is real time): a little faster or slower to
    /// keep the time its ticks wait at the server short but enough for jitter (see `timing`).
    pub fn pace(&self) -> f64 {
        self.timing.rate()
    }

    /// The server's game time (ticks) that the client's present corresponds to: when the
    /// server will play back the tick the client simulates now.
    pub fn game_time(&self) -> u64 {
        (self.tick as i64 + self.timing.lead()).max(0) as u64
    }

    /// The other players in view as shown at client time `clock` (ticks, fractional between
    /// ticks, as [`clock`](Self::clock) runs; not before the last tick).
    pub fn others(&self, clock: f64) -> Vec<(PlayerId, Appearance)> {
        let progress = self.playout.progress(self.timing.real(clock));
        self.others.at(progress, self.world.shape())
    }

    /// Takes in an update from the server. It takes effect at a later tick, at an even pace
    /// with the others (see `playout`).
    pub fn receive(&mut self, update: ServerUpdate) {
        self.playout.receive(update, self.timing.real(self.tick as f64));
    }

    /// Another player's name, if they are in view.
    pub fn other_name(&self, id: PlayerId) -> Option<&str> {
        self.others.name(id)
    }

    /// Unconfirmed actions.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// How many server states of entities the client hadn't predicted (and so corrected).
    pub fn corrected_entities(&self) -> u64 {
        self.corrected_entities
    }

    /// How many server states of the local player differed from the prediction (and so
    /// corrected it).
    pub fn corrected_player(&self) -> u64 {
        self.own.corrections()
    }

    pub fn set_input(&mut self, input: PlayerInput) {
        self.player.set_input(input);
    }

    /// Advances the local player and the entities by one tick. Returns what changed in the
    /// world, including what the server changed since the last tick.
    pub fn tick(&mut self) -> Changes {
        self.playout.tick();
        while let Some(update) = self.playout.due(self.timing.real(self.tick as f64)) {
            self.apply(update);
        }
        self.outgoing.push(Outgoing::Tick(self.player.input()));
        self.timing.ticked(self.tick);
        for action in self.simulate_own() {
            let _ = self.act(action);
        }
        self.entities.predict(&self.world, &self.content);
        self.record_entity_states();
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
    fn act(&mut self, action: Action) -> Result<(), Refusal> {
        let blocks_before = self.world.block_change_count();
        let first_entity = self.entities.next_id();
        let poses = self.poses();
        let mut sim =
            Sim { world: &mut self.world, entities: &mut self.entities, content: &self.content, poses: &poses };
        self.player.act(action, &mut sim)?;
        let seq = self.next_seq;
        self.next_seq += 1;
        self.pending.push_back(Pending {
            seq,
            action,
            blocks: self.world.block_changes_after(blocks_before).to_vec(),
            entities: (first_entity..self.entities.next_id()).map(EntityId).collect(),
        });
        self.outgoing.push(Outgoing::Action { seq, action });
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
