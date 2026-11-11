//! The body's state machine ([`BodyState`]): standing, jumping and swimming, and the moves
//! between them.
//!
//! - Standing → Jumping: Space, from the ground, or in a liquid from the bottom of shallows or
//!   near the surface against a bank (see [`liquid::can_jump_out`]).
//! - Jumping → Standing: touching down: on the ground, back into a liquid from the air, or
//!   against a ceiling.
//! - Standing → Swimming: swimming up (Space) or diving (Shift) in a liquid. Lying down keeps
//!   the eyes level and never lowers them for swimming up: in water too shallow to float
//!   higher than standing, the body stays standing (and can jump). A diver lies down anyway.
//! - Swimming → Standing: neither swimming up nor diving, or out of the liquid, once there's
//!   room.
//! - Swimming → Jumping: jumping out near the surface against a bank, standing up (feet put)
//!   to do so.

use super::collision::{fits, sweep};
use super::{
    BlockSource, Body, BodyState, MoveIntent, PLAYER_EYE_HEIGHT, PLAYER_HEIGHT, SWIM_EYE_HEIGHT, SWIM_FLOAT_DEPTH,
    SWIM_HEIGHT, jump_speed, liquid,
};
use crate::BlockRegistry;
use glam::DVec3;

/// How much lower the eyes sit above the feet when swimming than when standing (blocks).
const EYE_DROP: f64 = PLAYER_EYE_HEIGHT - SWIM_EYE_HEIGHT;

// Lying down with the eyes level keeps the swimming box within the standing one, so it fits.
const _: () = assert!(EYE_DROP >= 0.0 && EYE_DROP + SWIM_HEIGHT <= PLAYER_HEIGHT);

/// Makes the moves the body's situation and `intent` call for, at the start of a step (a jump
/// sets the vertical velocity). `was_in_liquid` is whether the body was in a liquid at the
/// start of the previous step; `body.submersion` must be up to date. Returns whether the box
/// changed (in size or position).
pub(super) fn update(
    body: &mut Body,
    intent: MoveIntent,
    was_in_liquid: bool,
    world: &impl BlockSource,
    blocks: &BlockRegistry,
) -> bool {
    let in_liquid = body.submersion > 0.0;
    if body.state == BodyState::Jumping && in_liquid && !was_in_liquid {
        body.state = BodyState::Standing; // Splashed down.
    }
    let swimming = in_liquid && (intent.jump || intent.dive);
    match body.state {
        BodyState::Standing => {
            // Lying down to swim takes precedence; where it doesn't happen (shallows), Space
            // jumps if it can.
            if swimming && lie_down(body, intent.dive) {
                return true;
            }
            if intent.jump && can_jump_standing(body, world, blocks) {
                jump(body);
            }
            false
        }
        BodyState::Swimming if intent.jump && in_liquid && liquid::can_jump_out(body, world, blocks) => {
            jump_out_swimming(body, world, blocks)
        }
        BodyState::Swimming if !swimming => stand_up(body, world, blocks),
        _ => false,
    }
}

/// After moving: a body blocked vertically (landed, or hit a ceiling) ends its jump.
pub(super) fn touch_down(body: &mut Body) {
    if body.state == BodyState::Jumping {
        body.state = BodyState::Standing;
    }
}

fn can_jump_standing(body: &Body, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    body.on_ground || (body.submersion > 0.0 && liquid::can_jump_out(body, world, blocks))
}

fn jump(body: &mut Body) {
    body.vel.z = jump_speed();
    body.state = BodyState::Jumping;
}

/// Stands up with the feet put (so the jump starts no deeper than the swimmer was) and jumps,
/// if there's room. Returns whether it did.
fn jump_out_swimming(body: &mut Body, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    let jumping = Body { state: BodyState::Jumping, ..*body };
    let room = fits(&jumping, world, blocks);
    if room {
        *body = jumping;
        jump(body);
    }
    room
}

/// Lies down with the eyes level, unless that would put the body higher than floating. Then a
/// diver lies down at the float depth instead (the eyes drop), and anyone else stays standing.
/// Returns whether it lay down.
fn lie_down(body: &mut Body, dive: bool) -> bool {
    let eyes_level = body.pos.z + EYE_DROP;
    let floating = body.pos.z + body.submersion - SWIM_FLOAT_DEPTH;
    if eyes_level > floating && !dive {
        return false;
    }
    body.pos.z = eyes_level.min(floating).max(body.pos.z);
    body.state = BodyState::Swimming;
    true
}

/// Stands up, if there's room. In a liquid the eyes stay level unless the floor is in the way
/// (then the head rises instead); out of it, the feet stay put. Returns whether it stood up.
fn stand_up(body: &mut Body, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    let drop = if body.submersion > 0.0 { sweep(body, 2, -EYE_DROP, world, blocks) } else { 0.0 };
    let standing = Body { pos: body.pos + DVec3::Z * drop, state: BodyState::Standing, ..*body };
    let room = fits(&standing, world, blocks);
    if room {
        *body = standing;
    }
    room
}
