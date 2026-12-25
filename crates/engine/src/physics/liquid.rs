//! Movement in liquids: how deep a body is, swimming, and when a body can jump out onto a
//! bank.

use super::collision::{any_cell, for_each_cell, is_solid};
use super::{
    BlockSource, Body, BodyState, GRAVITY, JUMP_OUT_DEPTH, LIQUID_DRAG, LIQUID_GRAVITY_FACTOR, LIQUID_SPEED_FACTOR,
    MoveIntent, SWIM_DOWN_ACCELERATION, SWIM_FLOAT_DEPTH, SWIM_FLOAT_STIFFNESS, SWIM_UP_ACCELERATION, jump_speed,
};
use glam::{DVec2, DVec3};
use lambda_world::{BlockRegistry, BlockState};

/// Deepest submersion measured (blocks). Anything deeper behaves the same (fully under, too
/// deep to jump out, swimming up at full strength), so the search stops there.
const MAX_SUBMERSION: f64 = 3.0;

/// Vertical velocity change for a body in a liquid over `dt` seconds: sinking, swimming up
/// (swimmers only, kicking off the ground if on it) and diving.
pub(super) fn vertical(body: &mut Body, intent: MoveIntent, dt: f64) {
    let swimming_up = intent.vertical.wants_up() && body.state == BodyState::Swimming;
    if swimming_up && body.on_ground {
        // Once per push off: the kick lifts the swimmer off the ground.
        body.vel.z = body.vel.z.max(kick_speed());
    }
    let gravity = GRAVITY * LIQUID_GRAVITY_FACTOR;
    let rising = body.vel.z;
    body.vel.z -= gravity * dt;
    if swimming_up {
        // A damped spring towards the float depth: balances gravity there, pushes harder
        // when deeper, and brakes vertical motion so the swimmer settles without bouncing.
        // (It never pushes down, so it doesn't brake a jump.)
        let damping = (2.0 * SWIM_FLOAT_STIFFNESS.sqrt() - LIQUID_DRAG).max(0.0);
        let push = gravity + SWIM_FLOAT_STIFFNESS * (body.submersion - SWIM_FLOAT_DEPTH) - damping * rising;
        body.vel.z += push.clamp(0.0, SWIM_UP_ACCELERATION) * dt;
    }
    if intent.vertical.wants_down() {
        body.vel.z -= SWIM_DOWN_ACCELERATION * dt;
    }
    body.vel.z *= libm::exp(-LIQUID_DRAG * dt);
}

/// Upward speed a swimmer kicks off the ground with (blocks/s): a jump, slowed by the liquid.
/// Drag and gravity take it back to swimming speed within about a block.
pub(super) fn kick_speed() -> f64 {
    jump_speed() * LIQUID_SPEED_FACTOR
}

/// Height above the feet of the surface of the liquid the body is in (the highest, following
/// the liquid up from the blocks it overlaps), capped at [`MAX_SUBMERSION`]; 0 if it overlaps
/// no liquid.
pub(super) fn submersion(body: &Body, world: &impl BlockSource, blocks: &BlockRegistry) -> f64 {
    let is_liquid = |cell| world.block_at(cell).is_some_and(|s| blocks.is_liquid(s));
    let mut top = f64::NEG_INFINITY;
    for_each_cell(body.min(), body.max(), |cell| {
        if is_liquid(cell) {
            let mut above = cell.offset(0, 0, 1);
            while (above.z as f64) < body.pos.z + MAX_SUBMERSION && is_liquid(above) {
                above.z += 1;
            }
            top = top.max(above.z as f64);
        }
    });
    (top - body.pos.z).clamp(0.0, MAX_SUBMERSION)
}

/// Whether a body in a liquid (standing or swimming) can jump out: no deeper than
/// [`JUMP_OUT_DEPTH`], and pushing against a wall with a bank of dry ground level with the
/// surface. Jumping anywhere else in a liquid would just bob.
///
/// Only level banks count: a jump from in the liquid doesn't clear anything higher (even from
/// the floor of one-deep shallows it peaks 0.15 above the surface). Higher banks would only be
/// in reach of a body falling back near the surface, and jumping again there would be a double
/// jump.
pub(super) fn can_jump_out(body: &Body, world: &impl BlockSource, blocks: &BlockRegistry) -> bool {
    if body.wall == DVec2::ZERO || body.submersion > JUMP_OUT_DEPTH {
        return false;
    }
    // Liquid surfaces lie on block boundaries; rounding undoes floating-point error.
    let surface = (body.pos.z + body.submersion).round();
    let solid = |s: Option<BlockState>| is_solid(s, blocks);
    let wet_or_solid = |s: Option<BlockState>| is_solid(s, blocks) || s.is_some_and(|s| blocks.is_liquid(s));
    // Test each blocked axis independently so pushing diagonally into a corner next to a dry
    // bank and a tall wall still detects the dry bank.
    let axes = [DVec3::new(body.wall.x, 0.0, 0.0), DVec3::new(0.0, body.wall.y, 0.0)];
    axes.into_iter().filter(|d| *d != DVec3::ZERO).any(|dir| {
        let reach = dir * 0.5;
        let at = Body { pos: DVec3::new(body.pos.x, body.pos.y, surface) + reach, ..*body };
        let room = !any_cell(at.min(), at.max(), world, wet_or_solid);
        let ground = any_cell(at.min() - DVec3::Z, at.max().with_z(surface), world, solid);
        room && ground
    })
}
