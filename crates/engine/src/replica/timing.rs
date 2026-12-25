//! The client's timeline against the server's (design doc §12, Time): the lead, and how fast
//! the client's clock runs.
//!
//! The client numbers ticks on its own clock. The server plays back the client's tick C at its
//! own tick S, at most one per server tick, and reports both, with how long C's controls waited
//! there for their turn.
//!
//! **The lead** is `S − C` of the last tick played. It is exact, not an estimate, and only
//! rises, when playback pauses because the next tick arrived late (by how late it was; the
//! server never plays a tick earlier than the lead so far makes it due, so skipped ticks don't
//! lower it).
//!
//! **The pace** keeps the wait at the server short, but long enough for ticks to arrive in
//! time despite jitter: the latest arrival of the last [`DELAY_WINDOW`] should wait
//! [`TARGET_WAIT`]. The client runs its clock up to [`MAX_PACE_CHANGE`] faster or slower than
//! real time to get there: faster while the delay to the server rises (its ticks set out
//! sooner, so playback needn't pause), slower after it fell (so they don't wait longer than
//! needed). (As in Overwatch's input-buffer control, where the server steers the rate at which
//! the client simulates.)
//!
//! The reports are about a round trip old, and the pace has acted meanwhile, so comparing them
//! with the target directly would overshoot and oscillate. Instead the client remembers how far
//! pacing had moved its clock from real time when it sent each tick (`drift`): that turns each
//! report into a sample of the delay alone, which pacing doesn't change, and the wait of the
//! next tick it sends follows from the delay and the drift now.

use crate::sync::MAX_HISTORY_TICKS;
use std::collections::VecDeque;

/// How long the delay of a late arrival counts (ticks): the pace aims for the latest arrival in
/// this long to wait [`TARGET_WAIT`].
const DELAY_WINDOW: u64 = 120;
/// How long the latest-arriving tick should wait at the server before it is played (ticks):
/// a margin for jitter beyond what the window has seen.
const TARGET_WAIT: f64 = 2.0;
/// How much of the difference from [`TARGET_WAIT`] the pace makes up per tick (fraction).
const PACE_GAIN: f64 = 0.02;
/// Most the clock runs faster or slower than real time (fraction).
const MAX_PACE_CHANGE: f64 = 0.05;
/// Differences from [`TARGET_WAIT`] up to this are left alone (ticks), so that the clock runs
/// at real time when close enough rather than following every tick of rounding.
const PACE_DEADBAND: f64 = 0.5;

#[derive(Default)]
pub(super) struct Timing {
    /// `S − C` of the last tick the server played (0 until it has played one).
    lead: i64,
    /// Client tick last reported played (prevents repeated teleport updates while paused from
    /// skewing `lead` or `delays`).
    last_played_tick: Option<u64>,
    /// How far pacing has moved the clock behind real time (ticks; negative: ahead).
    drift: f64,
    /// Real time at the start of the most recently ticked client tick.
    last_tick_real: f64,
    /// Value of `Replica::clock()` immediately after the most recently ticked client tick.
    last_tick_clock: u64,
    /// The ticks sent and not yet reported played: (client tick, `drift` when it was sent).
    unplayed: VecDeque<(u64, f64)>,
    /// Recent delays of ticks to the server, without the drift: (client tick when learned,
    /// the server tick it arrived at less the tick and its drift), oldest first.
    delays: VecDeque<(u64, f64)>,
}

impl Timing {
    /// The server plays back the client's tick C at server tick C + lead. (May be negative:
    /// the two clocks' numbering is only roughly aligned.)
    pub fn lead(&self) -> i64 {
        self.lead
    }

    /// Real time (ticks, on the client's clock's scale) at integer tick `tick` (at the start of
    /// that tick, before `ticked` advances `drift`).
    pub fn real_at_tick(&self, tick: u64) -> f64 {
        tick as f64 + self.drift
    }

