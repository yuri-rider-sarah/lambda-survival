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
//! - `entities`: entities predicted on the server's timeline, checked against its states.
//! - `unconfirmed`: the local player's pending actions and pickups, on top of the server's
//!   state.
//! - `playout`: when the server's updates take effect: a jitter buffer.
//! - `others`: other players, between the last two updates.

mod entities;
mod others;
mod own;
mod playout;
mod server;
mod timing;
mod unconfirmed;

pub use crate::sync::{EntityChange, InventoryDelta, Played, PlayerChange, WelcomePlayer, state_due};
pub use server::ServerUpdate;

use crate::action::{Action, Refusal, Sim};
use crate::entities::{Entities, EntityId, LooseItem};
use crate::inventory::{Inventory, InventoryAction};
use crate::player::{Appearance, Control, Player, PlayerId, PlayerInput, Pose};
use crate::sync::PROVISIONAL_ENTITY_IDS;
use crate::world::{BlockChange, Changes, World};
use entities::Predicted;
use glam::DVec3;
use lambda_world::{ChunkColumn, Content, WorldShape};
use others::Others;
use own::Own;
use playout::Playout;
use rustc_hash::FxHashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use timing::Timing;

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
    /// The client tick it came before (it followed the one before that).
    before: u64,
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
    /// The controls for the next tick.
    input: PlayerInput,
    entities: Entities,
    /// The client's clock (ticks).
    tick: u64,
    /// The next tick of the client's to be sent (`tick`, or one more during a tick).
    unsent: u64,
    /// The player's inventory as the server last sent it (as of the last update: its
    /// acknowledged actions and its last played tick).
    server_inventory: Inventory,
    pending: VecDeque<Pending>,
    /// Items the local player took whole in ticks the server hasn't played (see `unconfirmed`).
    picked_up: FxHashSet<EntityId>,
    next_seq: u32,
    outgoing: Vec<Outgoing>,
    timing: Timing,
    own: Own,
    predicted: Predicted,
    others: Others,
    playout: Playout,
}

