//! The local player's movement: walking with physics, or free flight (a debug mode).
//!
//! Physics runs at the fixed game tick rate; the camera is interpolated between ticks so
//! movement looks smooth at any frame rate. When the player's eye height changes (standing up
//! from swimming, say), the eyes glide to their new height instead of jumping.

use crate::world::ClientWorld;
use glam::{DVec2, DVec3};
use lambda_core::physics::{self, Body, BodyState, MoveIntent};
use lambda_core::time::TICK_DURATION;

/// Free-flight speeds (blocks/s).
const FLY_SPEED: f64 = 12.0;
const FLY_SPEED_FAST: f64 = 60.0;
/// Most physics ticks run in one frame; after a longer stall the player just slows down
/// rather than the game freezing to catch up.
const MAX_TICKS_PER_FRAME: u32 = 10;
/// Time constant of the eyes gliding to their new height after it changes (seconds).
const EYE_HEIGHT_SMOOTHING: f64 = 0.08;

/// Movement keys for one frame, relative to where the player looks.
#[derive(Default, Clone, Copy)]
pub struct MoveInput {
    pub forward: f32,
    pub right: f32,
    /// Space: jump, swim up, drop off a ledge while crawling, fly up. Separate from `down`, since
    /// both can be held at once.
    pub up: bool,
    /// Shift: crawl, dive, fly down.
    pub down: bool,
    /// Faster flight.
    pub fast: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MoveMode {
    Walk,
    Fly,
}

pub struct Player {
    pub body: Body,
    pub mode: MoveMode,
    /// Eye position at the previous tick, for interpolation.
    previous_eye: DVec3,
    /// How far the eyes are drawn above where the body's state puts them (blocks): the part of
    /// an eye height change not yet glided through.
    eye_lag: f64,
    /// Time not yet simulated, in seconds (less than one tick).
    accumulator: f64,
}

impl Player {
    /// A player standing (or hanging) with feet at `feet`.
    pub fn new(feet: DVec3) -> Self {
        let body = Body::player(feet);
        let previous_eye = feet + DVec3::Z * body.eye_height();
        Self { body, mode: MoveMode::Walk, previous_eye, eye_lag: 0.0, accumulator: 0.0 }
    }

    /// Moves the player so their eyes are at `eye`.
    pub fn place_eye(&mut self, eye: DVec3) {
        self.body.pos = eye - DVec3::Z * self.body.eye_height();
        self.body.vel = DVec3::ZERO;
        self.eye_lag = 0.0;
        self.previous_eye = eye;
    }

    pub fn toggle_fly(&mut self) {
        self.mode = match self.mode {
            MoveMode::Walk => {
                // Flight ignores collisions, so it can always stand.
                self.body.pos.z += self.body.eye_height() + self.eye_lag - BodyState::Standing.eye_height();
                self.body.state = BodyState::Standing;
                self.eye_lag = 0.0;
                MoveMode::Fly
            }
            MoveMode::Fly => MoveMode::Walk,
        };
        self.body.vel = DVec3::ZERO;
    }

    /// Advances by `dt` seconds of real time. `yaw` is the look direction (radians,
    /// counter-clockwise from east).
    pub fn update(&mut self, dt: f64, input: MoveInput, yaw: f32, world: &ClientWorld) {
        let tick = TICK_DURATION.as_secs_f64();
        self.accumulator += dt;
        let mut ticks = 0;
        while self.accumulator >= tick {
            self.accumulator -= tick;
            ticks += 1;
            if ticks > MAX_TICKS_PER_FRAME {
                self.accumulator = 0.0;
                break;
            }
            self.previous_eye = self.current_eye();
            self.tick(tick, input, yaw, world);
        }
    }

    /// Eye position for rendering, interpolated between the last two ticks.
    pub fn eye(&self, world: &ClientWorld) -> DVec3 {
        let alpha = self.accumulator / TICK_DURATION.as_secs_f64();
        let shape = world.shape();
        let current = self.current_eye();
        let mut p = self.previous_eye.lerp(current, alpha);
        // Interpolate X the short way round, in case a tick crossed the world seam.
        p.x = self.previous_eye.x + shape.delta_x_f64(self.previous_eye.x, current.x) * alpha;
        p
    }

