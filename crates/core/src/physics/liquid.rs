//! Movement in liquids: how deep a body is, swimming, and climbing out onto a bank.

use super::collision::{any_cell, for_each_cell, is_solid};
use super::{
    BlockSource, Body, CLIMB_OUT_DEPTH_TOLERANCE, CLIMB_OUT_HEIGHT, GRAVITY, LIQUID_DRAG, LIQUID_GRAVITY_FACTOR,
    SWIM_FLOAT_DEPTH, SWIM_FLOAT_STIFFNESS, SWIM_UP_ACCELERATION,
};
use crate::{BlockRegistry, BlockState};
use glam::{DVec2, DVec3};

/// How far above a bank's top a climbing swimmer aims, so they clear the edge (blocks).
const CLIMB_CLEARANCE: f64 = 0.05;

/// Vertical velocity change for a body in a liquid over `dt` seconds. `swim_up` is whether
/// Space is held.
pub(super) fn vertical(body: &mut Body, swim_up: bool, dt: f64, world: &impl BlockSource, blocks: &BlockRegistry) {
    let gravity = GRAVITY * LIQUID_GRAVITY_FACTOR;
    let rising = body.vel.z;
    body.vel.z -= gravity * dt;
    let bank = swim_up.then(|| climbable_bank(body, world, blocks)).flatten();
    if bank.is_none() && swim_up {
        // A damped spring towards the float depth: balances gravity there, pushes harder
        // when deeper, and brakes vertical motion so the swimmer settles without bouncing.
        let damping = (2.0 * SWIM_FLOAT_STIFFNESS.sqrt() - LIQUID_DRAG).max(0.0);
        let push = gravity + SWIM_FLOAT_STIFFNESS * (body.submersion - SWIM_FLOAT_DEPTH) - damping * rising;
        body.vel.z += push.clamp(0.0, SWIM_UP_ACCELERATION) * dt;
    }
    body.vel.z *= (-LIQUID_DRAG * dt).exp();
    // Climbing out: rise just fast enough to reach the top of the bank (after drag, so the
    // swimmer doesn't fall short once out of the water).
    if let Some(top) = bank {
        let rise = (top + CLIMB_CLEARANCE - body.pos.z).max(0.0);
        body.vel.z = body.vel.z.max((2.0 * GRAVITY * rise).sqrt());
    }
}

/// Height of the highest liquid surface above the feet among the liquid blocks the body
/// overlaps; 0 if it overlaps none.
pub(super) fn submersion(body: &Body, world: &impl BlockSource, blocks: &BlockRegistry) -> f64 {
    let mut top = f64::NEG_INFINITY;
    for_each_cell(body.min(), body.max(), |cell| {
        if world.block_at(cell).is_some_and(|s| blocks.is_liquid(s)) {
            top = top.max(cell.z as f64 + 1.0);
        }
    });
    (top - body.pos.z).max(0.0)
}

/// The height of the top of the bank a swimmer pushing against a wall can climb out onto (see
/// [`CLIMB_OUT_HEIGHT`]), if any.
fn climbable_bank(body: &Body, world: &impl BlockSource, blocks: &BlockRegistry) -> Option<f64> {
    if body.wall == DVec2::ZERO || body.submersion > SWIM_FLOAT_DEPTH + CLIMB_OUT_DEPTH_TOLERANCE {
        return None;
    }
    // Liquid surfaces lie on block boundaries; rounding undoes floating-point error.
    let surface = (body.pos.z + body.submersion).round();
    // Half a block into the bank: the body would overlap both its own and the bank's column.
    let reach = (body.wall.normalize() * 0.5).extend(0.0);
    let solid = |s: Option<BlockState>| is_solid(s, blocks);
    let wet_or_solid = |s: Option<BlockState>| is_solid(s, blocks) || s.is_some_and(|s| blocks.is_liquid(s));
    // Bank tops lie on block boundaries; try them from the surface up. The spot must be dry
    // ground with room to stand.
    let mut top = surface;
    while top <= surface + CLIMB_OUT_HEIGHT {
        let at = Body { pos: DVec3::new(body.pos.x, body.pos.y, top) + reach, ..*body };
        let room = !any_cell(at.min(), at.max(), world, wet_or_solid);
        let ground = any_cell(at.min() - DVec3::Z, at.max().with_z(top), world, solid);
        if room && ground {
            return Some(top);
        }
        top += 1.0;
    }
    None
}
