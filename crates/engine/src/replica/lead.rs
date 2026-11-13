//! The lead: how far the client's timeline runs ahead of the server's (design doc §12, Time).
//!
//! The client numbers ticks on its own clock. Every input it sends is stamped with its tick C,
//! and the server reports the tick S at which it applied it; `S − C` is a sample of the lead.
//! The estimate is the smallest recent sample plus a margin for jitter: following the minimum
//! means a latency spike stops counting as soon as it ends.

use std::collections::VecDeque;

/// How long samples count (ticks).
const LEAD_WINDOW: u64 = 60;
/// Added to the smallest recent sample, for jitter (ticks).
const LEAD_MARGIN: i64 = 2;

#[derive(Default)]
pub(super) struct Lead {
    /// (client tick when received, sample), oldest first.
    samples: VecDeque<(u64, i64)>,
    estimate: i64,
}

impl Lead {
    /// The server applies input the client stamped C at about server tick C + lead. (May be
    /// negative: the two clocks' numbering is only roughly aligned.)
    pub fn get(&self) -> i64 {
        self.estimate
    }

    /// Input the client stamped `client_tick` was applied by the server at `server_tick`;
    /// learned at client tick `now`.
    pub fn sample(&mut self, client_tick: u64, server_tick: u64, now: u64) {
        self.samples.push_back((now, server_tick as i64 - client_tick as i64));
        while self.samples.front().is_some_and(|&(at, _)| at + LEAD_WINDOW < now) {
            self.samples.pop_front();
        }
        let min = self.samples.iter().map(|&(_, s)| s).min().expect("just added one");
        self.estimate = min + LEAD_MARGIN;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_recent_minimum() {
        let mut lead = Lead::default();
        for now in 0..30 {
            lead.sample(now, now + 10, now);
        }
        assert_eq!(lead.get(), 10 + LEAD_MARGIN);
        // A spike doesn't raise it…
        lead.sample(30, 60, 30);
        assert_eq!(lead.get(), 10 + LEAD_MARGIN);
        // …but a lasting rise does, once the old samples have aged out.
        for now in 31..31 + LEAD_WINDOW + 1 {
            lead.sample(now, now + 20, now);
        }
        assert_eq!(lead.get(), 20 + LEAD_MARGIN);
        // A drop counts at once.
        lead.sample(200, 205, 200);
        assert_eq!(lead.get(), 5 + LEAD_MARGIN);
    }
}