    /// Eye position at the latest tick.
    fn current_eye(&self) -> DVec3 {
        self.body.pos + DVec3::Z * (self.body.eye_height() + self.eye_lag)
    }

    fn tick(&mut self, dt: f64, input: MoveInput, yaw: f32, world: &ClientWorld) {
        let (sin, cos) = (yaw as f64).sin_cos();
        let forward = DVec2::new(cos, sin);
        let right = DVec2::new(sin, -cos);
        let direction = (forward * input.forward as f64 + right * input.right as f64).normalize_or_zero();

        match self.mode {
            MoveMode::Fly => {
                let speed = if input.fast { FLY_SPEED_FAST } else { FLY_SPEED };
                let vertical = input.up as i32 - input.down as i32;
                let velocity = direction.extend(vertical as f64).normalize_or_zero() * speed;
                self.body.pos += velocity * dt;
            }
            MoveMode::Walk => {
                // Wait for the ground to arrive before simulating.
                if !world.is_loaded_at(self.body.pos.x, self.body.pos.y) {
                    return;
                }
                let intent = MoveIntent { direction, jump: input.up, dive: input.down };
                let (eye_height, eye) = (self.body.eye_height(), self.current_eye().z);
                physics::step(&mut self.body, intent, dt, world, world.blocks());
                if self.body.eye_height() != eye_height {
                    // Keep the eyes where they were (give or take this tick's movement).
                    self.eye_lag = eye - self.body.pos.z - self.body.eye_height();
                }
                self.eye_lag *= (-dt / EYE_HEIGHT_SMOOTHING).exp();
            }
        }
        let shape = world.shape();
        let wrapped = shape.wrap_x_f64(self.body.pos.x);
        self.previous_eye.x += wrapped - self.body.pos.x;
        self.body.pos.x = wrapped;
        let (min_y, max_y) = (shape.min_block_y() as f64 + 1.0, shape.max_block_y() as f64 - 1.0);
        self.body.pos.y = self.body.pos.y.clamp(min_y, max_y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_core::{ChunkColumn, ChunkPos, Content, LocalPos, WorldShape};
    use std::sync::Arc;

    /// A world with one loaded column of stone up to z = 10.
    fn world() -> ClientWorld {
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
        let mut world = ClientWorld::new(WorldShape::new(8, 8).unwrap(), content.blocks.clone());
        world.insert_column(Arc::new(column));
        world
    }

    #[test]
    fn falls_onto_the_ground_and_walks() {
        let world = world();
        let mut player = Player::new(DVec3::new(16.5, 16.5, 30.0));
        for _ in 0..120 {
            player.update(1.0 / 60.0, MoveInput::default(), 0.0, &world);
        }
        assert!(player.body.on_ground);
        assert!((player.body.pos.z - 11.0).abs() < 1e-3, "feet on the top block: {}", player.body.pos.z);
        assert!((player.eye(&world).z - 11.0 - physics::PLAYER_EYE_HEIGHT).abs() < 1e-3);

        // Facing north (yaw 90°), walking forward for half a second.
        let forward = MoveInput { forward: 1.0, ..Default::default() };
        for _ in 0..30 {
            player.update(1.0 / 60.0, forward, std::f32::consts::FRAC_PI_2, &world);
        }
        assert!(player.body.pos.y > 17.5 && (player.body.pos.x - 16.5).abs() < 1e-6);
    }

    #[test]
    fn waits_for_its_column_and_flies_freely() {
        let world = world();
        let start = DVec3::new(100.5, 100.5, 30.0); // column not loaded
        let mut player = Player::new(start);
        player.update(1.0, MoveInput::default(), 0.0, &world);
        assert_eq!(player.body.pos, start, "no falling into unloaded terrain");

        player.toggle_fly();
        let up = MoveInput { up: true, ..Default::default() };
        for _ in 0..30 {
            player.update(1.0 / 60.0, up, 0.0, &world);
        }
        assert!((player.body.pos.z - (30.0 + FLY_SPEED * 0.5)).abs() < 0.3);
    }
}
