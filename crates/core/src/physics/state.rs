//! The body's state machine ([`BodyState`]) and the moves between states.
//!
//! Upright states (standing box):
//! - **Standing** → Jumping: Space, from the ground, or in a liquid from the bottom of shallows
//!   or near the surface against a bank (see [`liquid::can_jump_out`]).
//! - **Standing** → Swimming: swimming up (Space) or diving (Shift) in a liquid. Lying down
//!   keeps the eyes level and never lowers them for swimming up: in water too shallow to float
//!   higher than standing, the body stays standing (and can jump). A diver lies down anyway.
//! - **Standing** → Crawling: Shift on the ground, out of liquids. The feet stay put.
//! - **Jumping** → Standing: touching down: on the ground, back into a liquid from the air, or
//!   against a ceiling.
//!
//! Lying states (lying box):
//! - **Swimming** (only in a liquid) → ClimbingOut: Space near the surface against a bank.
//! - **Swimming** → Standing: neither swimming up nor diving, once there's room. The eyes stay
//!   level unless the floor is in the way.
//! - **Swimming** → Crawling or Standing: out of the liquid, as when a climb out lands.
//! - **Crawling** (only out of liquids) → Standing: Shift released, once there's room. The feet
//!   stay put. Space doesn't jump; it lets the crawler drop off ledges (see `step`).
//! - **Crawling** → Swimming: into a liquid.
//! - **ClimbingOut** → Crawling or Standing: touching down (as for Jumping). Crawling if Shift
//!   is held or there's no room to stand, so climbing out under an overhang works.

use super::collision::{fits, sweep};
use super::{
    BlockSource, Body, BodyState, LYING_EYE_HEIGHT, LYING_HEIGHT, MoveIntent, PLAYER_EYE_HEIGHT, PLAYER_HEIGHT,
    SWIM_FLOAT_DEPTH, jump_speed, liquid,
};
use crate::BlockRegistry;
use glam::DVec3;

/// How much lower the eyes sit above the feet when lying than when upright (blocks).
const EYE_DROP: f64 = PLAYER_EYE_HEIGHT - LYING_EYE_HEIGHT;

// Lying down with the eyes level keeps the lying box within the upright one, so it fits.
const _: () = assert!(EYE_DROP >= 0.0 && EYE_DROP + LYING_HEIGHT <= PLAYER_HEIGHT);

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
    let mut changed = false;
    if in_liquid && !was_in_liquid {
        changed = touch_down(body, intent, world, blocks); // Splashed down.
    }
    changed
        | match body.state {
            BodyState::Standing => standing(body, intent, world, blocks),
            BodyState::Swimming if in_liquid => swimming(body, intent, world, blocks),
            BodyState::Swimming => lying_on_land(body, intent, world, blocks),
            BodyState::Crawling if in_liquid => {
                body.state = BodyState::Swimming;
                swimming(body, intent, world, blocks)
            }
            BodyState::Crawling => lying_on_land(body, intent, world, blocks),
            BodyState::Jumping | BodyState::ClimbingOut => false,
        }
}

/// Ends a jump (after landing, hitting a ceiling, or splashing down). Returns whether the box
/// changed.
pub(super) fn touch_down(
    body: &mut Body,
    intent: MoveIntent,
    world: &impl BlockSource,
    blocks: &BlockRegistry,
) -> bool {
    match body.state {
        BodyState::Jumping => {
            body.state = BodyState::Standing;
            false
        }
        BodyState::ClimbingOut if body.submersion > 0.0 => {
            body.state = BodyState::Swimming;
            false
        }
        BodyState::ClimbingOut => {
            body.state = BodyState::Crawling;
            lying_on_land(body, intent, world, blocks)
        }
        _ => false,
    }
}

/// Up and down are exclusive here: whichever was pressed last counts.
fn standing(body: &mut Body, intent: MoveIntent, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    let (up, down) = (intent.vertical.wants_up(), intent.vertical.wants_down());
    if body.submersion > 0.0 {
        // Lying down to swim takes precedence; where it doesn't happen (shallows), Space jumps
        // if it can.
        if (up || down) && lie_down_to_swim(body, down) {
            return true;
        }
        if up && (body.on_ground || liquid::can_jump_out(body, world, blocks)) {
            jump(body, BodyState::Jumping);
        }
        false
    } else if down && body.on_ground {
        body.state = BodyState::Crawling; // Lying down with the feet put always fits.
        true
    } else {
        if up && body.on_ground {
            jump(body, BodyState::Jumping);
        }
        false
    }
}

/// Up and down are exclusive here: whichever was pressed last counts.
fn swimming(body: &mut Body, intent: MoveIntent, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    if intent.vertical.wants_up() && liquid::can_jump_out(body, world, blocks) {
        jump(body, BodyState::ClimbingOut);
        false
    } else if intent.vertical.net() == 0 {
        // Stand with the eyes level, unless the floor is in the way.
        let drop = sweep(body, 2, -EYE_DROP, world, blocks);
        stand_up(body, drop, world, blocks)
    } else {
        false
    }
}

/// A lying body out of liquids: stands up (feet put) unless Shift is held (even if Space was
/// pressed later: that drops off ledges) or there's no room, and crawls otherwise.
fn lying_on_land(body: &mut Body, intent: MoveIntent, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    if !intent.vertical.down && stand_up(body, 0.0, world, blocks) {
        return true;
    }
    body.state = BodyState::Crawling;
    false
}

fn jump(body: &mut Body, state: BodyState) {
    body.vel.z = jump_speed();
    body.state = state;
}

/// Lies down in a liquid with the eyes level, unless that would put the body higher than
/// floating. Then a diver lies down at the float depth instead (the eyes drop), and anyone else
/// stays standing. Returns whether it lay down.
fn lie_down_to_swim(body: &mut Body, dive: bool) -> bool {
    let eyes_level = body.pos.z + EYE_DROP;
    let floating = body.pos.z + body.submersion - SWIM_FLOAT_DEPTH;
    if eyes_level > floating && !dive {
        return false;
    }
    body.pos.z = eyes_level.min(floating).max(body.pos.z);
    body.state = BodyState::Swimming;
    true
}

/// Stands up with the feet moved by `dz`, if there's room. Returns whether it stood up.
fn stand_up(body: &mut Body, dz: f64, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    let standing = Body { pos: body.pos + DVec3::Z * dz, state: BodyState::Standing, ..*body };
    let room = fits(&standing, world, blocks);
    if room {
        *body = standing;
    }
    room
}
