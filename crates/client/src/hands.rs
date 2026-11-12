//! The player's hands: aiming at blocks, breaking them by holding the button long enough, and
//! placing the held block. The client times breaking and asks the server, which checks the
//! request (see `lambda_core::interaction` for the shared rules).

use crate::camera::Camera;
use crate::world::ClientWorld;
use lambda_core::physics::{BlockSource, Body};
use lambda_core::raycast::RayHit;
use lambda_core::{BlockPos, BlockTypeId, interaction};
use lambda_protocol::ClientMessage;

/// After breaking a block that breaks instantly, how long until breaking the next one starts
/// (s), so holding the button through plants doesn't mow them all at once. Blocks that take
/// time to break need no pause.
const BREAK_COOLDOWN: f64 = 0.25;
/// While the place button is held, how often another block is placed (s).
const PLACE_REPEAT_INTERVAL: f64 = 0.2;
/// How long one swing of the arm takes (s), drawn as the held item moving.
const SWING_DURATION: f64 = 0.3;

/// Which hand buttons are held.
#[derive(Copy, Clone, Debug, Default)]
pub struct HandInput {
    pub breaking: bool,
    pub placing: bool,
}

#[derive(Default)]
pub struct Hands {
    /// The block aimed at.
    target: Option<RayHit>,
    /// The block being broken, and for how long so far (s).
    breaking: Option<(BlockPos, f64)>,
    /// Time left before breaking can start again (s).
    cooldown: f64,
    /// While placing is held, time left until it repeats (s).
    place_wait: Option<f64>,
    /// Time into the current swing of the arm (s).
    swing: Option<f64>,
}

impl Hands {
    /// The block aimed at.
    pub fn target(&self) -> Option<RayHit> {
        self.target
    }

    /// The block being broken and how far along it is (0–1).
    pub fn breaking(&self, world: &ClientWorld) -> Option<(BlockPos, f32)> {
        let (pos, spent) = self.breaking?;
        let state = world.block_at(pos)?;
        let total = interaction::break_time(world.blocks(), state)?;
        Some((pos, if total > 0.0 { (spent / total).min(1.0) as f32 } else { 1.0 }))
    }

    /// How far through a swing the arm is (0–1), if swinging.
    pub fn swing(&self) -> Option<f32> {
        self.swing.map(|t| (t / SWING_DURATION) as f32)
    }

