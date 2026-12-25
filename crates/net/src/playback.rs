//! The server playing back a client's inputs (design doc §12, Players).
//!
//! A client sends the controls of every tick it simulates, and its actions, in order. The
//! server simulates the player from them on the client's timeline: each server tick plays back
//! the client's next tick (never more, so playback never runs faster than real time), then the
//! actions the client took after it. When the next tick hasn't arrived, playback **pauses**
//! until it has: nothing is extrapolated, so nothing that happened is ever rewritten. It then
//! resumes once that tick has waited [`PLAYBACK_MARGIN`], so that a little jitter in the
//! arrivals doesn't pause it again at once. And no tick is played before the lead (server tick
//! less client tick) so far makes it due. So the lead only ever rises, by the time a late tick
//! was late: a client whose clock skipped ticks after a stall doesn't move it (its later ticks
//! are played when they would have been). The client learns of a change in the lead only a round trip
//! later, and predicts with the old one until then, so it matters that it changes rarely.
//!
//! How long each tick waited is reported to the client, which runs its clock a little faster or
//! slower to keep that wait short but enough for jitter (see `lambda_engine::replica`'s
//! `timing`).

use crate::protocol::InputEvent;
use lambda_engine::sync::{MAX_HISTORY_TICKS, PLAYBACK_MARGIN};
use lambda_engine::{Action, PlayerInput};
use std::collections::VecDeque;

/// Most of a client's ticks queued for playback (10 s): a client further ahead than that is
/// disconnected.
const MAX_QUEUED_TICKS: usize = MAX_HISTORY_TICKS;
/// Most total events (`Tick`, `Same`, `Skip`, `Action`) queued before disconnecting.
const MAX_QUEUED_EVENTS: usize = 2048;
/// Largest single `Skip` jump accepted from a client (prevents timeline overflow / DoS).
const MAX_SKIP_TICKS: u64 = MAX_HISTORY_TICKS as u64;
/// Most actions accepted in a single server tick.
const MAX_ACTIONS_PER_TICK: usize = 16;

/// What to play back, in order.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// One of the client's ticks, with its controls.
    Tick(PlayerInput),
    Action {
        seq: u32,
        action: Action,
    },
}

/// The last of the client's ticks played back.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct PlayedTick {
    /// Its number on the client's clock.
    pub tick: u64,
    /// The server tick it was played at.
    pub at: u64,
    /// How many ticks it waited between arriving and being played.
    pub wait: u64,
}

pub(crate) struct Playback {
    /// What the client sent and hasn't been played back, with the server tick it arrived at.
    queue: VecDeque<(u64, InputEvent)>,
    /// How many ticks (`Tick` or `Same`) are in the queue.
    queued_ticks: usize,
    /// The controls of the last tick played (for `Same`).
    controls: PlayerInput,
    /// The client's number for the next tick in the queue.
    next_tick: u64,
    /// Whether playback is running; `false` while it waits for the next tick.
    running: bool,
    played: Option<PlayedTick>,
}

impl Playback {
    /// Playback of a client whose clock starts at `first_tick`.
    pub fn new(first_tick: u64) -> Self {
        Self {
            queue: VecDeque::new(),
            queued_ticks: 0,
            controls: PlayerInput::default(),
            next_tick: first_tick,
            running: false,
            played: None,
        }
    }

    /// Takes in what the client sent, received at server tick `now`. Fails if the client is too
    /// far ahead or sends invalid skip/flood events.
    pub fn receive(&mut self, events: Vec<InputEvent>, now: u64) -> Result<(), String> {
        for event in events {
            if let InputEvent::Skip(ticks) = event
                && ticks > MAX_SKIP_TICKS
            {
                return Err(format!("skip of {ticks} ticks exceeds limit {MAX_SKIP_TICKS}"));
            }
            if matches!(event, InputEvent::Tick(_) | InputEvent::Same) {
                self.queued_ticks += 1;
            }
            self.queue.push_back((now, event));
        }
        if self.queued_ticks > MAX_QUEUED_TICKS {
            return Err(format!("more than {MAX_QUEUED_TICKS} ticks ahead of playback"));
        }
        if self.queue.len() > MAX_QUEUED_EVENTS {
            return Err(format!("more than {MAX_QUEUED_EVENTS} events queued"));
        }
        Ok(())
    }

