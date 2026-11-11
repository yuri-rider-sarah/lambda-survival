//! Movement physics for bodies in the block world (players for now).
//!
//! Shared by client and server so both can run the same rules. Bodies are axis-aligned boxes.
//! Each step integrates velocity, then moves the box one axis at a time (Z first), stopping at
//! solid blocks, so bodies slide along walls instead of sticking to them.
//!
//! - `collision`: sweeping boxes against solid blocks, and box/cell queries.
//! - `liquid`: submersion, swimming and climbing out of liquids.
//!
//! Units: blocks and seconds. Positions are `f64` (the world is large); X may be
//! non-canonical, since block lookups wrap it.

mod collision;
mod liquid;

use crate::{BlockPos, BlockRegistry, BlockState};
use glam::{DVec2, DVec3};

/// Gravitational acceleration (blocks/s²).
pub const GRAVITY: f64 = 32.0;
/// Fastest a body can fall (blocks/s).
pub const TERMINAL_VELOCITY: f64 = 90.0;

/// Player body: half its width and its height (blocks).
pub const PLAYER_HALF_WIDTH: f64 = 0.3;
pub const PLAYER_HEIGHT: f64 = 1.8;
/// Height of the player's eyes above their feet (blocks).
pub const PLAYER_EYE_HEIGHT: f64 = 1.62;

/// Walking speed (blocks/s).
pub const WALK_SPEED: f64 = 4.3;
/// How quickly walking velocity follows the input on the ground and in the air (blocks/s²).
/// On the ground this also brakes when no key is held.
pub const GROUND_ACCELERATION: f64 = 50.0;
pub const AIR_ACCELERATION: f64 = 10.0;
/// Height of a jump (blocks): enough to get onto a block, not two.
pub const JUMP_HEIGHT: f64 = 1.25;

/// Movement in liquids: speed, how strongly gravity still pulls, how quickly velocity decays
/// (1/s), and the strongest upward acceleration while swimming up (blocks/s²).
pub const SWIM_SPEED: f64 = 2.5;
pub const LIQUID_GRAVITY_FACTOR: f64 = 0.25;
pub const LIQUID_DRAG: f64 = 4.0;
pub const SWIM_UP_ACCELERATION: f64 = 14.0;
/// While swimming up, a swimmer settles with their feet this far below the surface (blocks):
/// floating, head out of the water. Just under one block, so swimmers glide over the floor of
/// one-block-deep shallows instead of bumping into it.
pub const SWIM_FLOAT_DEPTH: f64 = 0.95;
/// How strongly swimming up pulls the swimmer towards the float depth, per block of difference
/// (1/s²). The motion is critically damped, so they settle without bobbing.
pub const SWIM_FLOAT_STIFFNESS: f64 = 20.0;
/// A swimmer floating at the surface (feet no deeper than the float depth plus
/// `CLIMB_OUT_DEPTH_TOLERANCE`), holding Space and pushing against a bank with dry ground at
/// most `CLIMB_OUT_HEIGHT` above the surface, climbs out onto it. They rise just fast enough to
/// reach the top (as if thrown up), so the motion is smooth. Blocks.
pub const CLIMB_OUT_HEIGHT: f64 = 1.0;
pub const CLIMB_OUT_DEPTH_TOLERANCE: f64 = 0.3;

/// Read access to blocks. `None` means unknown (e.g. not loaded); physics treats unknown
/// blocks as solid.
pub trait BlockSource {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState>;
}

/// What the body wants to do this step.
#[derive(Copy, Clone, Debug, Default)]
pub struct MoveIntent {
    /// Desired horizontal direction in world space (x east, y north); length ≤ 1.
    pub direction: DVec2,
    /// Jump (on the ground) or swim up (in liquid).
    pub jump: bool,
}

/// An axis-aligned box moving through the world. `pos` is the centre of its bottom face.
#[derive(Copy, Clone, Debug)]
pub struct Body {
    pub pos: DVec3,
    pub vel: DVec3,
    pub half_width: f64,
    pub height: f64,
    /// Standing on something (set by [`step`]).
    pub on_ground: bool,
    /// Horizontal direction(s) in which movement was blocked during the last step (set by
    /// [`step`]); zero if none.
    pub wall: DVec2,
    /// How far the surface of the liquid the body is in lies above its feet (blocks; set by
    /// [`step`]). 0 when not in a liquid.
    pub submersion: f64,
}

impl Body {
    pub fn player(pos: DVec3) -> Self {
        Self {
            pos,
            vel: DVec3::ZERO,
            half_width: PLAYER_HALF_WIDTH,
            height: PLAYER_HEIGHT,
            on_ground: false,
            wall: DVec2::ZERO,
            submersion: 0.0,
        }
    }

    fn min(&self) -> DVec3 {
        self.pos - DVec3::new(self.half_width, self.half_width, 0.0)
    }

    fn max(&self) -> DVec3 {
        self.pos + DVec3::new(self.half_width, self.half_width, self.height)
    }
}

/// Advances a body by `dt` seconds.
pub fn step(body: &mut Body, intent: MoveIntent, dt: f64, world: &impl BlockSource, blocks: &BlockRegistry) {
    body.submersion = liquid::submersion(body, world, blocks);
    let in_liquid = body.submersion > 0.0;

    // Horizontal: accelerate towards the desired velocity.
    let (speed, acceleration) = if in_liquid {
        (SWIM_SPEED, GROUND_ACCELERATION)
    } else if body.on_ground {
        (WALK_SPEED, GROUND_ACCELERATION)
    } else {
        (WALK_SPEED, AIR_ACCELERATION)
    };
    let desired = intent.direction.clamp_length_max(1.0) * speed;
    let horizontal = body.vel.truncate();
    let change = (desired - horizontal).clamp_length_max(acceleration * dt);
    body.vel.x += change.x;
    body.vel.y += change.y;

    // Vertical.
    if in_liquid {
        liquid::vertical(body, intent.jump, dt, world, blocks);
    } else {
        if intent.jump && body.on_ground {
            body.vel.z = jump_speed();
        }
        body.vel.z -= GRAVITY * dt;
    }
    body.vel.z = body.vel.z.max(-TERMINAL_VELOCITY);

    // Move one axis at a time, Z first so that landing is resolved before sliding.
    body.on_ground = false;
    body.wall = DVec2::ZERO;
    for axis in [2, 0, 1] {
        let wanted = body.vel[axis] * dt;
        let moved = collision::sweep(body, axis, wanted, world, blocks);
        body.pos[axis] += moved;
        if moved != wanted {
            if axis == 2 && wanted < 0.0 {
                body.on_ground = true;
            }
            if axis != 2 {
                body.wall[axis] = wanted.signum();
            }
            body.vel[axis] = 0.0;
        }
    }
}

/// Vertical launch speed of a jump of [`JUMP_HEIGHT`].
fn jump_speed() -> f64 {
    (2.0 * GRAVITY * JUMP_HEIGHT).sqrt()
}

#[cfg(test)]
mod tests;
