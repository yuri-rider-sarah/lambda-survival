//! How fast the client's clock runs (design doc §12, Time).
//!
//! The server plays back the client's ticks at most one per server tick, never faster than real
//! time, so a client can't gain anything by running fast. When the next tick hasn't arrived,
//! playback pauses until it has (and has waited a small margin, for jitter). After a delay
//! spike, the ticks queued at the server therefore wait longer than they need to: everything
//! the player does takes effect late on the server. The server reports how long each tick
//! waited beyond its margin (`Played::surplus`); while even the least of the recent ones did,
//! the client runs its clock slightly slow, so its ticks arrive later and the queue shrinks.
//! (As in Overwatch's input buffer control, where the server steers the client's simulation
//! rate.)

use std::collections::VecDeque;

/// How long the server's reports count (ticks): the clock slows only once no tick in this long
/// arrived just in time.
const PACE_WINDOW: u64 = 120;
/// How much slower than real time the clock runs while the server's queue is too long
/// (fraction): it shrinks by this many ticks per tick.
const PACE_SLEW: f64 = 0.05;

#[derive(Default)]
pub(super) struct Pace {
    /// (client tick when received, surplus), oldest first.
    samples: VecDeque<(u64, i64)>,
}

impl Pace {
    /// The server reported, at client tick `now`, how long a tick waited beyond its margin.
    pub fn sample(&mut self, surplus: i64, now: u64) {
        self.samples.push_back((now, surplus));
        while self.samples.front().is_some_and(|&(at, _)| at + PACE_WINDOW < now) {
            self.samples.pop_front();
        }
    }

    /// How fast the client's clock should run (1 is real time).
    pub fn rate(&self) -> f64 {
        let least = self.samples.iter().map(|&(_, surplus)| surplus).min();
        if least.is_some_and(|s| s > 0) { 1.0 - PACE_SLEW } else { 1.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slows_down_only_while_every_recent_tick_waited_too_long() {
        let mut pace = Pace::default();
        assert_eq!(pace.rate(), 1.0);
        for now in 0..100 {
            pace.sample(if now == 50 { 0 } else { 5 }, now);
        }
        assert_eq!(pace.rate(), 1.0, "one tick arrived just in time");
        for now in 100..=50 + PACE_WINDOW + 1 {
            pace.sample(5, now);
        }
        assert_eq!(pace.rate(), 1.0 - PACE_SLEW);
        pace.sample(-1, 200);
        assert_eq!(pace.rate(), 1.0);
    }
}