    /// Real time (ticks) at fractional render clock `clock` (in `[clock_after_tick,
    /// clock_after_tick + 1)`), aligned with the start of the tick just simulated and scaled by
    /// the current pacing rate.
    pub fn real_for_render(&self, clock: f64) -> f64 {
        self.last_tick_real + (clock - self.last_tick_clock as f64) / self.rate()
    }

    /// How fast the client's clock should run (1 is real time).
    pub fn rate(&self) -> f64 {
        let Some(delay) = self.delays.iter().map(|&(_, delay)| delay).max_by(f64::total_cmp) else {
            return 1.0;
        };
        let wait = self.lead as f64 - self.drift - delay;
        let error = wait - TARGET_WAIT;
        if error.abs() <= PACE_DEADBAND {
            1.0
        } else {
            1.0 - (error * PACE_GAIN).clamp(-MAX_PACE_CHANGE, MAX_PACE_CHANGE)
        }
    }

    /// The client simulated its tick `tick` and sent its controls (at the current rate).
    pub fn ticked(&mut self, tick: u64) {
        self.last_tick_real = tick as f64 + self.drift;
        self.last_tick_clock = tick + 1;
        if self.unplayed.len() == MAX_HISTORY_TICKS {
            self.unplayed.pop_front();
        }
        self.unplayed.push_back((tick, self.drift));
        self.advance(1);
    }

    /// The client's clock skipped `ticks` (at the current rate).
    pub fn skipped(&mut self, ticks: u64) {
        self.advance(ticks);
    }

    fn advance(&mut self, ticks: u64) {
        self.drift += ticks as f64 * (1.0 / self.rate() - 1.0);
    }