impl Replica {
    /// A replica for player `id`, as the server welcomed them, starting at server tick `tick`.
    pub fn new(
        content: Content,
        shape: WorldShape,
        tick: u64,
        id: PlayerId,
        name: &str,
        welcome: WelcomePlayer,
    ) -> Self {
        let mut local = Player::new(id, name.to_owned(), Control::Local, (DVec3::ZERO, 0.0, 0.0));
        local.restore_runtime(welcome.state, welcome.yaw, welcome.pitch, welcome.inventory);
        Self {
            world: World::new(shape, content.blocks.clone()),
            server_inventory: local.inventory.clone(),
            input: local.input(),
            player: local,
            entities: Entities::new(PROVISIONAL_ENTITY_IDS, tick),
            content,
            tick,
            unsent: tick,
            pending: VecDeque::new(),
            picked_up: FxHashSet::default(),
            next_seq: 1,
            outgoing: Vec::new(),
            timing: Timing::default(),
            own: Own::default(),
            predicted: Predicted::default(),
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

    /// The predicted entities, as the server will have them before it plays the local player's
    /// unplayed ticks: including items they have picked up since (see [`items`](Self::items)).
    pub fn entities(&self) -> &Entities {
        &self.entities
    }

    /// The loose items as shown: without those the local player has picked up.
    pub fn items(&self) -> impl Iterator<Item = (EntityId, &LooseItem)> {
        self.entities.items().filter(|(id, _)| !self.picked_up.contains(id))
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
        self.unsent = self.tick;
        self.timing.skipped(ticks);
        self.playout.note_skip(self.timing.real_at_tick(self.tick));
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
        let progress = self.playout.progress(self.timing.real_for_render(clock));
        self.others.at(progress, self.world.shape())
    }

    /// Takes in an update from the server. It takes effect at a later tick, at an even pace
    /// with the others (see `playout`).
    pub fn receive(&mut self, update: ServerUpdate) {
        self.playout.receive(update, self.timing.real_at_tick(self.tick));
    }

    /// Takes in a column sent on the bulk stream as of server tick `tick`. Ordered with
    /// [`ServerUpdate`]s on the playout timeline so it can never overtake an earlier unload.
    pub fn receive_column(&mut self, tick: u64, column: Arc<ChunkColumn>) {
        self.playout.receive_column(tick, column);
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
        self.predicted.corrections()
    }

    /// How many server states of the local player differed from the prediction (and so
    /// corrected it).
    pub fn corrected_player(&self) -> u64 {
        self.own.corrections()
    }

    /// Sets the state of the local player's controls, used from the next tick on (as the
    /// server will: it gets them with that tick, so an action taken before it, such as throwing
    /// an item, must still see the controls of the last tick).
    pub fn set_input(&mut self, input: PlayerInput) {
        self.input = input;
    }

    /// Advances the entities and the local player by one tick. Returns what changed in the
    /// world, including what the server changed since the last tick.
    ///
    /// The order is the server's: it plays back the client's tick C in its tick S, after its
    /// entities' tick S − 1 and before their tick S; so the entities are brought to the end of
    /// S − 1 first, and the player picks up items as they are then.
    pub fn tick(&mut self) -> Changes {
        self.player.set_input(self.input);
        self.playout.tick();
        let real = self.timing.real_at_tick(self.tick);
        let mut applied_any = false;
        while let Some(update) = self.playout.due(real) {
            self.apply_one(update);
            applied_any = true;
        }
        let bulk_columns = self.playout.due_columns();
        if !bulk_columns.is_empty() {
            let positions: Vec<_> = bulk_columns.iter().map(|c| c.pos()).collect();
            for column in bulk_columns {
                self.world.insert(column, false);
            }
            self.server_own(None, &[], &positions, &[]);
            applied_any = true;
        }
        if applied_any {
            self.redo_unconfirmed();
        }
        self.advance_entities();
        self.outgoing.push(Outgoing::Tick(self.player.input()));
        self.unsent = self.tick + 1;
        self.timing.ticked(self.tick);
        let actions = self.simulate_own();
        self.redo_unconfirmed();
        for action in actions {
            let _ = self.act(action);
        }
        self.world.light_for_a_tick();
        let tick_run = self.tick;
        self.tick += 1;
        let mut changes = self.world.take_changes();
        changes.tick = tick_run;
        changes
    }

    /// Does something with the inventory, as it is now.
    pub fn inventory_action(&mut self, action: InventoryAction) -> Result<(), Refusal> {
        self.act(self.player.inventory_action(action))
    }

    /// Carries out an action of the local player's, if it's valid here, and queues it for the
    /// server.
    fn act(&mut self, action: Action) -> Result<(), Refusal> {
        let blocks_before = self.world.block_change_count();
        let poses = self.poses();
        let mut sim =
            Sim { world: &mut self.world, entities: &mut self.entities, content: &self.content, poses: &poses };
        let entities = self.player.act(action, &mut sim)?;
        let seq = self.next_seq;
        self.next_seq += 1;
        self.pending.push_back(Pending {
            seq,
            before: self.unsent,
            action,
            blocks: self.world.block_changes_after(blocks_before).to_vec(),
            entities,
        });
        self.outgoing.push(Outgoing::Action { seq, action });
        Ok(())
    }

    /// Every player's pose as shown now: the local player's, and the others' latest applied
    /// server poses (so a block isn't predicted to be placed where another player stands).
    fn poses(&self) -> Vec<(PlayerId, Pose)> {
        let others = self.others.at(1.0, self.world.shape()).into_iter().map(|(id, a)| (id, a.pose));
        std::iter::once((self.player.id(), self.player.pose())).chain(others).collect()
    }

    /// What to send to the server since the last call.
    pub fn take_outgoing(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.outgoing)
    }
}

#[cfg(test)]
mod tests;
