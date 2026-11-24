//! When the server's updates take effect (design doc §12, Time): a jitter buffer for
//! everything the client doesn't predict.
//!
//! The server sends one update per tick, at an even pace, but they arrive unevenly (jitter,
//! and changes in the delay). Shown as they arrive, a lamp a circuit flashes at a steady rate
//! would flash unevenly, and other players would move in jerks. So updates are held and applied
//! at an even pace instead: server tick T takes effect at the client's real time `T − offset`.
//! Every arrival is a sample of `server tick − real time`; the offset heads for the smallest
//! sample of the last [`ARRIVAL_WINDOW`] (the latest arrival) less [`PLAYOUT_MARGIN`], so every
//! update is on hand by the time it's due. It follows changes smoothly (by slewing: playout
//! runs at most [`PLAYOUT_SLEW`] faster or slower than real time), except large ones, which it
//! jumps.
//!
//! Whole updates are held, so that what they say stays consistent: other players, blocks and
//! items appear together as of the same server tick (a player pressing a button and the lamp it
//! lights are seen together), and every update still carries its acknowledgement.
//!
//! Real time here is the client's clock plus the drift its pacing caused (see `timing`), so the
//! playout doesn't speed up and slow down with the pace.

use super::ServerUpdate;
use std::collections::VecDeque;

/// How long arrival samples count (ticks of real time): a late arrival keeps the delay up for
/// this long.
const ARRIVAL_WINDOW: f64 = 120.0;
/// How long the latest-arriving update is held before it's due (ticks): enough for the next
/// one to arrive in time despite jitter the window hasn't seen.
const PLAYOUT_MARGIN: f64 = 1.0;
/// Fastest the offset changes while following the delay (ticks per tick): playout runs at most
/// this much faster or slower than real time.
const PLAYOUT_SLEW: f64 = 0.05;
/// A larger change in the offset than this (ticks) is jumped instead of slewed.
const PLAYOUT_JUMP: f64 = 30.0;

#[derive(Default)]
pub(super) struct Playout {
    /// Updates received and not yet due, oldest first.
    queue: VecDeque<ServerUpdate>,
    /// Recent arrivals: (real time received, server tick − real time), oldest first.
    arrivals: VecDeque<(f64, f64)>,
    /// Server tick T is due at real time `T − offset`. `None` until the first arrival.
    offset: Option<f64>,
    /// The server tick of the last update let through.
    shown: Option<u64>,
}

impl Playout {
    /// Takes in an update received at real time `real` (ticks).
    pub fn receive(&mut self, update: ServerUpdate, real: f64) {
        self.arrivals.push_back((real, update.tick as f64 - real));
        while self.arrivals.front().is_some_and(|&(at, _)| at + ARRIVAL_WINDOW < real) {
            self.arrivals.pop_front();
        }
        if self.offset.is_none() {
            self.offset = self.target();
        }
        self.queue.push_back(update);
    }

    /// Moves the offset one tick's worth towards where it's heading.
    pub fn tick(&mut self) {
        let (Some(offset), Some(target)) = (self.offset, self.target()) else { return };
        let gap = target - offset;
        self.offset =
            Some(if gap.abs() > PLAYOUT_JUMP { target } else { offset + gap.clamp(-PLAYOUT_SLEW, PLAYOUT_SLEW) });
    }

    /// The next update due by real time `real`, if any.
    pub fn due(&mut self, real: f64) -> Option<ServerUpdate> {
        let offset = self.offset?;
        let update = self.queue.pop_front_if(|update| update.tick as f64 <= real + offset)?;
        self.shown = Some(update.tick);
        Some(update)
    }

    /// How far (ticks, 0–1) real time `real` is through the tick after the last update let
    /// through: what is shown at `real` is that far from the state before that update to the
    /// state after it. (A tick behind the playout, so there is always a state to head for.)
    pub fn progress(&self, real: f64) -> f64 {
        match (self.offset, self.shown) {
            (Some(offset), Some(shown)) => (real + offset - shown as f64).clamp(0.0, 1.0),
            _ => 1.0,
        }
    }

    /// The offset playout heads for: the latest recent arrival, less the margin.
    fn target(&self) -> Option<f64> {
        let latest = self.arrivals.iter().map(|&(_, sample)| sample).min_by(f64::total_cmp)?;
        Some(latest - PLAYOUT_MARGIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(tick: u64) -> ServerUpdate {
        ServerUpdate { tick, ..ServerUpdate::default() }
    }

    /// Feeds updates (one per server tick) arriving after `delay(tick)` ticks, and returns the
    /// real time each was applied at, from tick 200 on.
    fn applied(delay: impl Fn(u64) -> f64) -> Vec<(u64, u64)> {
        let mut playout = Playout::default();
        let mut arrivals: Vec<(f64, u64)> = (0..600).map(|t| (t as f64 + delay(t), t)).collect();
        // A stream: nothing overtakes what was sent before.
        for i in 1..arrivals.len() {
            arrivals[i].0 = arrivals[i].0.max(arrivals[i - 1].0);
        }
        let mut next = arrivals.into_iter().peekable();
        let mut applied = Vec::new();
        for now in 0..600u64 {
            while let Some(&(when, tick)) = next.peek()
                && when <= now as f64
            {
                playout.receive(update(tick), now as f64);
                next.next();
            }
            playout.tick();
            while let Some(update) = playout.due(now as f64) {
                if now >= 200 {
                    applied.push((update.tick, now));
                }
            }
        }
        applied
    }

    #[test]
    fn jittery_arrivals_are_applied_at_an_even_pace() {
        // 10 ticks on the way, or up to 4 more.
        let applied = applied(|t| 10.0 + (t * 7919 % 5) as f64);
        assert!(applied.windows(2).all(|w| w[1].1 - w[0].1 == w[1].0 - w[0].0), "{applied:?}");
        let (tick, at) = applied[0];
        assert_eq!(at - tick, 10 + 4 + PLAYOUT_MARGIN as u64, "behind by the delay, jitter and margin");
    }

    #[test]
    fn a_step_in_the_delay_is_slewed_through() {
        // 10 ticks more from tick 300.
        let applied = applied(|t| if t < 300 { 5.0 } else { 15.0 });
        // The updates after the step can't be applied before they arrive: one pause. Then the
        // margin is restored by playing out slightly slower than real time (one tick's delay
        // spread over 20), not by another pause.
        let gaps: Vec<u64> = applied.windows(2).map(|w| w[1].1 - w[0].1).collect();
        let uneven: Vec<_> = gaps.iter().enumerate().filter(|&(_, &g)| g != 1).collect();
        assert!(matches!(uneven[..], [(_, 10 | 11), (_, 2)]), "{uneven:?}");
    }
}
