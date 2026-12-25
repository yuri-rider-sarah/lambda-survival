//! A player's movement: walking with physics, or free flight (a debug mode). When the eye
//! height changes (standing up from swimming, say), the eyes glide to their new height instead
//! of jumping.

use crate::physics::{self, Body, BodyState, MoveIntent, PLAYER_HALF_WIDTH, UpDown};
use crate::world::World;
use glam::{DVec2, DVec3};
use lambda_world::coords::{MAX_Z, MIN_Z};
use serde::{Deserialize, Serialize};

/// Free-flight speeds (blocks/s).
const FLY_SPEED: f64 = 12.0;
const FLY_SPEED_FAST: f64 = 60.0;
/// Time constant of the eyes gliding to their new height after it changes (seconds).
const EYE_HEIGHT_SMOOTHING: f64 = 0.08;
/// Below this offset (blocks), `eye_lag` snaps to zero so standing still doesn't mutate
/// `PlayerState` for a minute after crouching.
const EYE_LAG_EPSILON: f64 = 1e-5;
/// Ceiling for free flight above `MAX_Z` (blocks).
const FLY_MAX_Z_MARGIN: f64 = 256.0;

/// Movement controls. Horizontal movement is relative to where the player looks; what up and
/// down mean depends on the movement mode and the body's state.
#[derive(Default, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoveInput {
    /// Forward (1), back (-1) or neither.
    pub forward: f32,
    /// Right (1), left (-1) or neither.
    pub right: f32,
    pub vertical: UpDown,
    /// Faster flight.
    pub fast: bool,
    /// Free flight (a debug mode) instead of walking. The mode switches at the start of the
    /// next tick.
    pub fly: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MoveMode {
    Walk,
    Fly,
}

/// Everything about the movement that carries over from one tick to the next.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Movement {
    pub body: Body,
    pub mode: MoveMode,
    /// How far the eyes are above where the body's state puts them (blocks): the part of an eye
    /// height change not yet glided through.
    eye_lag: f64,
}

impl Movement {
    /// Standing (or hanging) with feet at `feet`.
    pub fn new(feet: DVec3) -> Self {
        Self { body: Body::player(feet), mode: MoveMode::Walk, eye_lag: 0.0 }
    }

    /// With feet at `feet`, the body in `state`, moving in `mode`.
    pub fn restore(feet: DVec3, state: BodyState, mode: MoveMode) -> Self {
        let mut movement = Self::new(feet);
        movement.body.state = state;
        movement.mode = mode;
        movement
    }

    /// Where the player sees from.
    pub fn eye(&self) -> DVec3 {
        self.body.pos + DVec3::Z * (self.body.eye_height() + self.eye_lag)
    }

    /// Moves the player so their eyes are at `eye`.
    pub fn place_eye(&mut self, eye: DVec3) {
        self.body.pos = eye - DVec3::Z * self.body.eye_height();
        self.body.vel = DVec3::ZERO;
        self.eye_lag = 0.0;
    }

    fn set_mode(&mut self, mode: MoveMode) {
        if mode == self.mode {
            return;
        }
        if mode == MoveMode::Fly {
            // Flight ignores collisions, so it can always stand.
            self.body.pos.z += self.body.eye_height() + self.eye_lag - BodyState::Standing.eye_height();
            self.body.state = BodyState::Standing;
            self.eye_lag = 0.0;
        }
        self.mode = mode;
        self.body.vel = DVec3::ZERO;
    }

