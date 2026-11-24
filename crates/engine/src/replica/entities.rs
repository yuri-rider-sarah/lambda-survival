//! Predicted entities (design doc §12, Prediction).
//!
//! The client simulates entities on the server's timeline: its entities are always as of the
//! server tick its present corresponds to (its clock plus the lead), stepped with the same
//! code in the same world as the server's, from the same states. It records each entity's
//! predicted states by server tick. A state from the server, as of the end of tick T, is
//! compared with the prediction for the end of T: agreement (the usual case) changes nothing;
//! otherwise the entity takes the server's state and is simulated again from T to the present.
//! (The same rule as for blocks and the own player: server state is compared with the
//! prediction as of the same moment.)
//!
//! **Unchanged states are left out losslessly.** The server sends each entity's state when it
//! is new to the client, and then on the entity's ticks ([`state_due`], every
//! [`ENTITY_INTERVAL`]) if it changed since last sent. So on an entity's tick the client knows
//! its state even when nothing came: the one last sent. It checks that like any other, so a
//! prediction that goes wrong while the server's entity lies still (an item falling through a
//! block the server didn't let the player break, an item the player didn't really pick up) is
//! corrected within an interval.
//!
//! The predictions are what the server will have before it plays the local player's ticks:
//! the player's pickups are left out (see `unconfirmed`).
//!
//! An entity the local player's action spawned is predicted at once with a provisional id. The
//! server says which of the player's actions spawned an entity, so the predicted one takes the
//! server's id and keeps its state, history and look (`adopt`).

use super::Replica;
use crate::entities::{Entities, EntityId, EntityState};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Ticks between the server's reports of an entity's state while it changes (10 Hz). Clients
/// predict it in between. Entities are spread over these ticks by id.
const ENTITY_INTERVAL: u64 = 6;
/// Most ticks entities are simulated in one of the client's ticks to keep up with the server's
/// timeline after the lead rose (spreading a large rise over a few ticks).
const MAX_CATCH_UP: u64 = 60;

/// Whether the server's update for tick `tick` tells the state of entity `id` (if it changed
/// since last sent; a new entity's always). The server and the client must agree on this.
pub fn state_due(id: EntityId, tick: u64) -> bool {
    (tick + id.0).is_multiple_of(ENTITY_INTERVAL)
}

/// A change to an entity, as the server reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EntityChange {
    /// An entity's state at the end of the update's tick: when it enters the view (or
    /// appears), and on the entity's ticks ([`state_due`]) if it changed since last sent.
    /// `cause` is the local player's action that spawned it, if it is new and one did.
    State { id: EntityId, state: EntityState, cause: Option<u32> },
    /// An entity left the view (or was picked up, or despawned, or died).
    Removed(EntityId),
}

/// What the client predicted of each entity, and what the server last said.
#[derive(Default)]
pub(super) struct Predicted {
    /// Each entity's predicted states: (server tick, its state from the end of that tick on;
    /// `None` once gone), oldest first, each different from the one before. Kept back to the
    /// last tick the server has reported on (whatever the latency): its updates come in order,
    /// so it won't ask about earlier ones.
    history: FxHashMap<EntityId, VecDeque<(u64, Option<EntityState>)>>,
    /// The state the server last sent of each entity it has told the client about.
    server: FxHashMap<EntityId, EntityState>,
    /// How many of the server's states differed from the prediction (diagnostics).
    corrections: u64,
}

impl Predicted {
    pub fn corrections(&self) -> u64 {
        self.corrections
    }

    /// The prediction for the end of tick `tick`: `None` if there is none that old, `Some(None)`
    /// if the entity was gone.
    pub fn at(&self, id: EntityId, tick: u64) -> Option<Option<&EntityState>> {
        let (_, state) = self.history.get(&id)?.iter().rev().find(|(t, _)| *t <= tick)?;
        Some(state.as_ref())
    }

    /// Every state predicted for an entity still kept (for any tick the server may yet report).
    pub fn states(&self) -> impl Iterator<Item = (EntityId, &EntityState)> {
        self.history.iter().flat_map(|(&id, h)| h.iter().filter_map(move |(_, s)| Some((id, s.as_ref()?))))
    }

    /// Records the entities' states at the end of tick `tick`.
    fn record(&mut self, entities: &Entities, tick: u64) {
        for (id, entity) in entities.iter() {
            push_changed(self.history.entry(id).or_default(), tick, Some(entity.state()));
        }
        for (&id, history) in &mut self.history {
            if entities.get(id).is_none() {
                push_changed(history, tick, None);
            }
        }
    }

