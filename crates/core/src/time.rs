//! Game time.
//!
//! The unit of game time is the **tick**, 1/[`TICKS_PER_SECOND`] of a second. All game
//! durations (growth, smelting, gate delays …) and saved timestamps are measured in ticks.
//!
//! The tick is a fixed unit, independent of how often the server actually steps. A future
//! reduced-rate mode would advance several ticks per step and scale per-step effects
//! accordingly, so saved times and game rules keep their meaning.

use std::time::Duration;

/// Ticks per real-time second.
pub const TICKS_PER_SECOND: u32 = 60;

/// Converts seconds to ticks, rounding to the nearest tick.
pub const fn ticks(seconds: f64) -> u64 {
    (seconds * TICKS_PER_SECOND as f64 + 0.5) as u64
}

/// Real-time length of one tick.
pub const TICK_DURATION: Duration = Duration::from_nanos(1_000_000_000 / TICKS_PER_SECOND as u64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        assert_eq!(ticks(1.0), TICKS_PER_SECOND as u64);
        assert_eq!(ticks(0.5), TICKS_PER_SECOND as u64 / 2);
        let second = TICK_DURATION * TICKS_PER_SECOND;
        assert!(std::time::Duration::from_secs(1) - second < std::time::Duration::from_micros(1));
    }
}