    /// What to play back at server tick `now`: the client's next tick if it is due, and the
    /// actions up to the tick after it.
    pub fn steps(&mut self, now: u64) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut ticked = false;
        let mut actions = 0usize;
        while let Some(&(arrived, ref event)) = self.queue.front() {
            match *event {
                InputEvent::Tick(_) | InputEvent::Same if ticked => break,
                InputEvent::Tick(_) | InputEvent::Same if now < self.due(arrived) => break,
                // Once playback has started, don't execute actions while paused waiting for the
                // next tick (keeps actions aligned with the client's tick timeline).
                InputEvent::Action { .. } if self.played.is_some() && !self.running && !ticked => break,
                InputEvent::Action { .. } if actions >= MAX_ACTIONS_PER_TICK => break,
                InputEvent::Tick(controls) => self.controls = controls,
                InputEvent::Same => {}
                InputEvent::Skip(ticks) => self.next_tick = self.next_tick.saturating_add(ticks),
                InputEvent::Action { seq, action } => {
                    actions += 1;
                    steps.push(Step::Action { seq, action });
                }
            }
            if matches!(event, InputEvent::Tick(_) | InputEvent::Same) {
                self.played = Some(PlayedTick { tick: self.next_tick, at: now, wait: now - arrived });
                self.next_tick += 1;
                self.queued_ticks -= 1;
                self.running = true;
                ticked = true;
                steps.push(Step::Tick(self.controls));
            }
            self.queue.pop_front();
        }
        // Ran out: pause until the next tick arrives.
        self.running &= ticked;
        steps
    }

    /// The last of the client's ticks played back.
    pub fn played(&self) -> Option<PlayedTick> {
        self.played
    }

    /// The first server tick the next tick, which arrived at `arrived`, can be played at: not
    /// before the lead so far makes it due (which, while playback runs, is the next server
    /// tick, unless the client skipped ticks), and after a pause, not before it has waited the
    /// margin.
    fn due(&self, arrived: u64) -> u64 {
        let by_lead = self.played.map_or(0, |p| {
            let lead = p.at as i128 - p.tick as i128;
            (self.next_tick as i128 + lead).clamp(0, u64::MAX as i128) as u64
        });
        if self.running { by_lead } else { by_lead.max(arrived.saturating_add(PLAYBACK_MARGIN)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_engine::inventory::InventoryAction;

    fn controls(forward: f32) -> PlayerInput {
        let mut input = PlayerInput::default();
        input.movement.forward = forward;
        input
    }

    fn action(seq: u32) -> InputEvent {
        let action = Action::Inventory { action: InventoryAction::Select(None), expected: Default::default() };
        InputEvent::Action { seq, action }
    }

    #[test]
    fn plays_one_tick_per_tick_with_the_actions_after_it() {
        let mut p = Playback::new(100);
        let events = vec![action(1), InputEvent::Tick(controls(1.0)), action(2), InputEvent::Same, action(3)];
        p.receive(events, 10).unwrap();
        // Waiting for the margin to pass; actions before the first tick go at once.
        assert!(matches!(p.steps(10)[..], [Step::Action { seq: 1, .. }]));
        assert!(p.steps(11).is_empty());
        let steps = p.steps(12);
        assert!(matches!(steps[..], [Step::Tick(c), Step::Action { seq: 2, .. }] if c == controls(1.0)), "{steps:?}");
        assert_eq!(p.played(), Some(PlayedTick { tick: 100, at: 12, wait: 2 }));
        let steps = p.steps(13);
        assert!(matches!(steps[..], [Step::Tick(c), Step::Action { seq: 3, .. }] if c == controls(1.0)), "{steps:?}");
        assert_eq!(p.played(), Some(PlayedTick { tick: 101, at: 13, wait: 3 }));
    }

    #[test]
    fn pauses_until_the_next_tick_arrives_and_skips_ticks_the_client_skipped() {
        let mut p = Playback::new(0);
        p.receive(vec![InputEvent::Tick(controls(1.0))], 0).unwrap();
        assert_eq!(p.steps(2).len(), 1);
        // Nothing for a while: paused (others see the player stand still).
        for now in 3..10 {
            assert!(p.steps(now).is_empty());
        }
        // The client stalled and skipped ahead.
        p.receive(vec![InputEvent::Skip(7), InputEvent::Tick(controls(0.0)), InputEvent::Same], 10).unwrap();
        assert!(p.steps(10).is_empty(), "the margin first");
        assert!(p.steps(11).is_empty());
        assert_eq!(p.steps(12), vec![Step::Tick(controls(0.0))]);
        assert_eq!(p.played().map(|t| t.tick), Some(8));
        // Running again: the next tick is played at once, never more than one per tick.
        p.receive(vec![InputEvent::Same, InputEvent::Same], 13).unwrap();
        for now in 13..16 {
            assert_eq!(p.steps(now).len(), 1);
        }
        assert!(p.steps(16).is_empty());
        assert_eq!(p.played(), Some(PlayedTick { tick: 11, at: 15, wait: 2 }));
    }

    #[test]
    fn skipping_ticks_doesnt_lower_the_lead() {
        let mut p = Playback::new(0);
        // Six ticks arrive at once: they queue up, played from tick 2 on (a lead of 2).
        p.receive(vec![InputEvent::Tick(controls(1.0)); 6], 0).unwrap();
        for now in 2..8 {
            assert_eq!(p.steps(now).len(), 1);
        }
        assert_eq!(p.played(), Some(PlayedTick { tick: 5, at: 7, wait: 7 }));
        // The client stalled for 10 ticks and skipped them; its next tick arrived early.
        p.receive(vec![InputEvent::Skip(10), InputEvent::Tick(controls(0.0))], 8).unwrap();
        for now in 8..18 {
            assert!(p.steps(now).is_empty(), "not due until {}", 16 + 2);
        }
        assert_eq!(p.steps(18).len(), 1);
        assert_eq!(p.played().map(|t| (t.tick, t.at)), Some((16, 18)), "the same lead");
    }

    #[test]
    fn a_client_too_far_ahead_is_refused() {
        let mut p = Playback::new(0);
        assert!(p.receive(vec![InputEvent::Same; MAX_QUEUED_TICKS], 0).is_ok());
        assert!(p.receive(vec![InputEvent::Same], 0).is_err());
    }
}
