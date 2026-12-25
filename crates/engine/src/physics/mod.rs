//! Movement physics for bodies in the block world: players, and loose items.
//!
//! Bodies are axis-aligned boxes.
//! Each step integrates velocity, then moves the box one axis at a time (Z first), stopping at
//! solid blocks, so bodies slide along walls instead of sticking to them.
//!
//! - `intent`: the movement controls, as the physics sees them.
//! - `item`: loose items (dropped or thrown).
//! - `collision`: sweeping boxes against solid blocks, and box/cell queries.
//! - `liquid`: submersion, swimming, and when bodies can jump out of liquids.
//! - `state`: the body's state machine: standing, jumping, swimming, crawling, climbing out.
//!
//! Units: blocks and seconds. Positions are `f64` (the world is large); X may be
//! non-canonical, since block lookups wrap it.

mod collision;
mod intent;
mod item;
mod liquid;
mod state;

use glam::{DVec2, DVec3};
use lambda_world::time::ticks;
use lambda_world::{BlockPos, BlockRegistry, BlockState};

pub use intent::{MoveIntent, UpDown};
pub use item::{ITEM_HALF_SIZE, ItemBody, step_item};

/// Gravitational acceleration (blocks/s²).
pub const GRAVITY: f64 = 32.0;
/// Fastest a body can fall (blocks/s).
pub const TERMINAL_VELOCITY: f64 = 90.0;

/// Player body: half its width, and its height and eye height (above the feet) standing up
/// (blocks).
pub const PLAYER_HALF_WIDTH: f64 = 0.3;
pub const PLAYER_HEIGHT: f64 = 1.8;
pub const PLAYER_EYE_HEIGHT: f64 = 1.62;
/// The player's height and eye height while lying (swimming or crawling; blocks). The box
/// approximates the lying body with a short box, since boxes don't rotate. Short enough to
/// float over the floor of one-block shallows and to fit through one-block gaps. The eyes are
/// kept 0.1 under the top so the camera doesn't poke into a ceiling.
pub const LYING_HEIGHT: f64 = 0.9;
pub const LYING_EYE_HEIGHT: f64 = 0.8;

/// Walking and crawling speed (blocks/s).
pub const WALK_SPEED: f64 = 4.3;
pub const CRAWL_SPEED: f64 = 1.5;
/// Deepest drop a crawler on the ground moves over (blocks): they stop at deeper edges instead
/// of falling off, unless they hold Space to drop. Under a block, so any one-block edge stops
/// them.
pub const CRAWL_EDGE_DROP: f64 = 0.5;
/// How quickly walking velocity follows the input on the ground and in the air (blocks/s²).
/// On the ground this also brakes when no key is held.
pub const GROUND_ACCELERATION: f64 = 50.0;
pub const AIR_ACCELERATION: f64 = 10.0;
/// Height of a jump (blocks): enough to get onto a block, not two.
pub const JUMP_HEIGHT: f64 = 1.25;
/// How long after landing a body holding Space since its last jump waits before jumping again
/// (s), so a Space held a moment too long doesn't jump twice. Releasing Space lifts the wait.
pub const REJUMP_DELAY: f64 = 0.1;
/// [`REJUMP_DELAY`] in whole ticks (integer counter avoids float drift).
pub const REJUMP_DELAY_TICKS: u16 = ticks(REJUMP_DELAY) as u16;

/// How much liquids slow movement down: swimming speed is this fraction of walking speed, and
/// kicking off the ground underwater this fraction of a jump's speed.
pub const LIQUID_SPEED_FACTOR: f64 = 0.58;
/// Movement in liquids: speed, how strongly gravity still pulls, how quickly velocity decays
/// (1/s), the strongest upward acceleration while swimming up, and the extra downward
/// acceleration while diving (blocks/s²). Sinking settles at about 2 blocks/s, diving at 3.5.
pub const SWIM_SPEED: f64 = WALK_SPEED * LIQUID_SPEED_FACTOR;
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

/// What a body is doing, which also sets the size of its box. The moves between states are in
/// the `state` module.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum BodyState {
    /// Upright: on the ground, falling, sinking or wading.
    #[default]
    Standing,
    /// Upright, in a jump from its start until it touches down. Can't jump again meanwhile.
    Jumping,
    /// Lying in a liquid while swimming up or diving (see [`LYING_HEIGHT`]). Swimmers stay in
    /// this state until they have room to stand.
    Swimming,
    /// Lying on land, out of liquids: while Shift is held, or until there's room to stand.
    /// Crawlers don't fall off edges unless they hold Space (see [`CRAWL_EDGE_DROP`]).
    Crawling,
    /// Lying, in a jump out of a liquid onto a bank, until it touches down.
    ClimbingOut,
}

