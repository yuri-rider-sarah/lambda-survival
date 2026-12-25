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
use crate::sync::{EntityChange, MAX_HISTORY_TICKS, state_due};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;

/// Most ticks entities are simulated in one of the client's ticks to keep up with the server's
/// timeline after the lead rose (spreading a large rise over a few ticks).
const MAX_CATCH_UP: u64 = 60;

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

    /// Removes all prediction history for `id` (e.g. when a provisional entity is retired).
    pub fn remove_history(&mut self, id: EntityId) {
        self.history.remove(&id);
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
        // Before the lead is known, the server can be ahead of `entities.now()`: take the state
        // as of the present (`now - 1`) without stepping backwards, and check again once caught up.
        let now = self.entities.now();
        let tick = tick.min(now.saturating_sub(1));
        let history = self.predicted.history.entry(id).or_default();
        history.clear();
        history.push_back((tick, Some(state)));
        // Bound catch-up steps against malformed/ancient ticks while covering full history depth.
        let start = (tick + 1).max(now.saturating_sub(MAX_HISTORY_TICKS as u64));
        for t in start..now {
            self.entities.step_one(id, &self.world, &self.content, t);
            self.predicted.record_one(id, &self.entities, t);
        }
    }
}