    /// Advances by `dt` seconds. `yaw` is the look direction (radians, counter-clockwise from
    /// east).
    pub fn tick(&mut self, dt: f64, input: MoveInput, yaw: f32, world: &World) {
        self.set_mode(if input.fly { MoveMode::Fly } else { MoveMode::Walk });
        let (sin, cos) = libm::sincos(yaw as f64);
        let forward = DVec2::new(cos, sin);
        let right = DVec2::new(sin, -cos);
        // Clamp length instead of normalizing so fractional/analog input speeds work.
        let direction = (forward * input.forward as f64 + right * input.right as f64).clamp_length_max(1.0);

        match self.mode {
            MoveMode::Fly => {
                let speed = if input.fast { FLY_SPEED_FAST } else { FLY_SPEED };
                let velocity = direction.extend(input.vertical.net() as f64).clamp_length_max(1.0) * speed;
                self.body.pos += velocity * dt;
                self.body.pos.z = self.body.pos.z.clamp(MIN_Z as f64, MAX_Z as f64 + FLY_MAX_Z_MARGIN);
            }
            MoveMode::Walk => {
                // Wait for the ground to arrive before simulating.
                if !world.is_loaded_at(self.body.pos.x, self.body.pos.y) {
                    return;
                }
                let intent = MoveIntent { direction, vertical: input.vertical };
                let (eye_height, eye) = (self.body.eye_height(), self.eye().z);
                physics::step(&mut self.body, intent, dt, world, world.blocks());
                if self.body.eye_height() != eye_height {
                    // Keep the eyes where they were (give or take this tick's movement).
                    self.eye_lag = eye - self.body.pos.z - self.body.eye_height();
                }
                self.eye_lag *= libm::exp(-dt / EYE_HEIGHT_SMOOTHING);
                if self.eye_lag.abs() < EYE_LAG_EPSILON {
                    self.eye_lag = 0.0;
                }
            }
        }
        let shape = world.shape();
        self.body.pos.x = shape.wrap_x_f64(self.body.pos.x);
        let (min_y, max_y) =
            (shape.min_block_y() as f64 + PLAYER_HALF_WIDTH, shape.max_block_y() as f64 - PLAYER_HALF_WIDTH);
        self.body.pos.y = self.body.pos.y.clamp(min_y, max_y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::time::TICK_DURATION;
    use lambda_world::{ChunkColumn, ChunkPos, Content, LocalPos, WorldShape};
    use std::sync::Arc;

    /// A world with one loaded column of stone up to z = 10.
    fn world() -> World {
        let content = Content::load_default().unwrap();
        let stone = content.blocks.default_state_of("granite");
        let mut column = ChunkColumn::empty(ChunkPos::new(0, 0));
        for x in 0..32 {
            for y in 0..32 {
                for z in 0..=10 {
                    column.set_natural(LocalPos::new(x, y, z), stone);
                }
            }
        }
        let mut world = World::new(WorldShape::new(8, 8).unwrap(), content.blocks.clone());
        world.insert(Arc::new(column), false);
        world
    }

    fn dt() -> f64 {
        TICK_DURATION.as_secs_f64()
    }

    #[test]
    fn falls_onto_the_ground_and_walks() {
        let world = world();
        let mut player = Movement::new(DVec3::new(16.5, 16.5, 30.0));
        for _ in 0..120 {
            player.tick(dt(), MoveInput::default(), 0.0, &world);
        }
        assert!(player.body.on_ground);
        assert!((player.body.pos.z - 11.0).abs() < 1e-3, "feet on the top block: {}", player.body.pos.z);
        assert!((player.eye().z - 11.0 - physics::PLAYER_EYE_HEIGHT).abs() < 1e-3);

        // Facing north (yaw 90°), walking forward for half a second.
        let forward = MoveInput { forward: 1.0, ..Default::default() };
        for _ in 0..30 {
            player.tick(dt(), forward, std::f32::consts::FRAC_PI_2, &world);
        }
        assert!(player.body.pos.y > 17.5 && (player.body.pos.x - 16.5).abs() < 1e-6);
    }

    #[test]
    fn waits_for_its_column_and_flies_freely() {
        let world = world();
        let start = DVec3::new(100.5, 100.5, 30.0); // column not loaded
        let mut player = Movement::new(start);
        for _ in 0..60 {
            player.tick(dt(), MoveInput::default(), 0.0, &world);
        }
        assert_eq!(player.body.pos, start, "no falling into unloaded terrain");

        let up = MoveInput { vertical: UpDown::UP, fly: true, ..Default::default() };
        for _ in 0..30 {
            player.tick(dt(), up, 0.0, &world);
        }
        assert!((player.body.pos.z - (30.0 + FLY_SPEED * 0.5)).abs() < 0.3);
    }
}
