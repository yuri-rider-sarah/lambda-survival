//! Other players, as the server shows them to a replica (design doc §12, Players).
//!
//! They can't be predicted, so they are shown as they were a little while ago: each player's
//! appearances are kept with the tick of their own client's clock they are from, and played
//! back a few ticks behind the latest, interpolating between them. The delay is a **jitter
//! buffer**: news of a player travels from their client to the server and on to this one, and
//! arrives unevenly. Each arrival gives a sample of `their tick − our clock`; playing back at
//! the smallest recent sample (the latest arrival) less [`PLAYBACK_MARGIN`] has every
//! appearance on hand by the time it's shown, however the arrivals jitter. The playback
//! follows changes in the delay smoothly (by slewing), except large ones, which it jumps.
//!
//! Timing each player by their own client's clock (which keeps pace with real time) rather
//! than by when the server received them smooths out the jitter on both legs of the way.
//!
//! The server sends an appearance only when it changed; a player not mentioned looks as last
//! sent.

use crate::player::{Appearance, PlayerId, Pose};
use glam::DVec3;
use lambda_world::WorldShape;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};

/// How long arrival samples count for the playback delay (ticks): a late arrival keeps the
/// delay up for this long.
const JITTER_WINDOW: u64 = 120;
/// How far behind the latest-arriving appearance playback runs (ticks): enough for the next
/// appearance to be on hand between ticks, and for one lost on the way.
const PLAYBACK_MARGIN: f64 = 2.0;
/// Fastest the playback delay changes while following the jitter (ticks per tick): playback
/// runs at most this much faster or slower than real time.
const PLAYBACK_SLEW: f64 = 0.05;
/// A larger change in the delay than this (ticks) is jumped instead of slewed.
const PLAYBACK_JUMP: f64 = 30.0;
/// Most appearances kept per player (a cap in case playback falls far behind).
const MAX_SAMPLES: usize = 240;

/// A change to another player, as the server reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlayerChange {
    /// Another player came into view (or joined).
    Entered { id: PlayerId, name: String },
    /// How a player in view looks as of tick `tick` of their own client's clock.
    Seen { id: PlayerId, tick: u64, appearance: Appearance },
    /// A player left the view (or the game).
    Left(PlayerId),
}

/// The other players in view.
#[derive(Default)]
pub(super) struct Others {
    players: FxHashMap<PlayerId, Other>,
}

struct Other {
    name: String,
    /// Appearances by their client's tick, oldest first.
    samples: VecDeque<(u64, Appearance)>,
    playback: Playback,
}

impl Others {
    /// Applies a change from the server, received at client tick `now`.
    pub fn apply(&mut self, change: PlayerChange, now: u64) {
        match change {
            PlayerChange::Entered { id, name } => {
                let other = Other { name, samples: VecDeque::new(), playback: Playback::default() };
                self.players.insert(id, other);
            }
            PlayerChange::Seen { id, tick, appearance } => {
                let Some(other) = self.players.get_mut(&id) else { return };
                if other.samples.back().is_some_and(|&(last, _)| tick <= last) {
                    return;
                }
                if other.samples.len() == MAX_SAMPLES {
                    other.samples.pop_front();
                }
                other.samples.push_back((tick, appearance));
                other.playback.arrived(tick, now);
            }
            PlayerChange::Left(id) => {
                self.players.remove(&id);
            }
        }
    }

    /// Moves playback on after client tick `now`, dropping appearances no longer needed.
    pub fn tick(&mut self, now: u64) {
        for other in self.players.values_mut() {
            other.playback.tick();
            let Some(offset) = other.playback.offset else { continue };
            let t = now as f64 + offset;
            while other.samples.len() >= 2 && other.samples[1].0 as f64 <= t {
                other.samples.pop_front();
            }
        }
    }

    /// The other players as shown at client time `clock` (ticks, fractional between ticks; not
    /// before the last [`tick`](Self::tick)).
    pub fn at(&self, clock: f64, shape: WorldShape) -> Vec<(PlayerId, Appearance)> {
        self.players.iter().filter_map(|(&id, other)| Some((id, other.at(clock, shape)?))).collect()
    }

    pub fn name(&self, id: PlayerId) -> Option<&str> {
        self.players.get(&id).map(|o| o.name.as_str())
    }
}

impl Other {
    fn at(&self, clock: f64, shape: WorldShape) -> Option<Appearance> {
        let t = clock + self.playback.offset?;
        let i = self.samples.partition_point(|&(tick, _)| tick as f64 <= t);
        Some(match (i.checked_sub(1).map(|i| &self.samples[i]), self.samples.get(i)) {
            (Some(&(t0, a)), Some(&(t1, b))) => lerp(a, b, ((t - t0 as f64) / (t1 - t0) as f64) as f32, shape),
            // Before the first: the first. After the last: as last seen.
            (None, Some(&(_, a))) | (Some(&(_, a)), None) => a,
            (None, None) => return None,
        })
    }
}

/// When a player's appearances are shown: at client time `clock`, the one from their tick
/// `clock + offset`.
#[derive(Default)]
struct Playback {
    /// Recent arrivals: (client tick when received, their tick − client tick), oldest first.
    arrivals: VecDeque<(u64, i64)>,
    /// `None` until the first arrival.
    offset: Option<f64>,
}

