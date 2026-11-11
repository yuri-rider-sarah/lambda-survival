//! Changing pose: lying down while swimming up or diving in a liquid, and standing up again
//! otherwise, once there's room. Swimming up never lowers the eyes: in water too shallow to
//! float higher than standing, the body stays standing (and jumps).

use super::collision::{fits, sweep};
use super::{
    BlockSource, Body, MoveIntent, PLAYER_EYE_HEIGHT, PLAYER_HEIGHT, Pose, SWIM_EYE_HEIGHT, SWIM_FLOAT_DEPTH,
    SWIM_HEIGHT,
};
use crate::BlockRegistry;
use glam::DVec3;

/// How much lower the eyes sit above the feet when swimming than when standing (blocks).
const EYE_DROP: f64 = PLAYER_EYE_HEIGHT - SWIM_EYE_HEIGHT;

// Lying down with the eyes level keeps the swimming box within the standing one, so it fits.
const _: () = assert!(EYE_DROP >= 0.0 && EYE_DROP + SWIM_HEIGHT <= PLAYER_HEIGHT);

/// Changes the body's pose if its situation calls for it. `body.submersion` must be up to date.
/// Returns whether the pose changed (the box and possibly the position did too).
pub(super) fn update(body: &mut Body, intent: MoveIntent, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    let swimming = body.submersion > 0.0 && (intent.jump || intent.dive);
    match body.pose {
        Pose::Standing if swimming => lie_down(body, intent.dive),
        Pose::Swimming if !swimming => stand_up(body, world, blocks),
        _ => false,
    }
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
    body.pose = Pose::Swimming;
    true
}

/// Stands up, if there's room. In a liquid the eyes stay level unless the floor is in the way
/// (then the head rises instead); out of it, the feet stay put. Returns whether it stood up.
fn stand_up(body: &mut Body, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    let drop = if body.submersion > 0.0 { sweep(body, 2, -EYE_DROP, world, blocks) } else { 0.0 };
    let standing = Body { pos: body.pos + DVec3::Z * drop, pose: Pose::Standing, ..*body };
    let room = fits(&standing, world, blocks);
    if room {
        *body = standing;
    }
    room
}