impl BodyState {
    const ALL: [BodyState; 5] =
        [BodyState::Standing, BodyState::Jumping, BodyState::Swimming, BodyState::Crawling, BodyState::ClimbingOut];

    /// The state's name in saves.
    pub fn name(self) -> &'static str {
        match self {
            BodyState::Standing => "standing",
            BodyState::Jumping => "jumping",
            BodyState::Swimming => "swimming",
            BodyState::Crawling => "crawling",
            BodyState::ClimbingOut => "climbing_out",
        }
    }

    /// The state with this name in saves.
    pub fn from_name(name: &str) -> Option<BodyState> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    /// Height of the body's box (blocks).
    pub fn height(self) -> f64 {
        match self {
            BodyState::Standing | BodyState::Jumping => PLAYER_HEIGHT,
            BodyState::Swimming | BodyState::Crawling | BodyState::ClimbingOut => LYING_HEIGHT,
        }
    }

    /// Height of the eyes above the bottom of the box (blocks).
    pub fn eye_height(self) -> f64 {
        match self {
            BodyState::Standing | BodyState::Jumping => PLAYER_EYE_HEIGHT,
            BodyState::Swimming | BodyState::Crawling | BodyState::ClimbingOut => LYING_EYE_HEIGHT,
        }
    }
}

/// An axis-aligned box moving through the world. `pos` is the centre of its bottom face.
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Body {
    pub pos: DVec3,
    pub vel: DVec3,
    pub half_width: f64,
    /// Also sets the box's height (changed by [`step`]).
    pub state: BodyState,
    /// Standing on something (set by [`step`]).
    pub on_ground: bool,
    /// Horizontal direction(s) in which movement was blocked during the last step (set by
    /// [`step`]); zero if none.
    pub wall: DVec2,
    /// How far the surface of the liquid the body is in lies above its feet (blocks; set by
    /// [`step`]). 0 when not in a liquid.
    pub submersion: f64,
    /// Ticks left before the body can jump again (see [`REJUMP_DELAY_TICKS`]). Counts down once
    /// it touches down; 0 whenever Space isn't held.
    pub rejump_wait: u16,
}

impl Body {
    pub fn player(pos: DVec3) -> Self {
        Self {
            pos,
            vel: DVec3::ZERO,
            half_width: PLAYER_HALF_WIDTH,
            state: BodyState::Standing,
            on_ground: false,
            wall: DVec2::ZERO,
            submersion: 0.0,
            rejump_wait: 0,
        }
    }

    /// Height of the box (blocks).
    pub fn height(&self) -> f64 {
        self.state.height()
    }

    /// Height of the eyes above `pos` (blocks).
    pub fn eye_height(&self) -> f64 {
        self.state.eye_height()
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
    if state::update(body, intent, was_in_liquid, world, blocks) {
        body.submersion = liquid::submersion(body, world, blocks);
    }
    let in_liquid = body.submersion > 0.0;

    // Horizontal: accelerate towards the desired velocity.
    let speed = match body.state {
        _ if in_liquid => SWIM_SPEED,
        BodyState::Crawling => CRAWL_SPEED,
        _ => WALK_SPEED,
    };
    let acceleration = if in_liquid || body.on_ground { GROUND_ACCELERATION } else { AIR_ACCELERATION };
    let desired = intent.direction.clamp_length_max(1.0) * speed;
    let horizontal = body.vel.truncate();
    let change = (desired - horizontal).clamp_length_max(acceleration * dt);
    body.vel.x += change.x;
    body.vel.y += change.y;

    // Vertical (jumps were started by `state::update`).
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
        let mut moved = collision::sweep(body, axis, wanted, world, blocks);
        if moved != wanted && axis != 2 {
            body.wall[axis] = wanted.signum();
        }
        // Holding up (even if down was pressed later) drops a crawler off ledges.
        if axis != 2 && body.state == BodyState::Crawling && body.on_ground && !intent.vertical.up {
            moved = collision::keep_supported(body, axis, moved, CRAWL_EDGE_DROP, world, blocks);
        }
        body.pos[axis] += moved;
        if moved != wanted {
            body.vel[axis] = 0.0;
            if axis == 2 {
                body.on_ground = wanted < 0.0;
                // Refresh submersion after Z motion so landing in shallow water transitions
                // to Swimming rather than Crawling.
                body.submersion = liquid::submersion(body, world, blocks);
                state::touch_down(body, intent, world, blocks);
            }
        }
    }
}

/// Vertical launch speed of a jump of [`JUMP_HEIGHT`].
fn jump_speed() -> f64 {
    (2.0 * GRAVITY * JUMP_HEIGHT).sqrt()
}

#[cfg(test)]
mod tests;
