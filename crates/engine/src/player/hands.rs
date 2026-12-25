//! A player's hands: breaking the block aimed at by holding the button long enough, and placing
//! the held block. Produces [`Action`]s, which the engine then checks like any others.
//!
//! What the hands do never depends on whether their actions are accepted, so two engines
//! simulating the same player from the same controls keep their hands in step even if one of
//! them refuses an action (see `Player::simulate`). All hand timers are integer tick counters
//! so there is no floating-point drift.

use crate::action::Action;
use crate::interaction;
use crate::physics::{BlockSource, Body};
use crate::raycast::RayHit;
use crate::world::World;
use lambda_world::time::{TICK_DURATION, ticks};
use lambda_world::{BlockPos, BlockState, BlockTypeId};
use serde::{Deserialize, Serialize};

/// After breaking a block that breaks instantly, how long until breaking the next one starts
/// (ticks), so holding the button through plants doesn't mow them all at once.
const BREAK_COOLDOWN_TICKS: u16 = ticks(0.25) as u16;
/// While the place button is held, how often another block is placed (ticks).
const PLACE_REPEAT_TICKS: u16 = ticks(0.2) as u16;
/// How long one swing of the arm takes (ticks), drawn as the held item moving.
const SWING_TICKS: u16 = ticks(0.3) as u16;

/// Which hand buttons are held.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HandInput {
    pub breaking: bool,
    pub placing: bool,
}

/// A block being broken: where, what state it was, and for how many ticks the button has been
/// held on it. Recording `block` resets progress if the block is swapped mid-break.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breaking {
    pub pos: BlockPos,
    pub block: BlockState,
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
        if state != self.block {
            return None;
        }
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
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Hands {
    breaking: Option<Breaking>,
    /// Ticks left before breaking can start again.
    cooldown: u16,
    /// While placing is held, ticks left until the next placement.
    place_wait: Option<u16>,
    /// Ticks elapsed in the current arm swing.
    swing: Option<u16>,
}

impl Hands {
    /// The block being broken.
    pub fn breaking(&self) -> Option<Breaking> {
        self.breaking
    }

    /// How far through a swing the arm is (0–1), if swinging.
    pub fn swing(&self) -> Option<f32> {
        self.swing.map(|t| t as f32 / SWING_TICKS as f32)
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
        let blocks = world.blocks();
        let shape = world.shape();
        let mut out = Vec::new();
        self.cooldown = self.cooldown.saturating_sub(1);

        // Only breakable targets count as actively breaking (holding left-click on bedrock
        // shouldn't swing or broadcast crack progress).
        let break_target = target.filter(|_| input.breaking && self.cooldown == 0).and_then(|hit| {
            let pos = shape.canonical_block(hit.pos);
            let block = world.block_at(pos)?;
            let time = interaction::break_time(blocks, block)?;
            Some((pos, block, time))
        });

        self.swing = match self.swing.map(|t| t + 1) {
            Some(t) if t < SWING_TICKS => Some(t),
            _ if break_target.is_some() => Some(0),
            _ => None,
        };

        // Breaking: hold on one block for its break time.
        let mut broke_pos = None;
        match break_target {
            Some((pos, block, time)) => {
                let held_ticks = match self.breaking {
                    Some(b) if b.pos == pos && b.block == block => b.ticks + 1,
                    _ => 1,
                };
                let breaking = Breaking { pos, block, ticks: held_ticks };
                self.breaking = Some(breaking);
                let needed = if time == 0.0 { 1 } else { ticks(time).max(1) as u32 };
                if held_ticks >= needed {
                    out.push(Action::Break { pos, block });
                    broke_pos = Some(pos);
                    self.breaking = None;
                    if time == 0.0 {
                        self.cooldown = BREAK_COOLDOWN_TICKS;
                    }
                }
            }
            None => self.breaking = None,
        }

        // Placing: on press, then repeatedly while held.
        let due = if !input.placing {
            self.place_wait = None;
            false
        } else {
            match self.place_wait {
                None => {
                    self.place_wait = Some(PLACE_REPEAT_TICKS);
                    true
                }
                Some(wait) if wait <= 1 => {
                    self.place_wait = Some(PLACE_REPEAT_TICKS);
                    true
                }
                Some(wait) => {
                    self.place_wait = Some(wait - 1);
                    false
                }
            }
        };
        if due
            && let Some(hit) = target
            && broke_pos != Some(shape.canonical_block(hit.pos))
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
            self.swing = Some(0);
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
                times.push(i);
            }
        }
        assert_eq!(times[0], 0, "broken at once");
        assert!(
            times.len() >= 2 && times.windows(2).all(|w| w[1] - w[0] == BREAK_COOLDOWN_TICKS as usize),
            "{times:?}"
        );
    }

    #[test]
    fn unbreakable_blocks_do_not_start_breaking() {
        let (content, mut world, aim) = setup();
        world.set_block(BlockPos::new(16, 16, 10), content.blocks.default_state_of("bedrock")).unwrap();
        let body = Body::player(DVec3::new(25.5, 25.5, 11.0));
        let mut hands = Hands::default();
        let input = HandInput { breaking: true, placing: false };
        for _ in 0..30 {
            assert!(tick(&mut hands, input, aim, &world, &body, None).is_empty());
            assert!(hands.breaking().is_none());
            assert!(hands.swing().is_none());
        }
    }

    #[test]
    fn placing_repeats_while_held_and_not_into_the_body() {
        let (content, world, aim) = setup();
        let granite = Some(HeldBlock { slot: 2, block: content.blocks.type_by_name("granite").unwrap() });
        let input = HandInput { breaking: false, placing: true };
        let elsewhere = Body::player(DVec3::new(25.5, 25.5, 11.0));
        let mut hands = Hands::default();
        let mut count = 0;
        // 54 ticks: placed at tick 0, 12, 24, 36, 48 -> 5 placements.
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
        assert_eq!(count, 5);

        let standing_there = Body::player(DVec3::new(16.5, 16.5, 11.0));
        let mut hands = Hands::default();
        assert!(tick(&mut hands, input, aim, &world, &elsewhere, None).is_empty());
        let mut hands = Hands::default();
        assert!(tick(&mut hands, input, aim, &world, &standing_there, granite).is_empty());
    }
}
