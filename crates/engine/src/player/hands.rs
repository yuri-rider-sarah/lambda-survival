//! A player's hands: breaking the block aimed at by holding the button long enough, and placing
//! the held block. Produces [`Action`]s, which the engine then checks like any others.
//!
//! What the hands do never depends on whether their actions are accepted, so two engines
//! simulating the same player from the same controls keep their hands in step even if one of
//! them refuses an action (see `Player::simulate`).

use crate::action::Action;
use crate::interaction;
use crate::physics::{BlockSource, Body};
use crate::raycast::RayHit;
use crate::world::World;
use lambda_world::time::TICK_DURATION;
use lambda_world::{BlockPos, BlockTypeId};
use serde::{Deserialize, Serialize};

/// After breaking a block that breaks instantly, how long until breaking the next one starts
/// (s), so holding the button through plants doesn't mow them all at once. Blocks that take
/// time to break need no pause.
const BREAK_COOLDOWN: f64 = 0.25;
/// While the place button is held, how often another block is placed (s).
const PLACE_REPEAT_INTERVAL: f64 = 0.2;
/// How long one swing of the arm takes (s), drawn as the held item moving.
const SWING_DURATION: f64 = 0.3;

/// Which hand buttons are held.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HandInput {
    pub breaking: bool,
    pub placing: bool,
}

/// A block being broken: where, and for how many ticks the button has been held on it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breaking {
    pub pos: BlockPos,
    pub ticks: u32,
}

impl Breaking {
    /// How long the button has been held on the block (s).
    pub fn seconds(&self) -> f64 {
        self.ticks as f64 * TICK_DURATION.as_secs_f64()
    }

    /// How far along breaking the block in `world` is (0–1), if it can be broken.
    pub fn progress(&self, world: &World) -> Option<f32> {
        let state = world.block_at(self.pos)?;
        let total = interaction::break_time(world.blocks(), state)?;
        Some(if total > 0.0 { (self.seconds() / total).min(1.0) as f32 } else { 1.0 })
    }
}

/// What the player holds that can be placed: the hotbar slot and the block it places.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct HeldBlock {
    pub slot: u8,
    pub block: BlockTypeId,
}

/// Everything about the hands that carries over from one tick to the next.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Hands {
    breaking: Option<Breaking>,
    /// Time left before breaking can start again (s).
    cooldown: f64,
    /// While placing is held, time left until it repeats (s).
    place_wait: Option<f64>,
    /// Time into the current swing of the arm (s).
    swing: Option<f64>,
}

impl Hands {
    /// The block being broken.
    pub fn breaking(&self) -> Option<Breaking> {
        self.breaking
    }

    /// How far through a swing the arm is (0–1), if swinging.
    pub fn swing(&self) -> Option<f32> {
        self.swing.map(|t| (t / SWING_DURATION) as f32)
    }

