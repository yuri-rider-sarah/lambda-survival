//! Predicted entities (design doc §12, Prediction): the client simulates what it predicts of
//! each entity (`Entity::predict`) with the same code in the same world as the server, so the
//! server's state of an entity is normally one the client's own simulation already went
//! through (a little earlier, since the client runs ahead). Each entity's recent states are
//! kept; a server state found among them confirms the prediction and changes nothing. Any other
//! (a new entity, or something the client didn't know about disturbed it) replaces the
//! entity's state and is simulated forward to the client's present.
//!
//! An entity the local player's action spawned is predicted at once with a provisional id. The
//! server says which of the player's actions spawned an entity, so the predicted one takes the
//! server's id and keeps its state, history and look (`adopt`).

use super::Replica;
use crate::entities::{EntityId, EntityState};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Most ticks an entity from the server is simulated forward to reach the client's present.
const MAX_CATCH_UP: i64 = 60;
/// How many recent states of each entity are kept (only those that differ from the one before),
/// for recognising the server's states of it. Must cover how far the client runs ahead, the way
/// back and the playout's delay, plus the interval between the server's updates of an entity.
const ENTITY_HISTORY: usize = 120;

/// A change to an entity, as the server reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EntityChange {
    /// An entity's state: when it enters the view (or appears), and regularly while it
    /// changes. `cause` is the local player's action that spawned it, if it is new and one did.
    State { id: EntityId, state: EntityState, cause: Option<u32> },
    /// An entity left the view (or was picked up, or despawned, or died).
    Removed(EntityId),
}

/// Recent states of entities.
pub(super) type History = FxHashMap<EntityId, VecDeque<EntityState>>;

impl Replica {
    /// Applies a change from the server, as of server tick `server_tick`.
    pub(super) fn server_entity(&mut self, change: EntityChange, server_tick: u64) {
        match change {
            EntityChange::State { id, state, cause } => {
                if let Some(seq) = cause {
                    self.adopt(id, seq);
                }
                self.server_state(id, state, server_tick);
            }
            EntityChange::Removed(id) => self.entities.remove(id),
        }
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
        if let Some(history) = self.entity_history.remove(&predicted) {
            self.entity_history.insert(id, history);
        }
    }

    /// The server's state of an entity after server tick `server_tick`: confirms the
    /// prediction, or replaces it.
    fn server_state(&mut self, id: EntityId, state: EntityState, server_tick: u64) {
        // Its states so far: the recorded ones, and the current one (not yet recorded if the
        // entity appeared since the last tick).
        let predicted = self.entities.get(id).is_some_and(|entity| {
            entity.state() == state || self.entity_history.get(&id).is_some_and(|h| h.contains(&state))
        });
        if predicted {
            return;
        }
        self.corrected_entities += 1;
        self.entities.set_state(id, state.clone());
        // Simulated forward to the present, recording the states it goes through. The server's
        // tick T corresponds to the client's tick T − lead; the client's present is after its
        // last tick.
        let ticks = (self.tick as i64 - 1 - (server_tick as i64 - self.timing.lead())).clamp(0, MAX_CATCH_UP);
        let history = self.entity_history.entry(id).or_default();
        history.clear();
        history.push_back(state);
        for _ in 0..ticks {
            self.entities.predict_one(id, &self.world, &self.content);
            let state = self.entities.get(id).expect("just set").state();
            push_capped(history, state);
        }
    }

    /// The lead changed by `change` ticks: playback paused (or the lead was learned), so the
    /// server's entities are that many ticks further along for each of the client's ticks than
    /// before. The client's predictions of them are brought forward as far.
    pub(super) fn entities_lead_changed(&mut self, change: i64) {
        for _ in 0..change.clamp(0, MAX_CATCH_UP) {
            self.entities.predict(&self.world, &self.content);
            self.record_entity_states();
        }
    }

    /// Records each entity's state after a tick (if it changed), and forgets those gone.
    pub(super) fn record_entity_states(&mut self) {
        let entities = &self.entities;
        self.entity_history.retain(|id, _| entities.get(*id).is_some());
        for (id, entity) in entities.iter() {
            let state = entity.state();
            let history = self.entity_history.entry(id).or_default();
            if history.back() != Some(&state) {
                push_capped(history, state);
            }
        }
    }
}

fn push_capped(history: &mut VecDeque<EntityState>, state: EntityState) {
    if history.len() == ENTITY_HISTORY {
        history.pop_front();
    }
    history.push_back(state);
}