    /// The server played the client's tick `tick` at its tick `at`, after it waited `wait`
    /// ticks there; learned at client tick `now`.
    pub fn played(&mut self, tick: u64, at: u64, wait: u64, now: u64) {
        // Ignore repeated reports of the same client tick (e.g. a server-side teleport while
        // playback is paused): those aren't new playback progress.
        if self.last_played_tick == Some(tick) {
            return;
        }
        self.last_played_tick = Some(tick);
        self.lead = (at as i128 - tick as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        while self.unplayed.front().is_some_and(|&(t, _)| t < tick) {
            self.unplayed.pop_front();
        }
        if let Some((_, drift)) = self.unplayed.pop_front_if(|&mut (t, _)| t == tick) {
            let arrived = at as f64 - wait as f64;
            self.delays.push_back((now, arrived - tick as f64 - drift));
        }
        while self.delays.front().is_some_and(|&(learned, _)| learned + DELAY_WINDOW < now) {
            self.delays.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::PLAYBACK_MARGIN;

    /// Simulation steps per tick of real time.
    const STEPS: u64 = 16;

    struct Run {
        /// Server ticks at which playback paused, after the start.
        pauses: Vec<u64>,
        /// The lead, and how long ticks waited at the server, at the end.
        lead: i64,
        wait: u64,
        rate: f64,
    }

    /// A client and a server (as `lambda_net`'s playback plays back) for `ticks` ticks of real
    /// time, with one-way delays (ticks) as functions of real time.
    fn run(ticks: u64, upload: impl Fn(f64) -> f64, download: impl Fn(f64) -> f64) -> Run {
        let mut timing = Timing::default();
        let (mut due, mut clock) = (0.0, 0u64);
        // In flight to the server: (arrival time, client tick); queued there: (arrived, tick).
        let mut to_server: VecDeque<(f64, u64)> = VecDeque::new();
        let mut queue: VecDeque<(u64, u64)> = VecDeque::new();
        // In flight to the client: (arrival time, tick, at, wait).
        let mut to_client: VecDeque<(f64, u64, u64, u64)> = VecDeque::new();
        let mut running = false;
        let mut run = Run { pauses: Vec::new(), lead: 0, wait: 0, rate: 1.0 };
        for step in 0..ticks * STEPS {
            let now = step as f64 / STEPS as f64;
            due += timing.rate() / STEPS as f64;
            while clock < due as u64 {
                while to_client.front().is_some_and(|m| m.0 <= now) {
                    let (_, tick, at, wait) = to_client.pop_front().unwrap();
                    timing.played(tick, at, wait, clock);
                }
                timing.ticked(clock);
                // A stream: nothing overtakes what was sent before.
                let arrival = to_server.back().map_or(0.0, |m| m.0).max(now + upload(now));
                to_server.push_back((arrival, clock));
                clock += 1;
            }
            if step % STEPS == 0 {
                let server = step / STEPS;
                while to_server.front().is_some_and(|m| m.0 <= now) {
                    queue.push_back((server, to_server.pop_front().unwrap().1));
                }
                match queue.front() {
                    Some(&(arrived, tick)) if running || server >= arrived + PLAYBACK_MARGIN => {
                        queue.pop_front();
                        running = true;
                        run.wait = server - arrived;
                        let arrival = to_client.back().map_or(0.0, |m| m.0).max(now + download(now));
                        to_client.push_back((arrival, tick, server, run.wait));
                    }
                    _ => {
                        if running && server > 200 {
                            run.pauses.push(server);
                        }
                        running = false;
                    }
                }
            }
        }
        run.lead = timing.lead();
        run.rate = timing.rate();
        run
    }

    fn step_at(t: f64, before: f64, after: f64) -> impl Fn(f64) -> f64 {
        move |now| if now < t { before } else { after }
    }

    #[test]
    fn settles_at_the_target_wait() {
        let run = run(1000, |_| 5.0, |_| 5.0);
        assert!(run.pauses.is_empty(), "{:?}", run.pauses);
        assert_eq!(run.rate, 1.0);
        assert!(run.wait.abs_diff(TARGET_WAIT as u64) <= 1, "waited {}", run.wait);
    }

    #[test]
    fn a_rising_delay_speeds_the_clock_up_instead_of_pausing_playback() {
        // From 3 to 15 ticks over 500 ticks (12 ms more per second).
        let rising = |now: f64| 3.0 + 12.0 * ((now - 500.0) / 500.0).clamp(0.0, 1.0);
        let run = run(2000, rising, |_| 3.0);
        assert!(run.pauses.is_empty(), "paused at {:?}", run.pauses);
        assert!(run.wait.abs_diff(TARGET_WAIT as u64) <= 1, "waited {}", run.wait);
    }

    #[test]
    fn a_step_up_pauses_once_and_raises_the_lead_by_the_step() {
        let before = run(1000, |_| 3.0, |_| 3.0).lead;
        let run = run(2000, step_at(1000.0, 3.0, 15.0), |_| 3.0);
        assert!(run.pauses.len() == 1, "paused at {:?}", run.pauses);
        assert!((run.lead - before - 12).abs() <= 1, "lead {before} → {}", run.lead);
        assert_eq!(run.rate, 1.0);
        assert!(run.wait.abs_diff(TARGET_WAIT as u64) <= 1, "waited {}", run.wait);
    }

    #[test]
    fn after_a_step_down_the_wait_shrinks_back() {
        let run = run(2000, step_at(500.0, 15.0, 3.0), |_| 3.0);
        assert!(run.pauses.is_empty(), "paused at {:?}", run.pauses);
        assert_eq!(run.rate, 1.0);
        assert!(run.wait.abs_diff(TARGET_WAIT as u64) <= 1, "waited {}", run.wait);
    }

    #[test]
    fn the_delay_back_changes_nothing() {
        let steady = run(1000, |_| 5.0, |_| 5.0);
        for download in [step_at(500.0, 5.0, 20.0), step_at(500.0, 20.0, 5.0)] {
            let run = run(1000, |_| 5.0, download);
            assert!(run.pauses.is_empty(), "paused at {:?}", run.pauses);
            assert_eq!(run.lead, steady.lead);
            assert_eq!(run.rate, 1.0);
        }
    }
}
