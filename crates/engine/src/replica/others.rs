//! Other players, as the server shows them to a replica (design doc §12, Players).
//!
//! They can't be predicted, so they are shown as the server last simulated them. The server's
//! updates take effect at an even pace (see `playout`), one server tick at a time, so each
//! player's appearance is kept from before and after the last update applied, and drawn
//! between the two as real time moves through that tick (as the local player's eye is
//! between its last two ticks).
//!
//! The server sends an appearance only when it changed; a player not mentioned looks as
//! before.

use crate::player::{Appearance, PlayerId, Pose};
use glam::DVec3;
use lambda_world::WorldShape;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

/// A change to another player, as the server reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlayerChange {
    /// Another player came into view (or joined).
    Entered { id: PlayerId, name: String },
    /// How a player in view looks now (as of the update's tick).
    Seen { id: PlayerId, appearance: Appearance },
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
    /// How they looked before the last update applied, and after it. `None` until seen.
    before: Option<Appearance>,
    after: Option<Appearance>,
}

impl Others {
    /// Starts applying the next update: what was shown after the last becomes what this one
    /// changes from.
    pub fn next_update(&mut self) {
        for other in self.players.values_mut() {
            other.before = other.after;
        }
    }

    /// Applies a change from the server (as of the update being applied).
    pub fn apply(&mut self, change: PlayerChange) {
        match change {
            PlayerChange::Entered { id, name } => {
                self.players.insert(id, Other { name, before: None, after: None });
            }
            PlayerChange::Seen { id, appearance } => {
                if let Some(other) = self.players.get_mut(&id) {
                    other.after = Some(appearance);
                }
            }
            PlayerChange::Left(id) => {
                self.players.remove(&id);
            }
        }
    }

    /// The other players, `progress` (0–1) of the way from before the last update applied to
    /// after it.
    pub fn at(&self, progress: f64, shape: WorldShape) -> Vec<(PlayerId, Appearance)> {
        let shown = |other: &Other| {
            let after = other.after?;
            Some(match other.before {
                Some(before) => lerp(before, after, progress as f32, shape),
                None => after,
            })
        };
        self.players.iter().filter_map(|(&id, other)| Some((id, shown(other)?))).collect()
    }

    pub fn name(&self, id: PlayerId) -> Option<&str> {
        self.players.get(&id).map(|o| o.name.as_str())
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

    fn x(others: &Others, progress: f64) -> f64 {
        others.at(progress, WorldShape::new(8, 8).unwrap())[0].1.pose.feet.x
    }

    #[test]
    fn drawn_between_the_last_two_updates_and_as_before_when_not_mentioned() {
        let id = PlayerId(1);
        let mut others = Others::default();
        others.next_update();
        others.apply(PlayerChange::Entered { id, name: "Bo".into() });
        assert!(others.at(0.5, WorldShape::new(8, 8).unwrap()).is_empty(), "not seen yet");
        others.apply(PlayerChange::Seen { id, appearance: at(3.0) });
        assert_eq!(x(&others, 0.0), 3.0, "nothing to come from");
        others.next_update();
        others.apply(PlayerChange::Seen { id, appearance: at(4.0) });
        assert_eq!(x(&others, 0.25), 3.25);
        // Standing still: not mentioned, so not moving.
        others.next_update();
        assert_eq!(x(&others, 0.5), 4.0);
        assert_eq!(others.name(id), Some("Bo"));
        others.apply(PlayerChange::Left(id));
        assert!(others.at(0.5, WorldShape::new(8, 8).unwrap()).is_empty());
    }
}