    /// Advances one tick, aiming at `target`, holding `held` (if it places a block). Returns
    /// the actions taken.
    pub fn tick(
        &mut self,
        input: HandInput,
        target: Option<RayHit>,
        world: &World,
        body: &Body,
        held: Option<HeldBlock>,
    ) -> Vec<Action> {
        let dt = TICK_DURATION.as_secs_f64();
        let blocks = world.blocks();
        let shape = world.shape();
        let mut out = Vec::new();
        self.cooldown = (self.cooldown - dt).max(0.0);
        let breaking_now = input.breaking && target.is_some();
        self.swing = match self.swing.map(|t| t + dt) {
            Some(t) if t < SWING_DURATION => Some(t),
            // Breaking swings the arm over and over.
            _ if breaking_now => Some(0.0),
            _ => None,
        };

        // Breaking: hold on one block for its break time.
        match target.filter(|_| input.breaking && self.cooldown == 0.0) {
            Some(hit) => {
                let pos = shape.canonical_block(hit.pos);
                let ticks = match self.breaking {
                    Some(b) if b.pos == pos => b.ticks + 1,
                    _ => 1,
                };
                let breaking = Breaking { pos, ticks };
                self.breaking = Some(breaking);
                // (Compared with a tolerance: the time is a sum of ticks.)
                if let Some(block) = world.block_at(pos)
                    && let Some(time) = interaction::break_time(blocks, block)
                    && breaking.seconds() >= time - 1e-9
                {
                    out.push(Action::Break { pos, block });
                    self.breaking = None;
                    if time == 0.0 {
                        self.cooldown = BREAK_COOLDOWN;
                    }
                }
            }
            None => self.breaking = None,
        }

        // Placing: on press, then repeatedly while held (carrying any overshoot, so the
        // cadence doesn't depend on the tick length).
        let wait = match self.place_wait {
            _ if !input.placing => None,
            None => Some(0.0),
            Some(wait) => Some(wait - dt),
        };
        let due = wait.is_some_and(|w| w <= 0.0);
        self.place_wait = wait;
        if due {
            self.place_wait = wait.map(|w| w + PLACE_REPEAT_INTERVAL);
            if let Some(hit) = target
                && let Some(held) = held
                && let Some((pos, block)) = interaction::placement(world, blocks, hit.pos, hit.face, held.block)
                && !(blocks.is_solid(block) && interaction::body_blocks(shape, body.pos, body.state, pos))
                && let Some(replaced) = world.block_at(pos)
            {
                out.push(Action::Place {
                    target: shape.canonical_block(hit.pos),
                    face: hit.face,
                    pos: shape.canonical_block(pos),
                    block,
                    replaced,
                    slot: held.slot,
                });
                self.swing = Some(0.0);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;
    use lambda_world::time::TICK_DURATION;
    use lambda_world::{ChunkColumn, ChunkPos, Content, Face, LocalPos, WorldShape};
    use std::sync::Arc;

    fn dt() -> f64 {
        TICK_DURATION.as_secs_f64()
    }

    /// One tick of `hands`, aiming from `eye` along `look`.
    fn tick(
        hands: &mut Hands,
        input: HandInput,
        (eye, look): (DVec3, DVec3),
        world: &World,
        body: &Body,
        held: Option<HeldBlock>,
    ) -> Vec<Action> {
        let target = interaction::target(world, world.blocks(), eye, look);
        hands.tick(input, target, world, body, held)
    }

    /// Granite up to z = 10 in one column, and eyes above (16, 16) looking straight down.
    fn setup() -> (Content, World, (DVec3, DVec3)) {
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
        let aim = (DVec3::new(16.5, 16.5, 12.62), DVec3::new(0.001, 0.0, -1.0).normalize());
        (content, world, aim)
    }

    #[test]
    fn breaking_takes_the_blocks_break_time() {
        let (content, world, aim) = setup();
        let body = Body::player(DVec3::new(16.5, 16.5, 11.0));
        let mut hands = Hands::default();
        let input = HandInput { breaking: true, placing: false };
        let target = BlockPos::new(16, 16, 10);
        let granite = 2.0 * interaction::BREAK_TIME_PER_HARDNESS;
        let mut sent = Vec::new();
        for i in 1..=((granite + 0.5) / dt()) as usize {
            for a in tick(&mut hands, input, aim, &world, &body, None) {
                sent.push((i as f64 * dt(), a));
            }
        }
        // Nothing applied the action, so breaking starts over on the same block.
        assert_eq!(sent.len(), 1, "one block broken");
        let (time, action) = sent[0];
        assert!((time - granite).abs() < dt() + 1e-9, "broken after {time} s");
        let block = content.blocks.default_state_of("granite");
        assert_eq!(action, Action::Break { pos: target, block });
        assert!(hands.swing().is_some(), "the arm swings while breaking");
    }

    #[test]
    fn instant_breaks_pause_before_the_next() {
        let (content, mut world, aim) = setup();
        world.set_block(BlockPos::new(16, 16, 11), content.blocks.default_state_of("tall_grass")).unwrap();
        let body = Body::player(DVec3::new(25.5, 25.5, 11.0));
        let mut hands = Hands::default();
        let input = HandInput { breaking: true, placing: false };
        let mut times = Vec::new();
        for i in 0..90 {
            if !tick(&mut hands, input, aim, &world, &body, None).is_empty() {
                times.push(i as f64 * dt());
            }
        }
        assert_eq!(times[0], 0.0, "broken at once");
        assert!(times.len() >= 2 && times.windows(2).all(|w| w[1] - w[0] >= BREAK_COOLDOWN - 1e-9), "{times:?}");
    }

    #[test]
    fn placing_repeats_while_held_and_not_into_the_body() {
        let (content, world, aim) = setup();
        let granite = Some(HeldBlock { slot: 2, block: content.blocks.type_by_name("granite").unwrap() });
        let input = HandInput { breaking: false, placing: true };
        let elsewhere = Body::player(DVec3::new(25.5, 25.5, 11.0));
        let mut hands = Hands::default();
        let mut count = 0;
        // 0.9 s: placed at once, then every PLACE_REPEAT_INTERVAL.
        for _ in 0..54 {
            for a in tick(&mut hands, input, aim, &world, &elsewhere, granite) {
                assert!(matches!(
                    a,
                    Action::Place { face: Face::Up, slot: 2, pos, replaced, .. }
                        if pos == BlockPos::new(16, 16, 11) && replaced == lambda_world::BlockState::AIR
                ));
                count += 1;
            }
        }
        assert_eq!(count, 1 + (0.9 / PLACE_REPEAT_INTERVAL) as usize);

        // Not with nothing to place, nor where the player stands.
        let standing_there = Body::player(DVec3::new(16.5, 16.5, 11.0));
        let mut hands = Hands::default();
        assert!(tick(&mut hands, input, aim, &world, &elsewhere, None).is_empty());
        let mut hands = Hands::default();
        assert!(tick(&mut hands, input, aim, &world, &standing_there, granite).is_empty());
    }
}
