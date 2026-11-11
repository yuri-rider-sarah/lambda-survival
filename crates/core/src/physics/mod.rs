//! Movement physics for bodies in the block world (players for now).
//!
//! Shared by client and server so both can run the same rules. Bodies are axis-aligned boxes.
//! Each step integrates velocity, then moves the box one axis at a time (Z first), stopping at
//! solid blocks, so bodies slide along walls instead of sticking to them.
//!
//! - `collision`: sweeping boxes against solid blocks, and box/cell queries.
//! - `liquid`: submersion, swimming, and when bodies can jump out of liquids.
//! - `pose`: lying down to swim and standing up again, which changes the body's box.
//!
//! Units: blocks and seconds. Positions are `f64` (the world is large); X may be
//! non-canonical, since block lookups wrap it.

mod collision;
mod liquid;
mod pose;

use crate::{BlockPos, BlockRegistry, BlockState};
use glam::{DVec2, DVec3};

/// Gravitational acceleration (blocks/s²).
pub const GRAVITY: f64 = 32.0;
/// Fastest a body can fall (blocks/s).
pub const TERMINAL_VELOCITY: f64 = 90.0;

/// Player body: half its width, and its height and eye height (above the feet) standing up
/// (blocks).
pub const PLAYER_HALF_WIDTH: f64 = 0.3;
pub const PLAYER_HEIGHT: f64 = 1.8;
pub const PLAYER_EYE_HEIGHT: f64 = 1.62;
/// The player's height and eye height while swimming (blocks). A swimmer lies in the water;
/// the box approximates that with a short box, since boxes don't rotate. Short enough to float
/// over the floor of one-block shallows and to fit through one-block gaps. The eyes are kept
/// 0.1 under the top so the camera doesn't poke into a ceiling.
pub const SWIM_HEIGHT: f64 = 0.9;
pub const SWIM_EYE_HEIGHT: f64 = 0.8;

/// Walking speed (blocks/s).
pub const WALK_SPEED: f64 = 4.3;
/// How quickly walking velocity follows the input on the ground and in the air (blocks/s²).
/// On the ground this also brakes when no key is held.
pub const GROUND_ACCELERATION: f64 = 50.0;
pub const AIR_ACCELERATION: f64 = 10.0;
/// Height of a jump (blocks): enough to get onto a block, not two.
pub const JUMP_HEIGHT: f64 = 1.25;

/// Movement in liquids: speed, how strongly gravity still pulls, how quickly velocity decays
/// (1/s), the strongest upward acceleration while swimming up, and the extra downward
/// acceleration while diving (blocks/s²). Sinking settles at about 2 blocks/s, diving at 3.5.
pub const SWIM_SPEED: f64 = 2.5;
pub const LIQUID_GRAVITY_FACTOR: f64 = 0.25;
pub const LIQUID_DRAG: f64 = 4.0;
pub const SWIM_UP_ACCELERATION: f64 = 14.0;
pub const SWIM_DOWN_ACCELERATION: f64 = 6.0;
/// While swimming up, a swimmer settles with the bottom of their (swimming) box this far below
/// the surface (blocks): floating half under, eyes 0.35 out of the water, and well clear of the
/// floor of one-block-deep shallows.
pub const SWIM_FLOAT_DEPTH: f64 = 0.45;
/// How strongly swimming up pulls the swimmer towards the float depth, per block of difference
/// (1/s²). The motion is critically damped, so they settle without bobbing.
pub const SWIM_FLOAT_STIFFNESS: f64 = 20.0;
/// Deepest a body in a liquid can jump out from: feet at most this far under the surface
/// (blocks). As deep as the floor of one-block shallows, from which a jump (slowed by drag)
/// still clears a bank level with the surface, so allowed jumps don't fall short.
pub const JUMP_OUT_DEPTH: f64 = 1.0;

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
    /// Dive: swim down faster (in liquid).
    pub dive: bool,
}

/// How a body holds itself, which sets the size of its box.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum Pose {
    #[default]
    Standing,
    /// Lying in a liquid while swimming up or diving (see [`SWIM_HEIGHT`]). Swimmers stay in
    /// this pose until they have room to stand.
    Swimming,
}

impl Pose {
    /// Height of the body's box (blocks).
    pub fn height(self) -> f64 {
        match self {
            Pose::Standing => PLAYER_HEIGHT,
            Pose::Swimming => SWIM_HEIGHT,
        }
    }

    /// Height of the eyes above the bottom of the box (blocks).
    pub fn eye_height(self) -> f64 {
        match self {
            Pose::Standing => PLAYER_EYE_HEIGHT,
            Pose::Swimming => SWIM_EYE_HEIGHT,
        }
    }
}

/// An axis-aligned box moving through the world. `pos` is the centre of its bottom face.
#[derive(Copy, Clone, Debug)]
pub struct Body {
    pub pos: DVec3,
    pub vel: DVec3,
    pub half_width: f64,
    /// Sets the box's height (changed by [`step`]).
    pub pose: Pose,
    /// Standing on something (set by [`step`]).
    pub on_ground: bool,
    /// In a jump, from its start until it touches down: on the ground, back into a liquid from
    /// the air, or against a ceiling. A body can't jump again meanwhile (set by [`step`]).
    pub jumping: bool,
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
            pose: Pose::Standing,
            on_ground: false,
            jumping: false,
            wall: DVec2::ZERO,
            submersion: 0.0,
        }
    }

    /// Height of the box (blocks).
    pub fn height(&self) -> f64 {
        self.pose.height()
    }

    /// Height of the eyes above `pos` (blocks).
    pub fn eye_height(&self) -> f64 {
        self.pose.eye_height()
    }

    fn min(&self) -> DVec3 {
        self.pos - DVec3::new(self.half_width, self.half_width, 0.0)
    }

    fn max(&self) -> DVec3 {
        self.pos + DVec3::new(self.half_width, self.half_width, self.height())
    }
}

/// Advances a body by `dt` seconds.
pub fn step(body: &mut Body, intent: MoveIntent, dt: f64, world: &impl BlockSource, blocks: &BlockRegistry) {
    let was_in_liquid = body.submersion > 0.0;
    body.submersion = liquid::submersion(body, world, blocks);
    if pose::update(body, intent, world, blocks) {
        body.submersion = liquid::submersion(body, world, blocks);
    }
    let in_liquid = body.submersion > 0.0;
    if in_liquid && !was_in_liquid {
        body.jumping = false; // Splashed down.
    }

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

    // Vertical. Space jumps from the ground; in a liquid, from the bottom of shallows (see
    // `pose`) or from near the surface against a bank. Otherwise in a liquid, swimmers swim up.
    let can_jump = !body.jumping
        && if in_liquid {
            (body.on_ground && body.pose == Pose::Standing) || liquid::can_jump_out(body, world, blocks)
        } else {
            body.on_ground
        };
    if intent.jump && can_jump {
        body.vel.z = jump_speed();
        body.jumping = true;
    }
    if in_liquid {
        liquid::vertical(body, intent, dt);
    } else {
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
            if axis == 2 {
                // Landed, or hit a ceiling: either ends a jump.
                body.on_ground = wanted < 0.0;
                body.jumping = false;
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