impl Playback {
    /// An appearance from their tick `tick` arrived at client tick `now`.
    fn arrived(&mut self, tick: u64, now: u64) {
        self.arrivals.push_back((now, tick as i64 - now as i64));
        while self.arrivals.front().is_some_and(|&(at, _)| at + JITTER_WINDOW < now) {
            self.arrivals.pop_front();
        }
        if self.offset.is_none() {
            self.offset = self.target();
        }
    }

    /// The offset playback is heading for: the latest recent arrival, less the margin.
    fn target(&self) -> Option<f64> {
        let latest = self.arrivals.iter().map(|&(_, sample)| sample).min()?;
        Some(latest as f64 - PLAYBACK_MARGIN)
    }

    /// Moves the offset one tick's worth towards the target.
    fn tick(&mut self) {
        let (Some(offset), Some(target)) = (self.offset, self.target()) else { return };
        let gap = target - offset;
        self.offset =
            Some(if gap.abs() > PLAYBACK_JUMP { target } else { offset + gap.clamp(-PLAYBACK_SLEW, PLAYBACK_SLEW) });
    }
}

/// Between two appearances, `alpha` (0–1) of the way from `a` to `b`. What can't be blended
/// (body state, hands, held item) is the nearer one's.
fn lerp(a: Appearance, b: Appearance, alpha: f32, shape: WorldShape) -> Appearance {
    let near = if alpha < 0.5 { a } else { b };
    let point = |p: DVec3, q: DVec3| {
        // The short way round, in case they crossed the world seam.
        let d = DVec3::new(shape.delta_x_f64(p.x, q.x), q.y - p.y, q.z - p.z);
        p + d * alpha as f64
    };
    let (p, q) = (a.pose, b.pose);
    let turn = (q.yaw - p.yaw + PI).rem_euclid(TAU) - PI;
    let pose = Pose {
        feet: point(p.feet, q.feet),
        eye: point(p.eye, q.eye),
        yaw: p.yaw + turn * alpha,
        pitch: p.pitch + (q.pitch - p.pitch) * alpha,
        swing: match (p.swing, q.swing) {
            (Some(s), Some(t)) if t >= s => Some(s + (t - s) * alpha),
            _ => near.pose.swing,
        },
        ..near.pose
    };
    Appearance { pose, ..near }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::BodyState;

    fn at(x: f64) -> Appearance {
        let feet = DVec3::new(x, 0.0, 0.0);
        let pose =
            Pose { feet, body: BodyState::Standing, eye: feet, yaw: 0.0, pitch: 0.0, breaking: None, swing: None };
        Appearance { pose, held: None }
    }

    fn x(others: &Others, clock: f64) -> f64 {
        let shape = WorldShape::new(8, 8).unwrap();
        others.at(clock, shape)[0].1.pose.feet.x
    }

    #[test]
    fn plays_back_smoothly_behind_jittery_arrivals() {
        let id = PlayerId(1);
        let mut others = Others::default();
        others.apply(PlayerChange::Entered { id, name: "Ann".into() }, 0);
        // Their tick t arrives at our tick t + 10, or up to 4 ticks later; they move 1 block a
        // tick.
        let delay = |t: u64| 10 + (t * 7919 % 5);
        let mut arrivals: Vec<(u64, u64)> = (0..400).map(|t| (t + delay(t), t)).collect();
        arrivals.sort();
        let mut next = arrivals.into_iter().peekable();
        let mut shown = Vec::new();
        for now in 0..400 {
            while let Some(&(when, t)) = next.peek()
                && when <= now
            {
                others.apply(PlayerChange::Seen { id, tick: t, appearance: at(t as f64) }, now);
                next.next();
            }
            others.tick(now);
            if now >= 200 {
                shown.push(x(&others, now as f64 + 0.5));
            }
        }
        // Behind the latest arrival by the jitter and the margin, moving at an even pace.
        let behind = 300.5 - shown[100];
        assert!(
            (10.0 + 4.0 + PLAYBACK_MARGIN - 0.01..=10.0 + 4.0 + PLAYBACK_MARGIN + 0.01).contains(&behind),
            "{behind}"
        );
        assert!(shown.windows(2).all(|w| (w[1] - w[0] - 1.0).abs() < 1e-6), "{shown:?}");
    }

    #[test]
    fn unchanged_players_stay_as_last_seen_and_leaving_removes_them() {
        let id = PlayerId(1);
        let mut others = Others::default();
        others.apply(PlayerChange::Entered { id, name: "Bo".into() }, 0);
        others.apply(PlayerChange::Seen { id, tick: 5, appearance: at(3.0) }, 8);
        for now in 8..100 {
            others.tick(now);
        }
        assert_eq!(x(&others, 99.0), 3.0);
        assert_eq!(others.name(id), Some("Bo"));
        others.apply(PlayerChange::Left(id), 100);
        assert!(others.at(100.0, WorldShape::new(8, 8).unwrap()).is_empty());
    }
}