    /// Forgets the predictions the server can no longer ask about, having reported on tick
    /// `tick`: all but the one in effect at its end, and entities gone by then.
    fn reported(&mut self, tick: u64) {
        self.history.retain(|_, history| {
            while history.len() >= 2 && history[1].0 <= tick {
                history.pop_front();
            }
            !(history.len() == 1 && history[0].1.is_none() && history[0].0 <= tick)
        });
    }

    /// Records one entity's state at the end of tick `tick`.
    fn record_one(&mut self, id: EntityId, entities: &Entities, tick: u64) {
        let state = entities.get(id).map(|entity| entity.state());
        push_changed(self.history.entry(id).or_default(), tick, state);
    }
}

/// Adds a state to a history if it differs from the last.
fn push_changed(history: &mut VecDeque<(u64, Option<EntityState>)>, tick: u64, state: Option<EntityState>) {
    if history.back().is_none_or(|(_, last)| *last != state) {
        history.push_back((tick, state));
    }
}

impl Replica {
    /// Brings the entities up to the server tick the client's present corresponds to (its
    /// tick plus the lead), recording their states. Call at the start of each tick.
    pub(super) fn advance_entities(&mut self) {
        let target = (self.tick as i64 + self.timing.lead()).max(0) as u64;
        for _ in 0..MAX_CATCH_UP {
            if self.entities.now() >= target {
                break;
            }
            let tick = self.entities.now();
            self.entities.step(&self.world, &self.content);
            self.predicted.record(&self.entities, tick);
        }
    }

    /// Applies what the server said of entities in its update for tick `tick`: the changes,
    /// and the states it left out because they didn't change.
    pub(super) fn server_entities(&mut self, changes: Vec<EntityChange>, tick: u64) {
        let mut mentioned = FxHashSet::default();
        for change in changes {
            match change {
                EntityChange::State { id, state, cause } => {
                    mentioned.insert(id);
                    if let Some(seq) = cause {
                        self.adopt(id, seq);
                    }
                    self.predicted.server.insert(id, state.clone());
                    self.check_entity(id, state, tick);
                }
                EntityChange::Removed(id) => {
                    mentioned.insert(id);
                    self.entities.remove(id);
                    self.predicted.history.remove(&id);
                    self.predicted.server.remove(&id);
                }
            }
        }
        let unchanged: Vec<_> = (self.predicted.server.iter())
            .filter(|&(&id, _)| state_due(id, tick) && !mentioned.contains(&id))
            .map(|(&id, state)| (id, state.clone()))
            .collect();
        for (id, state) in unchanged {
            self.check_entity(id, state, tick);
        }
        self.predicted.reported(tick);
    }

    /// Takes the entity the server spawned as `id` for the local player's action `seq` to be the
    /// one the client predicted for that action (the first of its entities not yet taken).
    fn adopt(&mut self, id: EntityId, seq: u32) {
        let Some(pending) = self.pending.iter_mut().find(|p| p.seq == seq) else { return };
        if pending.entities.is_empty() {
            return;
        }
        let predicted = pending.entities.remove(0);
        self.entities.rename(predicted, id);
        if let Some(history) = self.predicted.history.remove(&predicted) {
            self.predicted.history.insert(id, history);
        }
    }

    /// Checks the server's state of an entity at the end of tick `tick` against the
    /// prediction: if it differs, the entity takes it and is simulated again to the present.
    fn check_entity(&mut self, id: EntityId, state: EntityState, tick: u64) {
        if self.predicted.at(id, tick) == Some(Some(&state)) {
            return;
        }
        self.predicted.corrections += 1;
        self.entities.set_state(id, state.clone());
        // (Before the lead is known, the server can be ahead of the client's entities: the
        // state is then taken as of the present, and checked again once they catch up.)
        let tick = tick.min(self.entities.now().saturating_sub(1));
        let history = self.predicted.history.entry(id).or_default();
        history.clear();
        history.push_back((tick, Some(state)));
        // (All the way: however far behind the server's report is, the entity must be at the
        // present like the others, or every later report would find it out of step.)
        for t in tick + 1..self.entities.now() {
            self.entities.step_one(id, &self.world, &self.content, t);
            self.predicted.record_one(id, &self.entities, t);
        }
    }
}