    /// Advances by `dt` seconds, aiming from the camera, holding an item that places
    /// `held_block` (if any). Returns the messages for the server.
    pub fn update(
        &mut self,
        dt: f64,
        input: HandInput,
        camera: &Camera,
        world: &ClientWorld,
        body: &Body,
        held_block: Option<BlockTypeId>,
    ) -> Vec<ClientMessage> {
        let blocks = world.blocks();
        let shape = world.shape();
        let mut out = Vec::new();
        self.target = interaction::target(world, blocks, camera.pos, camera.forward().as_dvec3());
        self.cooldown = (self.cooldown - dt).max(0.0);
        let breaking_now = input.breaking && self.target.is_some();
        self.swing = match self.swing.map(|t| t + dt) {
            Some(t) if t < SWING_DURATION => Some(t),
            // Breaking swings the arm over and over.
            _ if breaking_now => Some(0.0),
            _ => None,
        };

        // Breaking: hold on one block for its break time.
        match self.target.filter(|_| input.breaking && self.cooldown == 0.0) {
            Some(hit) => {
                let spent = match self.breaking {
                    Some((pos, spent)) if pos == hit.pos => spent + dt,
                    _ => dt,
                };
                self.breaking = Some((hit.pos, spent));
                let state = world.block_at(hit.pos);
                if let Some(time) = state.and_then(|s| interaction::break_time(blocks, s))
                    && spent >= time
                {
                    out.push(ClientMessage::BreakBlock(shape.canonical_block(hit.pos)));
                    self.breaking = None;
                    if time == 0.0 {
                        self.cooldown = BREAK_COOLDOWN;
                    }
                }
            }
            None => self.breaking = None,
        }

        // Placing: on press, then repeatedly while held (carrying any overshoot, so the
        // cadence doesn't depend on the frame rate).
        let wait = match self.place_wait {
            _ if !input.placing => None,
            None => Some(0.0),
            Some(wait) => Some(wait - dt),
        };
        let due = wait.is_some_and(|w| w <= 0.0);
        self.place_wait = wait;
        if due {
            self.place_wait = wait.map(|w| w + PLACE_REPEAT_INTERVAL);
            if let Some(hit) = self.target
                && let Some(block) = held_block
                && let Some((pos, state)) = interaction::placement(world, blocks, hit.pos, hit.face, block)
                && !(blocks.is_solid(state) && interaction::body_blocks(shape, body.pos, body.state, pos))
            {
                out.push(ClientMessage::PlaceBlock { target: shape.canonical_block(hit.pos), face: hit.face });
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
    use lambda_core::{ChunkColumn, ChunkPos, Content, Face, LocalPos, WorldShape};
    use std::sync::Arc;

    const DT: f64 = 0.05;

    /// Granite up to z = 10 in one column, and a camera above (16, 16) looking straight down.
    fn setup() -> (Content, ClientWorld, Camera) {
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
        let mut world = ClientWorld::new(WorldShape::new(8, 8).unwrap(), content.blocks.clone());
        world.insert_column(Arc::new(column));
        let mut camera = Camera::new(DVec3::new(16.5, 16.5, 12.62));
        camera.pitch = -std::f32::consts::FRAC_PI_2 + 0.01;
        (content, world, camera)
    }

    #[test]
    fn breaking_takes_the_blocks_break_time() {
        let (_, world, camera) = setup();
        let body = Body::player(DVec3::new(16.5, 16.5, 11.0));
        let mut hands = Hands::default();
        let input = HandInput { breaking: true, placing: false };
        let target = BlockPos::new(16, 16, 10);
        let granite = 2.0 * interaction::BREAK_TIME_PER_HARDNESS;
        let mut sent = Vec::new();
        for i in 1..=((granite + 0.5) / DT) as usize {
            for m in hands.update(DT, input, &camera, &world, &body, None) {
                sent.push((i as f64 * DT, m));
            }
        }
        // The server hasn't removed it, so breaking starts over on the same block.
        assert_eq!(sent.len(), 1, "one block broken");
        let (time, message) = &sent[0];
        assert!((time - granite).abs() < DT + 1e-9, "broken after {time} s");
        assert!(matches!(message, ClientMessage::BreakBlock(p) if *p == target));
        assert!(hands.swing().is_some(), "the arm swings while breaking");
    }

    #[test]
    fn instant_breaks_pause_before_the_next() {
        let (content, mut world, camera) = setup();
        world.set_block(BlockPos::new(16, 16, 11), content.blocks.default_state_of("tall_grass"));
        let body = Body::player(DVec3::new(25.5, 25.5, 11.0));
        let mut hands = Hands::default();
        let input = HandInput { breaking: true, placing: false };
        let mut times = Vec::new();
        for i in 0..30 {
            if !hands.update(DT, input, &camera, &world, &body, None).is_empty() {
                times.push(i as f64 * DT);
            }
        }
        assert_eq!(times[0], 0.0, "broken at once");
        assert!(times.len() >= 2 && times.windows(2).all(|w| w[1] - w[0] >= BREAK_COOLDOWN - 1e-9), "{times:?}");
    }

    #[test]
    fn placing_repeats_while_held_and_not_into_the_body() {
        let (content, world, camera) = setup();
        let granite = Some(content.blocks.type_by_name("granite").unwrap());
        let input = HandInput { breaking: false, placing: true };
        let elsewhere = Body::player(DVec3::new(25.5, 25.5, 11.0));
        let mut hands = Hands::default();
        let mut count = 0;
        // 0.9 s at 60 frames per second: placed at once, then every PLACE_REPEAT_INTERVAL.
        for _ in 0..54 {
            for m in hands.update(1.0 / 60.0, input, &camera, &world, &elsewhere, granite) {
                assert!(matches!(m, ClientMessage::PlaceBlock { face: Face::Up, .. }));
                count += 1;
            }
        }
        assert_eq!(count, 1 + (0.9 / PLACE_REPEAT_INTERVAL) as usize);

        // Not with nothing to place, nor where the player stands.
        let standing_there = Body::player(DVec3::new(16.5, 16.5, 11.0));
        let mut hands = Hands::default();
        assert!(hands.update(DT, input, &camera, &world, &elsewhere, None).is_empty());
        let mut hands = Hands::default();
        assert!(hands.update(DT, input, &camera, &world, &standing_there, granite).is_empty());
    }
}
