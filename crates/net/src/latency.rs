//! Simulated latency that changes over time, to try out how the game copes with a network whose
//! delay steps or drifts (`--simulate-latency` and friends).
//!
//! A profile is a cycle of delays, each lasting the same time. Written
//! `<ms>[(,|~)<ms>]...[@<seconds>]`: `,` steps to the next delay at the end of a segment, `~`
//! ramps to it over the segment; after the last, the cycle starts again with a step. `@` sets
//! each segment's length ([`DEFAULT_SEGMENT`] if not given). For example `50` is a constant
//! 50 ms; `50,200@3` alternates between 50 and 200 ms every 3 s; `50~200~50@10` rises from 50
//! to 200 ms over 10 s, falls back over the next 10 s, then stays at 50 ms for 10 s.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

/// How long each delay of a profile lasts unless `@` says otherwise.
const DEFAULT_SEGMENT: Duration = Duration::from_secs(5);
/// Shortest segment length accepted so division by segment length never overflows or spins.
const MIN_SEGMENT: Duration = Duration::from_millis(1);

/// A delay as a function of the time since the connection started.
#[derive(Clone, Debug, PartialEq)]
pub struct Latency {
    /// The delays (ms), each with whether it ramps to the next.
    points: Vec<(f64, bool)>,
    segment: Duration,
}

impl Latency {
    /// The same delay all the time.
    pub fn constant(delay: Duration) -> Self {
        Self { points: vec![(delay.as_secs_f64() * 1000.0, false)], segment: DEFAULT_SEGMENT }
    }

    /// Whether this never delays anything.
    pub fn is_zero(&self) -> bool {
        self.points.iter().all(|&(ms, _)| ms == 0.0)
    }

    /// Whether the delay never changes.
    pub fn is_constant(&self) -> bool {
        self.points.len() == 1
    }

    /// The delay `elapsed` after the start.
    pub fn at(&self, elapsed: Duration) -> Duration {
        let (i, fraction) = self.position(elapsed);
        let (ms, ramp) = self.points[i];
        let ms = if ramp {
            let next = self.points[(i + 1) % self.points.len()].0;
            ms + (next - ms) * fraction
        } else {
            ms
        };
        Duration::try_from_secs_f64((ms / 1000.0).max(0.0)).unwrap_or(Duration::ZERO)
    }

    /// Which segment of the profile `elapsed` falls in (counting repeats of the cycle).
    pub(crate) fn segment(&self, elapsed: Duration) -> u64 {
        (elapsed.as_secs_f64() / self.segment.as_secs_f64()) as u64
    }

    /// The point a segment starts from, and how far through it `elapsed` is (0–1).
    fn position(&self, elapsed: Duration) -> (usize, f64) {
        let segments = elapsed.as_secs_f64() / self.segment.as_secs_f64();
        ((segments as u64 % self.points.len() as u64) as usize, segments.fract())
    }

    /// What the delay does during the segment `elapsed` falls in (for logging).
    pub(crate) fn describe_at(&self, elapsed: Duration) -> String {
        let (i, _) = self.position(elapsed);
        match self.points[i] {
            (ms, true) => {
                let next = self.points[(i + 1) % self.points.len()].0;
                let dir = if next < ms { "falling" } else { "rising" };
                format!("{ms} ms {dir} to {next} ms")
            }
            (ms, false) => format!("{ms} ms"),
        }
    }
}

impl FromStr for Latency {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (points, segment) = match s.split_once('@') {
            Some((points, seconds)) => {
                let seconds: f64 = seconds.parse().map_err(|_| format!("bad segment length `{seconds}`"))?;
                let segment =
                    Duration::try_from_secs_f64(seconds).map_err(|_| format!("invalid segment length `{seconds}`"))?;
                if segment < MIN_SEGMENT {
                    return Err(format!("the segment length must be at least 1 ms, not `{seconds}`"));
                }
                (points, segment)
            }
            None => (s, DEFAULT_SEGMENT),
        };
        let mut parsed = Vec::new();
        let mut rest = points;
        loop {
            let end = rest.find([',', '~']).unwrap_or(rest.len());
            let ms: f64 = rest[..end].parse().map_err(|_| format!("bad delay `{}` (ms)", &rest[..end]))?;
            if !(ms >= 0.0 && ms.is_finite()) {
                return Err(format!("delays can't be negative: `{ms}`"));
            }
            let ramp = rest[end..].starts_with('~');
            parsed.push((ms, ramp));
            if end == rest.len() {
                break;
            }
            rest = &rest[end + 1..];
        }
        Ok(Self { points: parsed, segment })
    }
}

impl fmt::Display for Latency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, &(ms, ramp)) in self.points.iter().enumerate() {
            let last = i + 1 == self.points.len();
            write!(
                f,
                "{ms}{}",
                if last {
                    ""
                } else if ramp {
                    "~"
                } else {
                    ","
                }
            )?;
        }
        if self.points.len() > 1 {
            write!(f, "@{}", self.segment.as_secs_f64())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(latency: &Latency, seconds: f64) -> f64 {
        latency.at(Duration::from_secs_f64(seconds)).as_secs_f64() * 1000.0
    }

    #[test]
    fn steps_and_ramps_through_the_cycle() {
        let constant: Latency = "50".parse().unwrap();
        assert_eq!(ms(&constant, 0.0), 50.0);
        assert_eq!(ms(&constant, 1000.0), 50.0);
        assert_eq!(constant, Latency::constant(Duration::from_millis(50)));

        let steps: Latency = "50,200@3".parse().unwrap();
        assert_eq!(ms(&steps, 2.9), 50.0);
        assert_eq!(ms(&steps, 3.1), 200.0);
        assert_eq!(ms(&steps, 6.1), 50.0, "the cycle repeats");

        let ramps: Latency = "50~200~50@10".parse().unwrap();
        assert!((ms(&ramps, 5.0) - 125.0).abs() < 1e-6);
        assert!((ms(&ramps, 15.0) - 125.0).abs() < 1e-6);
        assert_eq!(ms(&ramps, 25.0), 50.0, "the last holds, then steps to the first");
        assert_eq!(ramps.to_string(), "50~200~50@10");
    }

    #[test]
    fn refuses_nonsense() {
        for bad in ["", "-5", "50,", "50,x", "50@0", "50@-1", "a~b"] {
            assert!(bad.parse::<Latency>().is_err(), "{bad}");
        }
    }
}
