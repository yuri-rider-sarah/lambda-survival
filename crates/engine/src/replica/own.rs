//! The local player: each tick of their simulation is recorded, and checked against the
//! server's (design doc §12, Players).
//!
//! The server simulates the player too, from the controls the client simulated each tick with,
//! played back in order a little later. Its state of the player after client tick C is
//! normally exactly what the client's simulation of C produced (engines compute the same
//! results everywhere), which confirms the prediction and changes nothing. It differs when the
//! server's world differed from the client's at C (another player's block, a push, a
//! teleport): then the server's state replaces the client's at C, and the ticks since are
//! simulated again from it, with the controls and held item they had. This is the rule used
//! for blocks: server state is compared with the prediction as of what the server has seen.
//!
//! The ticks after the last one the server played are predictions of what the server *will*
//! compute, which it does in its world as it is when it gets there. So when an update changes
//! the world where it could affect them (a block placed where the player is walking), they are
//! simulated again at once, from the server's state at its last played tick, as the server
//! will. The server's own correction would only arrive a round trip later; this way the client
//! is corrected as soon as it learns of the change, and the server's states confirm it.
//!
//! Re-simulating doesn't redo what the hands did (their actions were sent already, and the
//! server judges them); it only brings the player's state up to date.

use super::Replica;
use crate::interaction::REACH;
use crate::physics::PLAYER_HEIGHT;
use crate::player::{HeldBlock, PlayerInput, PlayerState};
use glam::DVec3;
use lambda_world::coords::CHUNK_SIZE;
use lambda_world::{BlockPos, ChunkPos};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Most ticks of the local player's simulation kept for checking against the server's (10 s):
/// at least a round trip plus the time the server holds the client's inputs before playing
/// them.
const HISTORY: usize = 600;
/// How far (blocks, along each axis) from the player's feet a change to the world can affect
/// their simulation in a tick: their reach from the eyes, above the feet by up to their height.
const AFFECTED_DISTANCE: f64 = REACH + PLAYER_HEIGHT;

/// How far the server has played back the local player, as of an update.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Played {
    /// The last tick of the client's clock played back.
    pub tick: u64,
    /// The server tick it was played at.
    pub at: u64,
    /// How many ticks its controls waited at the server before being played (from the server
    /// tick they arrived at).
    pub wait: u64,
    /// The player's state after that tick (including any change the server made since, such as
    /// a teleport), or `None` if it is the same as last sent.
    pub state: Option<PlayerState>,
}

/// One tick of the local player's simulation.
struct Simulated {
    tick: u64,
    input: PlayerInput,
    held: Option<HeldBlock>,
    /// The state after it.
    state: PlayerState,
}

#[derive(Default)]
pub(super) struct Own {
    /// Recent ticks not yet checked against the server's, oldest first.
    history: VecDeque<Simulated>,
    /// The last state the server sent: the player's state after the last tick it played.
    server_state: Option<PlayerState>,
    /// How many of the server's states differed from the prediction (diagnostics).
    corrections: u64,
}

impl Own {
    pub fn corrections(&self) -> u64 {
        self.corrections
    }

    /// The player's predicted state after each tick the server hasn't played yet, oldest first.
    pub fn unplayed(&self) -> impl Iterator<Item = (u64, PlayerState)> {
        self.history.iter().map(|s| (s.tick, s.state))
    }
}

impl Replica {
    /// Simulates the local player for the current tick, recording it. Returns the breaking and
    /// placing their hands did. (What they pick up at its end is derived from the record: see
    /// `unconfirmed`.)
    pub(super) fn simulate_own(&mut self) -> Vec<crate::Action> {
        let input = self.player.input();
        let held = self.player.held_block(&self.content);
        let actions = self.player.simulate(&self.world, held);
        let history = &mut self.own.history;
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(Simulated { tick: self.tick, input, held, state: self.player.state() });
        actions
    }

    /// Brings the local player's prediction up to date with an update from the server, which
    /// played the client's ticks up to `played` (if that changed) and changed the world at
    /// `blocks` and the columns `columns`. Call once the rest of the update is applied.
    ///
    /// The server's state at the played tick is checked against the prediction; if it differs,
    /// the player takes it and the ticks since are simulated again. They are also simulated
    /// again if the world changed where it could affect them.
    pub(super) fn server_own(&mut self, played: Option<Played>, blocks: &[BlockPos], columns: &[ChunkPos]) {
        let confirmed = played.is_none_or(|played| self.check_played(played));
        let Some(state) = self.own.server_state else { return };
        if !confirmed {
            self.own.corrections += 1;
        } else if !self.affects_unplayed(blocks, columns) {
            return;
        }
        self.player.set_state(state);
        let input = self.player.input();
        for simulated in &mut self.own.history {
            self.player.set_input(simulated.input);
            self.player.simulate(&self.world, simulated.held);
            simulated.state = self.player.state();
        }
        self.player.set_input(input);
    }

    /// Takes the server's state after the client's tick `played.tick`, and forgets the ticks up
    /// to it. Returns whether the prediction for that tick agrees.
    fn check_played(&mut self, played: Played) -> bool {
        let Some(state) = played.state.or(self.own.server_state) else { return true };
        self.own.server_state = Some(state);
        let history = &mut self.own.history;
        while history.front().is_some_and(|s| s.tick < played.tick) {
            history.pop_front();
        }
        // (Not found: the tick was checked already, and the server changed the player since;
        // or it is too old.)
        history.pop_front_if(|s| s.tick == played.tick).is_some_and(|predicted| predicted.state == state)
    }

    /// Whether changes at `blocks` and `columns` could affect the ticks the server hasn't played
    /// yet: whether they are near where the player was in any of them.
    fn affects_unplayed(&self, blocks: &[BlockPos], columns: &[ChunkPos]) -> bool {
        let shape = self.world.shape();
        // Whether the box from `min` to `max` is near the feet at `feet`.
        let near = |feet: DVec3, min: DVec3, max: DVec3| {
            let (centre, half) = ((min + max) / 2.0, (max - min) / 2.0);
            let d = DVec3::new(shape.delta_x_f64(feet.x, centre.x), centre.y - feet.y, centre.z - feet.z);
            (d.abs() - half).max_element() <= AFFECTED_DISTANCE
        };
        let chunk = CHUNK_SIZE as f64;
        let boxes = blocks.iter().map(|p| {
            let min = DVec3::new(p.x as f64, p.y as f64, p.z as f64);
            (min, min + DVec3::ONE)
        });
        let boxes = boxes.chain(columns.iter().map(|c| {
            let (x, y) = (c.x as f64 * chunk, c.y as f64 * chunk);
            (DVec3::new(x, y, f64::MIN / 4.0), DVec3::new(x + chunk, y + chunk, f64::MAX / 4.0))
        }));
        let boxes: Vec<_> = boxes.collect();
        self.own.history.iter().any(|s| {
            let feet = s.state.feet();
            boxes.iter().any(|&(min, max)| near(feet, min, max))
        })
    }
}
